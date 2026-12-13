//! Windows 原子 Job 进程创建与 RAII 句柄生命周期管理（方案 A）。
//!
//! 核心不变量：
//! - 先创建并配置独立匿名 Job Object（仅设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，
//!   绝不放宽 `SILENT_BREAKAWAY` 或 `BREAKAWAY`），再通过 `STARTUPINFOEXW` +
//!   `PROC_THREAD_ATTRIBUTE_JOB_LIST` 在内核创建阶段将受控进程原子绑定至该 Job。
//! - 所有 Win32 句柄统一由标准库 `std::os::windows::io::OwnedHandle` 持有所有权，
//!   任何失败路径均由 RAII 确定性回收，绝不泄漏句柄、绝不遗留未受控子进程。
//! - 退出与清理路径只操作受控 Job 与明确持有的主进程句柄，绝不扫描全系统进程表，
//!   绝不静默降级到旧版 PID/PPID 猜测收编。

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Globalization::{
    CompareStringOrdinal, CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, IsProcessInJob, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject, JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, INFINITE,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    STARTUPINFOEXW, STARTUPINFOW,
};

/// Windows `CreateProcessW` 命令行最大长度（含结尾 NUL 的 UTF-16 单元数）。
pub(crate) const MAX_WINDOWS_COMMAND_LINE_UTF16: usize = 32_767;

/// 强杀主进程后等待内核回收的默认上限，避免无限阻塞调用线程。
const TERMINATE_WAIT_TIMEOUT_MS: u32 = 5_000;

/// 枚举 Job 成员 PID 时的硬容量上限，防止异常场景下无限扩容。
const MAX_JOB_PID_ENUM_CAPACITY: usize = 65_536;

/// 将 Win32 API 新返回的所有权原始句柄包装为标准库 `OwnedHandle`。
///
/// # Safety
/// 调用方必须保证 `raw` 是由刚刚成功的 Win32 API 新创建或复制出的独立句柄，
/// 当前没有其他所有者会在未来对其调用 `CloseHandle`。
unsafe fn owned_handle_from_raw(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(OwnedHandle::from_raw_handle(raw))
}

/// 为当前步骤补充可读阶段前缀，严禁在错误消息中输出敏感 token 或环境变量内容。
fn stage_error(stage: &'static str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{stage}: {error}"))
}

/// 经过 UTF-16 终止符校验的 `lpApplicationName` 缓冲区（非空、末尾单 NUL、无内嵌 NUL）。
#[derive(Debug, Clone)]
pub(crate) struct ValidatedAppName(Vec<u16>);

impl ValidatedAppName {
    pub(crate) fn as_slice(&self) -> &[u16] {
        &self.0
    }
}

/// 经过 UTF-16 终止符与长度上限校验的 `lpCommandLine` 可写缓冲区（非空、末尾单 NUL、无内嵌 NUL）。
#[derive(Debug, Clone)]
pub(crate) struct ValidatedCommandLine(Vec<u16>);

impl ValidatedCommandLine {
    pub(crate) fn as_mut_slice(&mut self) -> &mut [u16] {
        &mut self.0
    }

    #[cfg(test)]
    pub(crate) fn as_slice(&self) -> &[u16] {
        &self.0
    }
}

/// 经过双 NUL 终止符与条目结构校验的 `CREATE_UNICODE_ENVIRONMENT` 环境块。
#[derive(Debug, Clone)]
pub(crate) struct ValidatedEnvBlock(Vec<u16>);

impl ValidatedEnvBlock {
    pub(crate) fn as_slice(&self) -> &[u16] {
        &self.0
    }
}

/// FFI 边界校验：验证单 NUL 结尾宽字符串（非空、末尾为 0、前缀不含 0）。
pub(crate) fn validate_nul_terminated_utf16(
    buf: &[u16],
    field: &'static str,
    max_len: Option<usize>,
) -> io::Result<()> {
    if buf.len() < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{field} must be non-empty and NUL-terminated"),
        ));
    }
    if let Some(limit) = max_len {
        if buf.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{field} UTF-16 length {} exceeds Windows limit {limit}", buf.len()),
            ));
        }
    }
    if *buf.last().unwrap() != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{field} is missing trailing NUL terminator"),
        ));
    }
    if buf[..buf.len() - 1].contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{field} contains interior NUL character"),
        ));
    }
    Ok(())
}

/// FFI 边界校验：验证 `CREATE_UNICODE_ENVIRONMENT` 环境块满足双 NUL 结尾与合法 `K=V` 条目结构。
pub(crate) fn validate_env_block_utf16(block: &[u16]) -> io::Result<()> {
    if block.len() < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "environment block must contain terminating double-NUL",
        ));
    }
    if block[block.len() - 2] != 0 || block[block.len() - 1] != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "environment block is missing terminating double-NUL",
        ));
    }
    // 合法空环境块恰好为 [0, 0]
    if block.len() == 2 {
        return Ok(());
    }
    // 非空环境块必须逐条以单个 NUL 分隔且不包含空条目（即提前出现的双 NUL），
    // 且每条均包含有效键名和 '=' 分隔符（兼容 Windows 特殊驱动器变量如 `=C:=C:\Work`）。
    let body = &block[..block.len() - 2];
    for entry in body.split(|&u| u == 0) {
        if entry.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "environment block contains interior empty entry or premature double-NUL",
            ));
        }
        let search_from = usize::from(entry[0] == b'=' as u16);
        let Some(rel_eq) = entry[search_from..].iter().position(|&u| u == b'=' as u16) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "environment block entry is missing '=' separator",
            ));
        };
        if rel_eq == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "environment block entry has empty key",
            ));
        }
    }
    Ok(())
}

/// 环境变更请求：精确保留 `std::process::Command` 的继承、覆盖与删除语义。
#[derive(Debug, Clone, Default)]
pub(crate) struct EnvOverrides {
    changes: Vec<EnvChange>,
}

#[derive(Debug, Clone)]
enum EnvChange {
    Set(OsString, OsString),
    Remove(OsString),
}

impl EnvOverrides {
    pub(crate) fn set(&mut self, key: impl Into<OsString>, value: impl Into<OsString>) {
        self.changes.push(EnvChange::Set(key.into(), value.into()));
    }

    pub(crate) fn remove(&mut self, key: impl Into<OsString>) {
        self.changes.push(EnvChange::Remove(key.into()));
    }
}

/// 校验宽字符串片段不含内嵌 NUL（`\0`）。
fn encode_utf16_no_nul(value: &OsStr, field: &'static str) -> io::Result<Vec<u16>> {
    let mut wide = Vec::new();
    for unit in value.encode_wide() {
        if unit == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{field} contains interior NUL character"),
            ));
        }
        wide.push(unit);
    }
    Ok(wide)
}

