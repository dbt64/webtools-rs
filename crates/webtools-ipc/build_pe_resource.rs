// 共享 Windows PE 版本资源与图标注入辅助模块（供各二进制 build.rs 通过 #[path] 引入）。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct PeMetadata<'a> {
    pub bin_name: &'a str,
    pub original_filename: &'a str,
    pub file_description: &'a str,
}

pub fn embed_for_binary(repo_root: &Path, meta: PeMetadata<'_>) {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let package_json = repo_root.join("package.json");
    let icon_path = repo_root.join("resources").join("app.ico");
    println!("cargo:rerun-if-changed={}", package_json.display());
    println!("cargo:rerun-if-changed={}", icon_path.display());
    println!("cargo:rerun-if-env-changed=WEBTOOLS_PRODUCT_VERSION");
    println!("cargo:rerun-if-env-changed=WT_RC_EXE");
    println!("cargo:rerun-if-env-changed=WT_REQUIRE_PE_RESOURCES");

    let product_version = read_product_version(&package_json)
        .unwrap_or_else(|| env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into()));
    let (major, minor, patch) = parse_version_core(&product_version);
    let file_version = format!("{major}.{minor}.{patch}.0");

    let require_pe = env::var("WT_REQUIRE_PE_RESOURCES").as_deref() == Ok("1")
        || env::var("CARGO_FEATURE_PRODUCTION").is_ok();
    let Some(rc_exe) = find_rc_exe() else {
        if require_pe {
            panic!("找不到 Windows SDK rc.exe，无法注入 WebTools PE 版本资源与图标。");
        }
        println!("cargo:warning=未找到 rc.exe，跳过 PE 版本资源注入。");
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_path = out_dir.join(format!("{}.rc", meta.bin_name));
    let res_path = out_dir.join(format!("{}.res", meta.bin_name));

    let icon_line = if icon_path.is_file() {
        let escaped = icon_path.to_string_lossy().replace('\\', "/");
        format!("1 ICON \"{}\"\n", escape_rc(&escaped))
    } else {
        String::new()
    };

    let rc_content = format!(
        "{icon_line}1 VERSIONINFO\n\
FILEVERSION {major},{minor},{patch},0\n\
PRODUCTVERSION {major},{minor},{patch},0\n\
FILEFLAGSMASK 0x3fL\n\
FILEFLAGS 0x0L\n\
FILEOS 0x40004L\n\
FILETYPE 0x1L\n\
FILESUBTYPE 0x0L\n\
BEGIN\n\
  BLOCK \"StringFileInfo\"\n\
  BEGIN\n\
    BLOCK \"080404b0\"\n\
    BEGIN\n\
      VALUE \"CompanyName\", \"WebTools\"\n\
      VALUE \"FileDescription\", \"{}\"\n\
      VALUE \"FileVersion\", \"{file_version}\"\n\
      VALUE \"InternalName\", \"{}\"\n\
      VALUE \"OriginalFilename\", \"{}\"\n\
      VALUE \"ProductName\", \"WebTools\"\n\
      VALUE \"ProductVersion\", \"{}\"\n\
    END\n\
  END\n\
  BLOCK \"VarFileInfo\"\n\
  BEGIN\n\
    VALUE \"Translation\", 0x0804, 1200\n\
  END\n\
END\n",
        escape_rc(meta.file_description),
        escape_rc(meta.bin_name),
        escape_rc(meta.original_filename),
        escape_rc(&product_version),
    );

    fs::write(&rc_path, rc_content).expect("写入 .rc 文件失败");

    let status = Command::new(&rc_exe)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .expect("启动 rc.exe 失败");
    if !status.success() {
        panic!("rc.exe 编译资源失败（退出码 {:?}）", status.code());
    }

    println!(
        "cargo:rustc-link-arg-bin={}={}",
        meta.bin_name,
        res_path.display()
    );
}

fn escape_rc(value: &str) -> String {
    value.replace('"', "\"\"")
}

fn read_product_version(package_json: &Path) -> Option<String> {
    if let Ok(overridden) = env::var("WEBTOOLS_PRODUCT_VERSION") {
        let trimmed = overridden.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let text = fs::read_to_string(package_json).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("\"version\"") {
            let after_colon = rest.trim_start().strip_prefix(':')?.trim_start();
            let quoted = after_colon.strip_prefix('"')?;
            let end = quoted.find('"')?;
            return Some(quoted[..end].to_string());
        }
    }
    None
}

fn parse_version_core(version: &str) -> (u16, u16, u16) {
    let core = version.split(['-', '+']).next().unwrap_or("0.1.0");
    let mut parts = core.split('.');
    let major = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
    let patch = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor, patch)
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("WT_RC_EXE") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Ok(output) = Command::new("where.exe").arg("rc.exe").output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(first) = stdout.lines().map(str::trim).find(|line| !line.is_empty()) {
                let path = PathBuf::from(first);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }
    let kits_root = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = fs::read_dir(kits_root) {
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path().join("x64").join("rc.exe"))
            .filter(|candidate| candidate.is_file())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest);
        }
    }
    None
}