/// 将单个参数按 Windows `CommandLineToArgvW` / Rust std 规则追加到命令行 UTF-16 缓冲区。
fn append_windows_arg(cmd: &mut Vec<u16>, arg: &OsStr, force_quote: bool) -> io::Result<()> {
    let wide = encode_utf16_no_nul(arg, "command argument")?;
    let needs_quote = force_quote
        || wide.is_empty()
        || wide
            .iter()
            .any(|&c| c == b' ' as u16 || c == b'\t' as u16 || c == b'"' as u16);

    if !needs_quote {
        cmd.extend_from_slice(&wide);
        return Ok(());
    }

    cmd.push(b'"' as u16);
    let mut backslashes: usize = 0;
    for unit in wide {
        if unit == b'\\' as u16 {
            backslashes += 1;
        } else if unit == b'"' as u16 {
            // 双引号前的连续反斜杠必须翻倍，再额外追加一个反斜杠转义双引号本身
            for _ in 0..(backslashes * 2 + 1) {
                cmd.push(b'\\' as u16);
            }
            cmd.push(b'"' as u16);
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                cmd.push(b'\\' as u16);
            }
            backslashes = 0;
            cmd.push(unit);
        }
    }
    // 闭合双引号前的末尾反斜杠必须翻倍，避免把闭合双引号转义掉
    for _ in 0..(backslashes * 2) {
        cmd.push(b'\\' as u16);
    }
    cmd.push(b'"' as u16);
    Ok(())
}

/// 构造 `CreateProcessW` 使用的受校验 UTF-16 NUL 结尾命令行（含 `argv[0]` 与全部参数）。
pub(crate) fn build_command_line(
    exe: &OsStr,
    args: &[OsString],
) -> io::Result<ValidatedCommandLine> {
    if exe.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "executable path must not be empty",
        ));
    }
    let mut cmd = Vec::new();
    // 对 argv[0] 强制加双引号（与 Rust std Windows 行为一致），确保空格/中文路径解析无歧义
    append_windows_arg(&mut cmd, exe, true)?;
    for arg in args {
        cmd.push(b' ' as u16);
        append_windows_arg(&mut cmd, arg, false)?;
    }
    cmd.push(0);
    validate_nul_terminated_utf16(&cmd, "command line", Some(MAX_WINDOWS_COMMAND_LINE_UTF16))?;
    Ok(ValidatedCommandLine(cmd))
}

/// 构造 `CreateProcessW` `lpApplicationName` 使用的受校验 UTF-16 NUL 结尾可执行文件路径。
pub(crate) fn encode_application_name(exe: &Path) -> io::Result<ValidatedAppName> {
    let os = exe.as_os_str();
    if os.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "executable path must not be empty",
        ));
    }
    let mut wide = encode_utf16_no_nul(os, "executable path")?;
    wide.push(0);
    validate_nul_terminated_utf16(&wide, "executable path", None)?;
    Ok(ValidatedAppName(wide))
}

/// 使用 Win32 原生序数忽略大小写比较（`CompareStringOrdinal(..., TRUE)`）实现
/// 与 Windows 内核环境变量表完全一致的排序与去重键语义：
/// - 不会像 Unicode `to_uppercase()` 那样把 `Straße` 错误折叠成 `STRASSE`；
/// - 原生正确处理 `Path`/`PATH`、中文、非 BMP 代理对、未配对孤立代理项与特殊驱动器变量 `=C:`。
#[derive(Debug, Clone)]
struct EnvSortKey(Vec<u16>);

impl EnvSortKey {
    fn from_wide(wide: Vec<u16>) -> io::Result<Self> {
        if i32::try_from(wide.len()).is_err() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "environment key exceeds i32 length",
            ));
        }
        Ok(Self(wide))
    }

    fn compare_ordinal_ignore_case(&self, other: &Self) -> Ordering {
        let len1 = self.0.len() as i32;
        let len2 = other.0.len() as i32;
        // Safety: 当长度为 0 时传入非空占位指针与 count=0，`CompareStringOrdinal` 不会解引用空切片。
        let p1 = if self.0.is_empty() {
            &0u16 as *const u16
        } else {
            self.0.as_ptr()
        };
        let p2 = if other.0.is_empty() {
            &0u16 as *const u16
        } else {
            other.0.as_ptr()
        };
        let res = unsafe { CompareStringOrdinal(p1, len1, p2, len2, 1) };
        match res {
            CSTR_LESS_THAN => Ordering::Less,
            CSTR_EQUAL => Ordering::Equal,
            CSTR_GREATER_THAN => Ordering::Greater,
            _ => self.0.cmp(&other.0),
        }
    }
}

impl PartialEq for EnvSortKey {
    fn eq(&self, other: &Self) -> bool {
        self.compare_ordinal_ignore_case(other) == Ordering::Equal
    }
}

impl Eq for EnvSortKey {}

impl PartialOrd for EnvSortKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for EnvSortKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.compare_ordinal_ignore_case(other)
    }
}

fn validate_env_key(key: &OsStr, allow_leading_equals: bool) -> io::Result<Vec<u16>> {
    let wide = encode_utf16_no_nul(key, "environment key")?;
    if wide.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "environment key must not be empty",
        ));
    }
    let check_slice = if allow_leading_equals && wide[0] == b'=' as u16 {
        &wide[1..]
    } else {
        &wide[..]
    };
    if check_slice.is_empty() || check_slice.contains(&(b'=' as u16)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "environment key contains invalid '='",
        ));
    }
    Ok(wide)
}

/// 基于基础环境与覆盖项构造符合 `CREATE_UNICODE_ENVIRONMENT` 规范的有序双 NUL 结尾 UTF-16 环境块。
pub(crate) fn build_environment_block_from<I>(
    base_env: I,
    overrides: &EnvOverrides,
) -> io::Result<ValidatedEnvBlock>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    let mut map: BTreeMap<EnvSortKey, (Vec<u16>, Vec<u16>)> = BTreeMap::new();

    for (key, value) in base_env {
        // 继承父进程环境时保留 Windows 特殊驱动器当前目录变量（如 `=C:`）
        let Ok(key_wide) = validate_env_key(&key, true) else {
            continue;
        };
        let Ok(val_wide) = encode_utf16_no_nul(&value, "environment value") else {
            continue;
        };
        let sort_key = EnvSortKey::from_wide(key_wide.clone())?;
        map.insert(sort_key, (key_wide, val_wide));
    }

    for change in &overrides.changes {
        match change {
            EnvChange::Set(key, value) => {
                let key_wide = validate_env_key(key, false)?;
                let val_wide = encode_utf16_no_nul(value, "environment value")?;
                let sort_key = EnvSortKey::from_wide(key_wide.clone())?;
                map.insert(sort_key, (key_wide, val_wide));
            }
            EnvChange::Remove(key) => {
                let key_wide = validate_env_key(key, false)?;
                let sort_key = EnvSortKey::from_wide(key_wide)?;
                map.remove(&sort_key);
            }
        }
    }

    let mut block = Vec::new();
    for (_, (key_wide, val_wide)) in map {
        block.extend_from_slice(&key_wide);
        block.push(b'=' as u16);
        block.extend_from_slice(&val_wide);
        block.push(0);
    }
    if block.is_empty() {
        // 空环境块仍需双 NUL 结尾
        block.push(0);
    }
    block.push(0);
    validate_env_block_utf16(&block)?;
    Ok(ValidatedEnvBlock(block))
}

/// 使用当前进程环境构造子进程 UTF-16 环境块。
pub(crate) fn build_environment_block(overrides: &EnvOverrides) -> io::Result<ValidatedEnvBlock> {
    build_environment_block_from(std::env::vars_os(), overrides)
}

/// 生产与可注入失败测试共用的底层操作抽象。
pub(crate) trait SpawnBackend {
    type Job: Sized;
    type AttrList: Sized;
    type Process: Sized;

    fn create_job(&self) -> io::Result<Self::Job>;
    fn configure_job_kill_on_close(&self, job: &Self::Job) -> io::Result<()>;
    fn query_attr_list_size(&self) -> io::Result<usize>;
    fn init_attr_list(&self, size: usize, job: &Self::Job) -> io::Result<Self::AttrList>;
    fn update_attr_list_job(&self, list: &mut Self::AttrList, job: &Self::Job) -> io::Result<()>;
    fn create_process(
        &self,
        app_name: &[u16],
        cmd_line: &mut [u16],
        env_block: &[u16],
        attr_list: &mut Self::AttrList,
    ) -> io::Result<(Self::Process, u32)>;
    fn terminate_job(&self, job: &Self::Job, exit_code: u32) -> io::Result<()>;
    fn close_job(&self, job: Self::Job);
    fn try_wait_process(&self, process: &Self::Process) -> io::Result<Option<u32>>;
    fn wait_process(&self, process: &Self::Process, timeout_ms: u32) -> io::Result<Option<u32>>;
    fn terminate_process(&self, process: &Self::Process, exit_code: u32) -> io::Result<()>;
    fn close_process(&self, process: Self::Process);
}

/// RAII 属性列表封装：
/// - `storage` 以 `usize` 对齐分配，满足 `PROC_THREAD_ATTRIBUTE_LIST` 对齐要求；
/// - `pinned_job_handles` 以固定堆地址 `Box<[HANDLE]>` 保存传给 `UpdateProcThreadAttribute` 的数组，
///   严格保证该指针在 `CreateProcessW` 完成且 `DeleteProcThreadAttributeList` 执行后才释放；
/// - `Drop` 确定性调用 `DeleteProcThreadAttributeList`（若已初始化）。
pub(crate) struct Win32AttrList {
    storage: Box<[usize]>,
    pinned_job_handles: Box<[HANDLE]>,
    initialized: bool,
}

impl Win32AttrList {
    fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.storage.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST
    }
}

impl Drop for Win32AttrList {
    fn drop(&mut self) {
        if self.initialized {
            // Safety: `storage` 已由 `InitializeProcThreadAttributeList` 成功初始化，
            // 且 `pinned_job_handles` 在 `Drop::drop` 返回之后才释放，满足 Win32 生命周期约束。
            unsafe {
                DeleteProcThreadAttributeList(self.as_mut_ptr());
            }
            self.initialized = false;
        }
    }
}

/// 真实 Win32 后端实现：全部句柄使用标准库 `OwnedHandle`。
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Win32SpawnBackend;

impl SpawnBackend for Win32SpawnBackend {
    type Job = OwnedHandle;
    type AttrList = Win32AttrList;
    type Process = OwnedHandle;

    fn create_job(&self) -> io::Result<Self::Job> {
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        unsafe { owned_handle_from_raw(raw) }.map_err(|e| stage_error("CreateJobObjectW", e))
    }

    fn configure_job_kill_on_close(&self, job: &Self::Job) -> io::Result<()> {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        // 严格仅设置 KILL_ON_JOB_CLOSE；不启用任何 breakaway 标志
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(stage_error(
                "SetInformationJobObject(KILL_ON_JOB_CLOSE)",
                io::Error::last_os_error(),
            ));
        }
        Ok(())
    }

    fn query_attr_list_size(&self) -> io::Result<usize> {
        let mut size: usize = 0;
        let ok = unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
        let err = unsafe { GetLastError() };
        // 按 Microsoft 文档：首次传 NULL 必然返回 FALSE 且 GetLastError() == ERROR_INSUFFICIENT_BUFFER，并填入所需 size
        if ok == 0 && err != ERROR_INSUFFICIENT_BUFFER {
            return Err(stage_error(
                "InitializeProcThreadAttributeList(size)",
                io::Error::from_raw_os_error(err as i32),
            ));
        }
        if size == 0 {
            return Err(stage_error(
                "InitializeProcThreadAttributeList(size)",
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "attribute list required size was 0",
                ),
            ));
        }
        Ok(size)
    }

    fn init_attr_list(&self, size: usize, job: &Self::Job) -> io::Result<Self::AttrList> {
        let words = size.div_ceil(std::mem::size_of::<usize>());
        let mut storage_vec: Vec<usize> = Vec::new();
        storage_vec.try_reserve_exact(words).map_err(|_| {
            stage_error(
                "allocate_attr_list",
                io::Error::new(io::ErrorKind::OutOfMemory, "failed to allocate attribute list"),
            )
        })?;
        storage_vec.resize(words, 0);
        let mut storage = storage_vec.into_boxed_slice();
        let mut actual_size = size;
        let ok = unsafe {
            InitializeProcThreadAttributeList(
                storage.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST,
                1,
                0,
                &mut actual_size,
            )
        };
        if ok == 0 {
            return Err(stage_error(
                "InitializeProcThreadAttributeList(init)",
                io::Error::last_os_error(),
            ));
        }
        let mut handles_vec: Vec<HANDLE> = Vec::new();
        handles_vec.try_reserve_exact(1).map_err(|_| {
            unsafe {
                DeleteProcThreadAttributeList(storage.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST);
            }
            stage_error(
                "allocate_job_handle_list",
                io::Error::new(io::ErrorKind::OutOfMemory, "failed to allocate job list"),
            )
        })?;
        handles_vec.push(job.as_raw_handle());
        Ok(Win32AttrList {
            storage,
            pinned_job_handles: handles_vec.into_boxed_slice(),
            initialized: true,
        })
    }

    fn update_attr_list_job(&self, list: &mut Self::AttrList, job: &Self::Job) -> io::Result<()> {
        debug_assert_eq!(list.pinned_job_handles.len(), 1);
        debug_assert_eq!(list.pinned_job_handles[0], job.as_raw_handle());
        let handles_ptr = list.pinned_job_handles.as_ptr() as *const core::ffi::c_void;
        let handles_bytes = std::mem::size_of_val(&*list.pinned_job_handles);
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.as_mut_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                handles_ptr,
                handles_bytes,
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if ok == 0 {
            return Err(stage_error(
                "UpdateProcThreadAttribute(PROC_THREAD_ATTRIBUTE_JOB_LIST)",
                io::Error::last_os_error(),
            ));
        }
        Ok(())
    }

    fn create_process(
        &self,
        app_name: &[u16],
        cmd_line: &mut [u16],
        env_block: &[u16],
        attr_list: &mut Self::AttrList,
    ) -> io::Result<(Self::Process, u32)> {
        // FFI 边界显式防御性校验：在进入 Win32 CreateProcessW 之前强制验证所有 UTF-16 终止符
        validate_nul_terminated_utf16(app_name, "lpApplicationName", None)?;
        validate_nul_terminated_utf16(
            cmd_line,
            "lpCommandLine",
            Some(MAX_WINDOWS_COMMAND_LINE_UTF16),
        )?;
        validate_env_block_utf16(env_block)?;

        let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.lpAttributeList = attr_list.as_mut_ptr();

        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            CreateProcessW(
                app_name.as_ptr(),
                cmd_line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0, // 严格禁止无关句柄继承（bInheritHandles = FALSE）
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env_block.as_ptr() as *const core::ffi::c_void,
                std::ptr::null(), // 继承当前工作目录
                &si.StartupInfo as *const STARTUPINFOW,
                &mut pi,
            )
        };
        if ok == 0 {
            return Err(stage_error(
                "CreateProcessW(PROC_THREAD_ATTRIBUTE_JOB_LIST)",
                io::Error::last_os_error(),
            ));
        }
        // 立即以 OwnedHandle 接管主进程与主线程句柄，避免任何异常分支泄漏
        let process = unsafe { owned_handle_from_raw(pi.hProcess) }
            .map_err(|e| stage_error("CreateProcessW(hProcess)", e))?;
        let _thread = unsafe { owned_handle_from_raw(pi.hThread) }
            .map_err(|e| stage_error("CreateProcessW(hThread)", e))?;
        Ok((process, pi.dwProcessId))
    }

    fn terminate_job(&self, job: &Self::Job, exit_code: u32) -> io::Result<()> {
        let ok = unsafe { TerminateJobObject(job.as_raw_handle(), exit_code) };
        if ok == 0 {
            return Err(stage_error("TerminateJobObject", io::Error::last_os_error()));
        }
        Ok(())
    }

    fn close_job(&self, job: Self::Job) {
        drop(job);
    }

    fn try_wait_process(&self, process: &Self::Process) -> io::Result<Option<u32>> {
        self.wait_process(process, 0)
    }

    fn wait_process(&self, process: &Self::Process, timeout_ms: u32) -> io::Result<Option<u32>> {
        let status = unsafe { WaitForSingleObject(process.as_raw_handle(), timeout_ms) };
        match status {
            WAIT_OBJECT_0 => {
                let mut code: u32 = 0;
                let ok = unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) };
                if ok == 0 {
                    return Err(stage_error("GetExitCodeProcess", io::Error::last_os_error()));
                }
                // WaitForSingleObject 已确认进程对象进入 signaled 退出态，完整保留原始 u32 退出码（含 259）
                Ok(Some(code))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(stage_error("WaitForSingleObject", io::Error::last_os_error())),
        }
    }

    fn terminate_process(&self, process: &Self::Process, exit_code: u32) -> io::Result<()> {
        let ok = unsafe { TerminateProcess(process.as_raw_handle(), exit_code) };
        if ok == 0 {
            return Err(stage_error("TerminateProcess", io::Error::last_os_error()));
        }
        Ok(())
    }

    fn close_process(&self, process: Self::Process) {
        drop(process);
    }
}

/// 受控 Job 进程实例（泛型化支持真实 Win32 与可注入失败测试）。
pub(crate) struct JobBoundProcess<B: SpawnBackend = Win32SpawnBackend> {
    backend: B,
    pid: u32,
    process: Option<B::Process>,
    job: Option<B::Job>,
    cached_exit_code: Option<u32>,
}

impl<B: SpawnBackend> JobBoundProcess<B> {
    /// 先建配独立 Job，再通过属性列表在创建期原子绑定进程。
    /// 任何一步失败都会通过 RAII 完整释放已创建的 Job 和属性列表，绝不遗留未受控子进程。
    pub(crate) fn launch_with_backend(
        backend: B,
        exe: &Path,
        args: &[OsString],
        env_block: &ValidatedEnvBlock,
    ) -> io::Result<Self> {
        let app_name = encode_application_name(exe)?;
        let mut cmd_line = build_command_line(exe.as_os_str(), args)?;

        // 1. 先创建并配置独立 Job（在创建任何子进程之前）
        let job = backend.create_job()?;
        if let Err(err) = backend.configure_job_kill_on_close(&job) {
            backend.close_job(job);
            return Err(err);
        }

        // 2. 查询、分配并写入 PROC_THREAD_ATTRIBUTE_JOB_LIST
        let attr_size = match backend.query_attr_list_size() {
            Ok(size) => size,
            Err(err) => {
                backend.close_job(job);
                return Err(err);
            }
        };
        let mut attr_list = match backend.init_attr_list(attr_size, &job) {
            Ok(list) => list,
            Err(err) => {
                backend.close_job(job);
                return Err(err);
            }
        };
        if let Err(err) = backend.update_attr_list_job(&mut attr_list, &job) {
            drop(attr_list);
            backend.close_job(job);
            return Err(err);
        }

        // 3. 在创建阶段将主进程原子加入受控 Job
        let created = backend.create_process(
            app_name.as_slice(),
            cmd_line.as_mut_slice(),
            env_block.as_slice(),
            &mut attr_list,
        );
        // 无论 CreateProcessW 成功或失败，先销毁属性列表（此时 job 仍存活，满足 Win32 生命周期约束）
        drop(attr_list);

        let (process, pid) = match created {
            Ok(pair) => pair,
            Err(err) => {
                backend.close_job(job);
                return Err(err);
            }
        };

        Ok(Self {
            backend,
            pid,
            process: Some(process),
            job: Some(job),
            cached_exit_code: None,
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn try_wait_code(&mut self) -> io::Result<Option<u32>> {
        if let Some(code) = self.cached_exit_code {
            return Ok(Some(code));
        }
        let Some(ref process) = self.process else {
            return Ok(self.cached_exit_code);
        };
        if let Some(code) = self.backend.try_wait_process(process)? {
            self.cached_exit_code = Some(code);
            return Ok(Some(code));
        }
        Ok(None)
    }

    pub(crate) fn wait_for_exit_code(&mut self) -> io::Result<u32> {
        if let Some(code) = self.cached_exit_code {
            return Ok(code);
        }
        let Some(ref process) = self.process else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "process handle already closed",
            ));
        };
        let code = self
            .backend
            .wait_process(process, INFINITE)?
            .unwrap_or(0);
        self.cached_exit_code = Some(code);
        Ok(code)
    }

    pub(crate) fn wait_for_exit_timeout_code(
        &mut self,
        timeout: Duration,
    ) -> io::Result<Option<u32>> {
        if let Some(code) = self.cached_exit_code {
            return Ok(Some(code));
        }
        let Some(ref process) = self.process else {
            return Ok(self.cached_exit_code);
        };
        let timeout_ms = timeout.as_millis().min((INFINITE - 1) as u128) as u32;
        if let Some(code) = self.backend.wait_process(process, timeout_ms)? {
            self.cached_exit_code = Some(code);
            return Ok(Some(code));
        }
        Ok(None)
    }

    /// 确认主进程已自然退出后的受控 Job 句柄收尾：
    /// - 仅在主进程已退出（`cached_exit_code.is_some()` 或非阻塞 `try_wait` 返回 `Some`）时，
    ///   直接关闭受控 Job 句柄（由内核 `KILL_ON_JOB_CLOSE` 自动清理可能滞留的受控子进程，
    ///   不调用 `TerminateJobObject(job, 0)`，也不覆写已记录的自然退出码）并关闭主进程句柄，
    ///   返回 `false`（表示未强制终止仍存活的 Manager）。
    /// - 若调用时主进程意外仍处于存活态，转入 `terminate_and_close()` 显式强杀并返回 `true`，
    ///   杜绝把强制终止伪装成自然退出。
    pub(crate) fn close_job_after_exit(&mut self) -> bool {
        let already_exited = self.cached_exit_code.is_some()
            || self
                .process
                .as_ref()
                .is_some_and(|p| matches!(self.backend.try_wait_process(p), Ok(Some(_))));

        if !already_exited && (self.process.is_some() || self.job.is_some()) {
            self.terminate_and_close();
            return true;
        }

        if let Some(job) = self.job.take() {
            // 仅关闭 Job 句柄：无滞留子进程时零破坏性操作，有滞留受控子进程时由 KILL_ON_JOB_CLOSE 回收
            self.backend.close_job(job);
        }
        if let Some(process) = self.process.take() {
            if self.cached_exit_code.is_none() {
                if let Ok(Some(code)) = self.backend.try_wait_process(&process) {
                    self.cached_exit_code = Some(code);
                }
            }
            self.backend.close_process(process);
        }
        false
    }

    /// 强制清理：只终止当前受控 Job 与明确持有的主进程句柄，绝不扫描系统进程表。
    /// 返回是否对仍存活的 Manager 执行了强制终止；重复调用幂等安全，不重复关闭句柄。
    pub(crate) fn terminate_and_close(&mut self) -> bool {
        let mut live_manager_terminated = false;
        let manager_already_exited = self.cached_exit_code.is_some()
            || self
                .process
                .as_ref()
                .is_some_and(|p| matches!(self.backend.try_wait_process(p), Ok(Some(_))));

        if let Some(job) = self.job.take() {
            let _ = self.backend.terminate_job(&job, 1);
            self.backend.close_job(job);
            if !manager_already_exited && self.process.is_some() {
                live_manager_terminated = true;
            }
        }
        if let Some(process) = self.process.take() {
            if self.cached_exit_code.is_none() {
                let exited_now = matches!(self.backend.try_wait_process(&process), Ok(Some(_)));
                if !exited_now {
                    let _ = self.backend.terminate_process(&process, 1);
                    live_manager_terminated = true;
                }
                if let Ok(Some(code)) = self.backend.wait_process(&process, TERMINATE_WAIT_TIMEOUT_MS)
                {
                    self.cached_exit_code = Some(code);
                }
            }
            self.backend.close_process(process);
        }
        live_manager_terminated
    }
}

impl<B: SpawnBackend> Drop for JobBoundProcess<B> {
    fn drop(&mut self) {
        // 提前退出或 Drop 时，依赖 Job 的 KILL_ON_JOB_CLOSE 确定性释放句柄，不重复关闭
        if let Some(job) = self.job.take() {
            self.backend.close_job(job);
        }
        if let Some(process) = self.process.take() {
            self.backend.close_process(process);
        }
    }
}

impl JobBoundProcess<Win32SpawnBackend> {
    pub(crate) fn launch(
        exe: &Path,
        args: &[OsString],
        overrides: &EnvOverrides,
    ) -> io::Result<Self> {
        let env_block = build_environment_block(overrides)?;
        Self::launch_with_backend(Win32SpawnBackend, exe, args, &env_block)
    }

    pub(crate) fn wait_for_exit(&mut self) -> io::Result<ExitStatus> {
        self.wait_for_exit_code().map(ExitStatus::from_raw)
    }

    pub(crate) fn wait_for_exit_timeout(
        &mut self,
        timeout: Duration,
    ) -> io::Result<Option<ExitStatus>> {
        Ok(self
            .wait_for_exit_timeout_code(timeout)?
            .map(ExitStatus::from_raw))
    }

    /// 只读观测：检查当前持有的主进程句柄是否确实属于当前受控 Job。
    pub(crate) fn is_root_in_job(&self) -> io::Result<bool> {
        let Some(ref job) = self.job else {
            return Ok(false);
        };
        let Some(ref process) = self.process else {
            return Ok(false);
        };
        is_process_in_job_handle(process.as_raw_handle(), job.as_raw_handle())
    }

    /// 只读观测：检查任意给定进程借用句柄是否属于当前受控 Job（仅用于诊断与测试，绝不用于收编）。
    pub(crate) fn contains_process(&self, process: BorrowedHandle<'_>) -> io::Result<bool> {
        let Some(ref job) = self.job else {
            return Ok(false);
        };
        is_process_in_job_handle(process.as_raw_handle(), job.as_raw_handle())
    }

    /// 只读观测：对齐安全地枚举当前受控 Job 中的存活进程 PID（仅用于测试与验收，绝不用于猜测收编）。
    pub(crate) fn query_job_process_ids(&self) -> io::Result<Vec<u32>> {
        let Some(ref job) = self.job else {
            return Ok(Vec::new());
        };
        query_job_member_pids_aligned(job.as_raw_handle())
    }
}

/// 查询指定进程句柄是否属于指定 Job 句柄。
pub(crate) fn is_process_in_job_handle(process: HANDLE, job: HANDLE) -> io::Result<bool> {
    let mut in_job: i32 = 0;
    let ok = unsafe { IsProcessInJob(process, job, &mut in_job) };
    if ok == 0 {
        return Err(stage_error("IsProcessInJob", io::Error::last_os_error()));
    }
    Ok(in_job != 0)
}

/// 对齐安全地查询 `JobObjectBasicProcessIdList`。
pub(crate) fn query_job_member_pids_aligned(job: HANDLE) -> io::Result<Vec<u32>> {
    const HEADER_SIZE: usize = std::mem::size_of::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
    const ALIGN_OF_STRUCT: usize = std::mem::align_of::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
    const USIZE_SIZE: usize = std::mem::size_of::<usize>();
    const _: () = assert!(std::mem::align_of::<usize>() >= ALIGN_OF_STRUCT);

    let mut pid_capacity: usize = 64;
    loop {
        let total_bytes = HEADER_SIZE
            .checked_add(pid_capacity.saturating_sub(1).saturating_mul(USIZE_SIZE))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "job pid buffer size overflow")
            })?;
        let words = total_bytes.div_ceil(USIZE_SIZE);
        let mut buf: Vec<usize> = vec![0usize; words];
        let byte_len = words * USIZE_SIZE;
        let buf_len_u32 = u32::try_from(byte_len).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "job pid buffer exceeds u32")
        })?;
        debug_assert_eq!(buf.as_ptr() as usize % ALIGN_OF_STRUCT, 0);

        let mut returned_bytes: u32 = 0;
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicProcessIdList,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                buf_len_u32,
                &mut returned_bytes,
            )
        };
        if ok != 0 {
            let returned = returned_bytes as usize;
            let list_offset = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
            if returned < list_offset {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "QueryInformationJobObject returned truncated header",
                ));
            }
            let header = unsafe { &*(buf.as_ptr() as *const JOBOBJECT_BASIC_PROCESS_ID_LIST) };
            let reported = header.NumberOfProcessIdsInList as usize;
            let max_slots_in_returned = returned.saturating_sub(list_offset) / USIZE_SIZE;
            let max_slots_in_buf = byte_len.saturating_sub(list_offset) / USIZE_SIZE;
            if reported > max_slots_in_returned || reported > max_slots_in_buf {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "QueryInformationJobObject reported count exceeds buffer capacity",
                ));
            }
            let list_ptr = unsafe { (buf.as_ptr() as *const u8).add(list_offset) as *const usize };
            let pids_slice = unsafe { std::slice::from_raw_parts(list_ptr, reported) };
            let mut out = Vec::with_capacity(reported);
            for &raw_pid in pids_slice {
                if let Ok(pid) = u32::try_from(raw_pid) {
                    out.push(pid);
                }
            }
            return Ok(out);
        }

        let err_code = unsafe { GetLastError() };
        if err_code == ERROR_MORE_DATA && pid_capacity < MAX_JOB_PID_ENUM_CAPACITY {
            pid_capacity = (pid_capacity * 2).min(MAX_JOB_PID_ENUM_CAPACITY);
            continue;
        }
        return Err(stage_error(
            "QueryInformationJobObject(JobObjectBasicProcessIdList)",
            io::Error::from_raw_os_error(err_code as i32),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::os::windows::ffi::OsStringExt;
    use std::rc::Rc;

    #[derive(Debug, Default)]
    struct MockState {
        fail_create_job: bool,
        fail_configure_job: bool,
        fail_query_attr_size: bool,
        zero_attr_size: bool,
        fail_init_attr: bool,
        fail_update_attr: bool,
        fail_create_process: bool,
        process_exited_cleanly: bool,
        process_exit_code: u32,

        next_id: usize,
        open_jobs: Vec<usize>,
        open_attr_lists: Vec<usize>,
        open_processes: Vec<usize>,
        closed_jobs: Vec<usize>,
        closed_attr_lists: Vec<usize>,
        closed_processes: Vec<usize>,
        terminated_jobs: Vec<(usize, u32)>,
        terminated_processes: Vec<(usize, u32)>,
        job_closed_before_attr_deleted: bool,
    }

    #[derive(Clone)]
    struct MockBackend {
        state: Rc<RefCell<MockState>>,
    }

    struct MockJob(usize);
    struct MockProcess(usize);
    struct MockAttrList {
        id: usize,
        state: Rc<RefCell<MockState>>,
    }

    impl Drop for MockAttrList {
        fn drop(&mut self) {
            let mut st = self.state.borrow_mut();
            st.open_attr_lists.retain(|&x| x != self.id);
            st.closed_attr_lists.push(self.id);
        }
    }

    impl SpawnBackend for MockBackend {
        type Job = MockJob;
        type AttrList = MockAttrList;
        type Process = MockProcess;

        fn create_job(&self) -> io::Result<Self::Job> {
            let mut st = self.state.borrow_mut();
            if st.fail_create_job {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "mock create_job"));
            }
            st.next_id += 1;
            let id = st.next_id;
            st.open_jobs.push(id);
            Ok(MockJob(id))
        }

        fn configure_job_kill_on_close(&self, _job: &Self::Job) -> io::Result<()> {
            if self.state.borrow().fail_configure_job {
                return Err(io::Error::new(io::ErrorKind::Other, "mock configure_job"));
            }
            Ok(())
        }

        fn query_attr_list_size(&self) -> io::Result<usize> {
            let st = self.state.borrow();
            if st.fail_query_attr_size {
                return Err(io::Error::new(io::ErrorKind::Other, "mock query_attr_size"));
            }
            if st.zero_attr_size {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "size was 0"));
            }
            Ok(48)
        }

        fn init_attr_list(&self, _size: usize, _job: &Self::Job) -> io::Result<Self::AttrList> {
            let mut st = self.state.borrow_mut();
            if st.fail_init_attr {
                return Err(io::Error::new(io::ErrorKind::Other, "mock init_attr"));
            }
            st.next_id += 1;
            let id = st.next_id;
            st.open_attr_lists.push(id);
            Ok(MockAttrList {
                id,
                state: self.state.clone(),
            })
        }

        fn update_attr_list_job(&self, _list: &mut Self::AttrList, _job: &Self::Job) -> io::Result<()> {
            if self.state.borrow().fail_update_attr {
                return Err(io::Error::new(io::ErrorKind::Other, "mock update_attr"));
            }
            Ok(())
        }

        fn create_process(
            &self,
            app_name: &[u16],
            cmd_line: &mut [u16],
            env_block: &[u16],
            _attr_list: &mut Self::AttrList,
        ) -> io::Result<(Self::Process, u32)> {
            validate_nul_terminated_utf16(app_name, "lpApplicationName", None)?;
            validate_nul_terminated_utf16(
                cmd_line,
                "lpCommandLine",
                Some(MAX_WINDOWS_COMMAND_LINE_UTF16),
            )?;
            validate_env_block_utf16(env_block)?;
            let mut st = self.state.borrow_mut();
            if st.fail_create_process {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "mock CreateProcessW nested job failure",
                ));
            }
            st.next_id += 1;
            let id = st.next_id;
            st.open_processes.push(id);
            Ok((MockProcess(id), 40_000 + id as u32))
        }

        fn terminate_job(&self, job: &Self::Job, exit_code: u32) -> io::Result<()> {
            self.state.borrow_mut().terminated_jobs.push((job.0, exit_code));
            Ok(())
        }

        fn close_job(&self, job: Self::Job) {
            let mut st = self.state.borrow_mut();
            if !st.open_attr_lists.is_empty() {
                st.job_closed_before_attr_deleted = true;
            }
            assert!(
                st.open_jobs.contains(&job.0),
                "double-close detected on Job {}",
                job.0
            );
            st.open_jobs.retain(|&x| x != job.0);
            st.closed_jobs.push(job.0);
        }

        fn try_wait_process(&self, _process: &Self::Process) -> io::Result<Option<u32>> {
            let st = self.state.borrow();
            if st.process_exited_cleanly {
                Ok(Some(st.process_exit_code))
            } else {
                Ok(None)
            }
        }

        fn wait_process(&self, _process: &Self::Process, _timeout_ms: u32) -> io::Result<Option<u32>> {
            let st = self.state.borrow();
            if st.process_exited_cleanly
                || !st.terminated_processes.is_empty()
                || !st.terminated_jobs.is_empty()
            {
                Ok(Some(st.process_exit_code))
            } else {
                Ok(None)
            }
        }

        fn terminate_process(&self, process: &Self::Process, exit_code: u32) -> io::Result<()> {
            self.state
                .borrow_mut()
                .terminated_processes
                .push((process.0, exit_code));
            Ok(())
        }

        fn close_process(&self, process: Self::Process) {
            let mut st = self.state.borrow_mut();
            assert!(
                st.open_processes.contains(&process.0),
                "double-close detected on Process {}",
                process.0
            );
            st.open_processes.retain(|&x| x != process.0);
            st.closed_processes.push(process.0);
        }
    }

    fn launch_mock(
        init: MockState,
    ) -> (io::Result<JobBoundProcess<MockBackend>>, Rc<RefCell<MockState>>) {
        let state = Rc::new(RefCell::new(init));
        let backend = MockBackend {
            state: state.clone(),
        };
        let env = build_environment_block_from(
            Vec::<(OsString, OsString)>::new(),
            &EnvOverrides::default(),
        )
        .unwrap();
        let res = JobBoundProcess::launch_with_backend(
            backend,
            Path::new(r"D:\mock\WebTools.exe"),
            &[OsString::from("--manager-only")],
            &env,
        );
        (res, state)
    }

    fn assert_all_resources_released(st: &MockState) {
        assert!(st.open_jobs.is_empty(), "Job leaked: {:?}", st.open_jobs);
        assert!(
            st.open_attr_lists.is_empty(),
            "AttrList leaked: {:?}",
            st.open_attr_lists
        );
        assert!(
            st.open_processes.is_empty(),
            "Process leaked: {:?}",
            st.open_processes
        );
        assert!(
            !st.job_closed_before_attr_deleted,
            "Job closed before DeleteProcThreadAttributeList!"
        );
    }

    #[test]
    fn failure_matrix_rolls_back_all_resources_without_leaks() {
        let cases: [(&str, fn(&mut MockState)); 7] = [
            ("create_job", |s| s.fail_create_job = true),
            ("configure_job", |s| s.fail_configure_job = true),
            ("query_attr_size", |s| s.fail_query_attr_size = true),
            ("zero_attr_size", |s| s.zero_attr_size = true),
            ("init_attr", |s| s.fail_init_attr = true),
            ("update_attr", |s| s.fail_update_attr = true),
            ("create_process", |s| s.fail_create_process = true),
        ];
        for (name, configure) in cases {
            let mut init = MockState::default();
            configure(&mut init);
            let (res, state) = launch_mock(init);
            assert!(res.is_err(), "expected failure for case {name}");
            let st = state.borrow();
            assert_all_resources_released(&st);
            assert!(
                st.closed_processes.is_empty(),
                "case {name} should never leave a spawned process behind"
            );
        }
    }

    #[test]
    fn success_transfers_ownership_and_repeated_shutdown_drop_never_double_closes() {
        let (res, state) = launch_mock(MockState::default());
        let mut proc = res.expect("launch should succeed");
        {
            let st = state.borrow();
            assert_eq!(st.open_jobs.len(), 1);
            assert_eq!(st.open_processes.len(), 1);
            assert!(st.open_attr_lists.is_empty());
            assert_eq!(st.closed_attr_lists.len(), 1);
        }
        assert!(proc.terminate_and_close());
        // 第二次调用与随后的 Drop 必须幂等，不触发 double-close 且不再计为强杀
        assert!(!proc.terminate_and_close());
        assert!(!proc.close_job_after_exit());
        drop(proc);

        let st = state.borrow();
        assert_all_resources_released(&st);
        assert_eq!(st.closed_jobs.len(), 1);
        assert_eq!(st.closed_processes.len(), 1);
        assert_eq!(st.terminated_jobs.len(), 1);
        assert_eq!(st.terminated_processes.len(), 1);
    }

    #[test]
    fn clean_exit_closes_job_handle_without_explicit_terminate_or_forced_kill() {
        let init = MockState {
            process_exited_cleanly: true,
            process_exit_code: 0,
            ..Default::default()
        };
        let (res, state) = launch_mock(init);
        let mut proc = res.expect("launch should succeed");
        assert_eq!(proc.try_wait_code().unwrap(), Some(0));
        let forced = proc.close_job_after_exit();
        assert!(!forced, "clean exit must never be counted as forced kill");
        drop(proc);

        let st = state.borrow();
        assert_all_resources_released(&st);
        assert!(st.terminated_processes.is_empty());
        assert!(
            st.terminated_jobs.is_empty(),
            "clean exit closes Job handle directly (relying on KILL_ON_JOB_CLOSE for any lingering child)"
        );
    }

    #[test]
    fn close_job_after_exit_on_still_live_manager_escalates_and_reports_forced_kill() {
        let (res, state) = launch_mock(MockState::default());
        let mut proc = res.expect("launch should succeed");
        let forced = proc.close_job_after_exit();
        assert!(
            forced,
            "closing while manager is still alive must report forced termination, never disguise as clean exit"
        );
        drop(proc);

        let st = state.borrow();
        assert_all_resources_released(&st);
        assert_eq!(st.terminated_jobs.len(), 1);
    }

    #[test]
    fn abnormal_exit_code_259_and_42_are_preserved_without_coercing_to_zero() {
        for code in [42u32, 259u32] {
            let init = MockState {
                process_exited_cleanly: true,
                process_exit_code: code,
                ..Default::default()
            };
            let (res, state) = launch_mock(init);
            let mut proc = res.expect("launch should succeed");
            assert_eq!(proc.wait_for_exit_code().unwrap(), code);
            assert!(!proc.close_job_after_exit());
            drop(proc);
            assert_all_resources_released(&state.borrow());
        }
    }

    #[test]
    fn utf16_ffi_boundary_validators_reject_all_malformed_inputs_and_accept_special_env() {
        // 空切片
        assert!(validate_nul_terminated_utf16(&[], "app", None).is_err());
        assert!(validate_nul_terminated_utf16(&[0], "app", None).is_err());
        // 缺少末尾 NUL
        assert!(validate_nul_terminated_utf16(&[b'a' as u16, b'b' as u16], "cmd", None).is_err());
        // 非法内嵌 NUL
        assert!(validate_nul_terminated_utf16(&[b'a' as u16, 0, b'b' as u16, 0], "cmd", None).is_err());
        // 超长命令行
        assert!(validate_nul_terminated_utf16(&[b'x' as u16, b'y' as u16, 0], "cmd", Some(2)).is_err());

        // 环境块：空切片、缺双 NUL、提前双 NUL、无 '='、空键名
        assert!(validate_env_block_utf16(&[]).is_err());
        assert!(validate_env_block_utf16(&[0]).is_err());
        assert!(validate_env_block_utf16(&[b'A' as u16, b'=' as u16, b'1' as u16, 0]).is_err());
        assert!(validate_env_block_utf16(&[b'A' as u16, b'=' as u16, b'1' as u16, 0, 0, b'B' as u16, b'=' as u16, b'2' as u16, 0, 0]).is_err());
        assert!(validate_env_block_utf16(&[b'A' as u16, b'B' as u16, 0, 0]).is_err());
        assert!(validate_env_block_utf16(&[b'=' as u16, b'1' as u16, 0, 0]).is_err());

        // 合法空环境块与 Windows 特殊驱动器变量 `=C:=C:\Work`
        assert!(validate_env_block_utf16(&[0, 0]).is_ok());
        let special: Vec<u16> = "=C:=C:\\Work\0Path=C:\\Win\0\0".encode_utf16().collect();
        assert!(validate_env_block_utf16(&special).is_ok());
    }

    #[test]
    fn command_line_encoding_handles_spaces_unicode_quotes_backslashes_empty_and_rejects_nul() {
        let exe = OsStr::new(r"C:\测试 目录\WebTools Host\WebTools.exe");
        let args = vec![
            OsString::from("--manager-only"),
            OsString::from(""),
            OsString::from("plain"),
            OsString::from("with space"),
            OsString::from(r#"quote "inside""#),
            OsString::from(r"trailing\slash\"),
            OsString::from(r#"space and trailing\slash\"#),
            OsString::from(r#"two\\quotes\\"here""#),
            OsString::from("中文参数😀"),
        ];
        let validated = build_command_line(exe, &args).expect("encoding should succeed");
        let wide = validated.as_slice();
        assert_eq!(*wide.last().unwrap(), 0u16);
        let decoded = String::from_utf16(&wide[..wide.len() - 1]).unwrap();
        assert_eq!(
            decoded,
            concat!(
                r#""C:\测试 目录\WebTools Host\WebTools.exe" "#,
                r#"--manager-only "" plain "with space" "quote \"inside\"" "#,
                r#"trailing\slash\ "space and trailing\slash\\" "#,
                r#""two\\quotes\\\\\"here\"" 中文参数😀"#
            )
        );

        let bad_arg = OsString::from_wide(&[b'a' as u16, 0, b'b' as u16]);
        assert!(build_command_line(exe, &[bad_arg]).is_err());

        let huge = OsString::from("x".repeat(MAX_WINDOWS_COMMAND_LINE_UTF16));
        assert!(build_command_line(exe, &[huge]).is_err());
    }

    #[test]
    fn environment_block_follows_win32_ordinal_ignore_case_semantics() {
        let unpaired_surrogate_key = OsString::from_wide(&[b'K' as u16, 0xD800, b'1' as u16]);
        let base = vec![
            (OsString::from("Path"), OsString::from(r"C:\Windows")),
            (OsString::from("Straße"), OsString::from("sharp-s")),
            (OsString::from("STRASSE"), OsString::from("double-s")),
            (OsString::from("中文键"), OsString::from("值一")),
            (OsString::from("EMOJI_😀"), OsString::from("non-bmp")),
            (unpaired_surrogate_key.clone(), OsString::from("surrogate-val")),
            (OsString::from("=C:"), OsString::from(r"C:\Work")),
            (OsString::from("electron_run_as_node"), OsString::from("1")),
            (OsString::from("node_options"), OsString::from("--inspect")),
            (OsString::from("temp"), OsString::from(r"C:\OldTemp")),
        ];
        let mut overrides = EnvOverrides::default();
        overrides.remove("ELECTRON_RUN_AS_NODE");
        overrides.remove("NODE_OPTIONS");
        overrides.set("PATH", r"C:\Windows;C:\Tools");
        overrides.set("TEMP", r"D:\隔离 临时\测试");

        let validated = build_environment_block_from(base, &overrides).unwrap();
        let block = validated.as_slice();
        assert!(block.ends_with(&[0u16, 0u16]));

        let raw_entries: Vec<&[u16]> = block[..block.len() - 2]
            .split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .collect();

        // 验证 CompareStringOrdinal 下 Straße 与 STRASSE 严格保留为两个独立键（不错误合并！）
        let strasse_entries: Vec<String> = raw_entries
            .iter()
            .filter_map(|s| String::from_utf16(s).ok())
            .filter(|s| s.starts_with("Straße=") || s.starts_with("STRASSE="))
            .collect();
        assert_eq!(strasse_entries.len(), 2, "Straße and STRASSE must not collide: {strasse_entries:?}");

        // 验证 Path / PATH 正确按忽略大小写去重覆盖
        let path_entries: Vec<String> = raw_entries
            .iter()
            .filter_map(|s| String::from_utf16(s).ok())
            .filter(|s| s.to_ascii_uppercase().starts_with("PATH="))
            .collect();
        assert_eq!(path_entries, vec![r"PATH=C:\Windows;C:\Tools".to_string()]);

        // 验证中文键、非 BMP Emoji、特殊驱动器变量 `=C:` 与未配对孤立代理项均完整保留不丢失
        let decoded_lossy: Vec<String> = raw_entries
            .iter()
            .map(|s| String::from_utf16_lossy(s))
            .collect();
        assert!(decoded_lossy.iter().any(|e| e == "=C:=C:\\Work"));
        assert!(decoded_lossy.iter().any(|e| e == "中文键=值一"));
        assert!(decoded_lossy.iter().any(|e| e == "EMOJI_😀=non-bmp"));
        assert!(
            raw_entries.iter().any(|s| s.starts_with(&[b'K' as u16, 0xD800, b'1' as u16, b'=' as u16])),
            "unpaired surrogate key must be preserved intact"
        );
        assert!(!decoded_lossy
            .iter()
            .any(|e| e.to_ascii_uppercase().starts_with("ELECTRON_RUN_AS_NODE=")));
        assert!(!decoded_lossy
            .iter()
            .any(|e| e.to_ascii_uppercase().starts_with("NODE_OPTIONS=")));

        // 验证块内所有键严格按 CompareStringOrdinal 升序排列
        let keys: Vec<EnvSortKey> = raw_entries
            .iter()
            .map(|entry| {
                let start = usize::from(entry[0] == b'=' as u16);
                let rel = entry[start..].iter().position(|&u| u == b'=' as u16).unwrap();
                EnvSortKey::from_wide(entry[..start + rel].to_vec()).unwrap()
            })
            .collect();
        for pair in keys.windows(2) {
            assert_eq!(pair[0].cmp(&pair[1]), Ordering::Less);
        }
    }
}
