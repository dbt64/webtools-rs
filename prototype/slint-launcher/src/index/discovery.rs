//! Windows 系统设置目录与本地应用发现。

use super::{CatalogApp, Snapshot, Target};

struct SystemSetting {
    uri: &'static str,
    commands: &'static [&'static str],
}

// Keep the same curated Windows Settings destinations as uTools 7.8.0.
// These are ordinary searchable commands; Windows resolves the ms-settings URI
// when the user launches one.
const WINDOWS_SETTINGS: &[SystemSetting] = &[
    SystemSetting {
        uri: "ms-settings:about",
        commands: &["电脑信息"],
    },
    SystemSetting {
        uri: "ms-settings:display",
        commands: &["显示器设置"],
    },
    SystemSetting {
        uri: "ms-settings:storagesense",
        commands: &["存储设置"],
    },
    SystemSetting {
        uri: "ms-settings:quietmomentshome",
        commands: &["专注助手设置"],
    },
    SystemSetting {
        uri: "ms-settings:multitasking",
        commands: &["多任务设置"],
    },
    SystemSetting {
        uri: "ms-settings:project",
        commands: &["投影到此电脑设置"],
    },
    SystemSetting {
        uri: "ms-settings:crossdevice",
        commands: &["共享体验设置"],
    },
    SystemSetting {
        uri: "ms-settings:tabletmode",
        commands: &["平板模式设置"],
    },
    SystemSetting {
        uri: "ms-settings:taskbar",
        commands: &["任务栏设置"],
    },
    SystemSetting {
        uri: "ms-settings:notifications",
        commands: &["通知和操作设置"],
    },
    SystemSetting {
        uri: "ms-settings:remotedesktop",
        commands: &["远程桌面设置"],
    },
    SystemSetting {
        uri: "ms-settings:powersleep",
        commands: &["电源和睡眠设置"],
    },
    SystemSetting {
        uri: "ms-settings:sound",
        commands: &["声音播放设置"],
    },
    SystemSetting {
        uri: "ms-settings:workplace",
        commands: &["访问工作单位或学校"],
    },
    SystemSetting {
        uri: "ms-settings:emailandaccounts",
        commands: &["你的电子邮件和应用账户设置"],
    },
    SystemSetting {
        uri: "ms-settings:otherusers",
        commands: &["家庭成员使用此电脑设置"],
    },
    SystemSetting {
        uri: "ms-settings:signinoptions",
        commands: &["登录选项设置"],
    },
    SystemSetting {
        uri: "ms-settings:sync",
        commands: &["同步个性化设置"],
    },
    SystemSetting {
        uri: "ms-settings:yourinfo",
        commands: &["账户设置"],
    },
    SystemSetting {
        uri: "ms-settings:appsfeatures",
        commands: &["应用和功能", "程序和功能"],
    },
    SystemSetting {
        uri: "ms-settings:appsforwebsites",
        commands: &["网站选择默认应用设置"],
    },
    SystemSetting {
        uri: "ms-settings:defaultapps",
        commands: &["默认应用设置"],
    },
    SystemSetting {
        uri: "ms-settings:maps",
        commands: &["离线地图设置"],
    },
    SystemSetting {
        uri: "ms-settings:startupapps",
        commands: &["开机启动设置"],
    },
    SystemSetting {
        uri: "ms-settings:videoplayback",
        commands: &["视频播放设置"],
    },
    SystemSetting {
        uri: "ms-settings:autoplay",
        commands: &["自动播放设置"],
    },
    SystemSetting {
        uri: "ms-settings:bluetooth",
        commands: &["蓝牙或其他设备设置"],
    },
    SystemSetting {
        uri: "ms-settings:mousetouchpad",
        commands: &["鼠标设置"],
    },
    SystemSetting {
        uri: "ms-settings:devices-touchpad",
        commands: &["触摸板设置"],
    },
    SystemSetting {
        uri: "ms-settings:pen",
        commands: &["笔设置"],
    },
    SystemSetting {
        uri: "ms-settings:printers",
        commands: &["打印机或扫描仪设置"],
    },
    SystemSetting {
        uri: "ms-settings:typing",
        commands: &["输入设置"],
    },
    SystemSetting {
        uri: "ms-settings:usb",
        commands: &["USB设置"],
    },
    SystemSetting {
        uri: "ms-settings:easeofaccess-audio",
        commands: &["音频设置"],
    },
    SystemSetting {
        uri: "ms-settings:easeofaccess-closedcaptioning",
        commands: &["隐藏式字幕设置"],
    },
    SystemSetting {
        uri: "ms-settings:easeofaccess-colorfilter",
        commands: &["颜色滤镜设置"],
    },
    SystemSetting {
        uri: "ms-settings:easeofaccess-display",
        commands: &["显示设置"],
    },
    SystemSetting {
        uri: "ms-settings:easeofaccess-highcontrast",
        commands: &["高对比度设置"],
    },
    SystemSetting {
        uri: "ms-settings:easeofaccess-keyboard",
        commands: &["键盘设置"],
    },
    SystemSetting {
        uri: "ms-settings:easeofaccess-magnifier",
        commands: &["放大镜设置"],
    },
    SystemSetting {
        uri: "ms-settings:easeofaccess-mouse",
        commands: &["键盘控制鼠标设置"],
    },
    SystemSetting {
        uri: "ms-settings:easeofaccess-narrator",
        commands: &["讲述人设置"],
    },
    SystemSetting {
        uri: "ms-settings:easeofaccess-speechrecognition",
        commands: &["语音交互设置"],
    },
    SystemSetting {
        uri: "ms-settings:fonts",
        commands: &["字体设置"],
    },
    SystemSetting {
        uri: "ms-settings:datausage",
        commands: &["网络流量使用情况"],
    },
    SystemSetting {
        uri: "ms-settings:network-dialup",
        commands: &["网络拨号设置"],
    },
    SystemSetting {
        uri: "ms-settings:network-ethernet",
        commands: &["以太网设置"],
    },
    SystemSetting {
        uri: "ms-settings:network-proxy",
        commands: &["网络代理设置"],
    },
    SystemSetting {
        uri: "ms-settings:network-status",
        commands: &["网络设置"],
    },
    SystemSetting {
        uri: "ms-settings:network-vpn",
        commands: &["VPN设置"],
    },
    SystemSetting {
        uri: "ms-settings:personalization-background",
        commands: &["桌面背景设置"],
    },
    SystemSetting {
        uri: "ms-settings:personalization-colors",
        commands: &["系统颜色设置"],
    },
    SystemSetting {
        uri: "ms-settings:lockscreen",
        commands: &["锁屏界面设置"],
    },
    SystemSetting {
        uri: "ms-settings:personalization-start",
        commands: &["开始菜单设置"],
    },
    SystemSetting {
        uri: "ms-settings:themes",
        commands: &["主题设置"],
    },
    SystemSetting {
        uri: "ms-settings:privacy",
        commands: &["权限和隐私设置"],
    },
    SystemSetting {
        uri: "ms-settings:dateandtime",
        commands: &["日期和时间设置"],
    },
    SystemSetting {
        uri: "ms-settings:regionlanguage",
        commands: &["区域和语言设置"],
    },
    SystemSetting {
        uri: "ms-settings:speech",
        commands: &["语音设置"],
    },
    SystemSetting {
        uri: "ms-settings:activation",
        commands: &["系统激活设置"],
    },
    SystemSetting {
        uri: "ms-settings:backup",
        commands: &["备份设置"],
    },
    SystemSetting {
        uri: "ms-settings:findmydevice",
        commands: &["查找我的设备"],
    },
    SystemSetting {
        uri: "ms-settings:developers",
        commands: &["开发者选项设置"],
    },
    SystemSetting {
        uri: "ms-settings:recovery",
        commands: &["系统恢复设置"],
    },
    SystemSetting {
        uri: "ms-settings:troubleshoot",
        commands: &["疑难解答"],
    },
    SystemSetting {
        uri: "ms-settings:windowsdefender",
        commands: &["安全设置"],
    },
    SystemSetting {
        uri: "ms-settings:windowsupdate-action",
        commands: &["检测系统更新"],
    },
];

pub(super) fn system_apps() -> Vec<CatalogApp> {
    let mut apps = [
        (
            "file-explorer",
            "文件资源管理器",
            &["File Explorer", "Explorer", "explorer.exe"][..],
        ),
        (
            "control-panel",
            "控制面板",
            &["Control Panel", "control.exe"][..],
        ),
        (
            "device-manager",
            "设备管理器",
            &["Device Manager", "devmgmt.msc"][..],
        ),
        (
            "disk-management",
            "磁盘管理",
            &["Disk Management", "diskmgmt.msc"][..],
        ),
        (
            "recycle-bin",
            "回收站",
            &["Recycle Bin", "RecycleBin", "Trash"][..],
        ),
    ]
    .into_iter()
    .map(|(id, name, aliases)| CatalogApp {
        over: false,
        id: format!("system:{id}"),
        name: name.into(),
        aliases: aliases.iter().map(|value| (*value).into()).collect(),
        source: "system".into(),
        target: Target {
            kind: "system".into(),
            app: id.into(),
            ..Default::default()
        },
        icon_reference: String::new(),
    })
    .collect::<Vec<_>>();
    apps.extend(WINDOWS_SETTINGS.iter().map(|setting| {
        let id = setting
            .uri
            .strip_prefix("ms-settings:")
            .unwrap_or(setting.uri);
        CatalogApp {
            over: false,
            id: format!("system:windows-setting:{id}"),
            name: setting.commands[0].into(),
            aliases: setting
                .commands
                .iter()
                .skip(1)
                .map(|command| (*command).into())
                .collect(),
            source: "system".into(),
            target: Target {
                kind: "system".into(),
                app: format!("windows-setting:{id}"),
                ..Default::default()
            },
            icon_reference: String::new(),
        }
    }));
    apps
}

fn append_registered_apps(apps: &mut Vec<CatalogApp>) {
    use windows_sys::Win32::System::Registry::*;
    let wide = |value: &str| value.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let path = wide(r"Software\Microsoft\Windows\CurrentVersion\App Paths");
    for (hive, view) in [
        (HKEY_CURRENT_USER, 0),
        (HKEY_LOCAL_MACHINE, 0),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
    ] {
        unsafe {
            let mut key = std::ptr::null_mut();
            if RegOpenKeyExW(hive, path.as_ptr(), 0, KEY_READ | view, &mut key) != 0 {
                continue;
            }
            let mut number = 0;
            loop {
                let mut name = [0u16; 512];
                let mut len = name.len() as u32;
                let status = RegEnumKeyExW(
                    key,
                    number,
                    name.as_mut_ptr(),
                    &mut len,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if status == 259 {
                    break;
                }
                number += 1;
                if status != 0 {
                    continue;
                }
                let subkey = String::from_utf16_lossy(&name[..len as usize]);
                let mut bytes = 0u32;
                let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
                let subkey_wide = wide(&subkey);
                if RegGetValueW(
                    key,
                    subkey_wide.as_ptr(),
                    std::ptr::null(),
                    flags,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut bytes,
                ) != 0
                    || bytes == 0
                    || bytes > 65536
                {
                    continue;
                }
                let mut value = vec![0u16; (bytes as usize + 1) / 2];
                if RegGetValueW(
                    key,
                    subkey_wide.as_ptr(),
                    std::ptr::null(),
                    flags,
                    std::ptr::null_mut(),
                    value.as_mut_ptr().cast(),
                    &mut bytes,
                ) != 0
                {
                    continue;
                }
                let end = value.iter().position(|ch| *ch == 0).unwrap_or(value.len());
                let executable = String::from_utf16_lossy(&value[..end])
                    .trim()
                    .trim_matches('"')
                    .to_string();
                if !executable.to_ascii_lowercase().ends_with(".exe")
                    || !std::path::Path::new(&executable).is_file()
                {
                    continue;
                }
                let name = subkey
                    .strip_suffix(".exe")
                    .or_else(|| subkey.strip_suffix(".EXE"))
                    .unwrap_or(&subkey);
                if name.is_empty() {
                    continue;
                }
                if let Some(existing) = apps.iter_mut().find(|app| {
                    let title = app.name.to_lowercase();
                    let key = name.to_lowercase();
                    title == key
                        || (key.len() >= 4 && title.ends_with(&key))
                        || app.target.app_id.eq_ignore_ascii_case(name)
                }) {
                    if !existing
                        .aliases
                        .iter()
                        .any(|alias| alias.eq_ignore_ascii_case(&subkey))
                    {
                        existing.aliases.push(subkey);
                    }
                    continue;
                }
                apps.push(CatalogApp {
                    over: false,
                    id: format!("app-path:{executable}"),
                    name: name.into(),
                    aliases: vec![subkey],
                    source: "desktop".into(),
                    target: Target {
                        kind: "executable".into(),
                        path: executable,
                        ..Default::default()
                    },
                    icon_reference: String::new(),
                });
            }
            RegCloseKey(key);
        }
    }
}

/// Enumerate the actual Windows application catalog instead of depending on
/// a snapshot previously created by the WPF host.
pub(super) fn discover_windows_apps() -> Option<Snapshot> {
    use windows::Win32::{System::Com::*, UI::Shell::*};
    unsafe fn display(item: &IShellItem, kind: SIGDN) -> Option<String> {
        let value = item.GetDisplayName(kind).ok()?;
        let text = value.to_string().ok();
        CoTaskMemFree(Some(value.0.cast()));
        text.filter(|text| !text.trim().is_empty())
    }
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result = (|| -> windows::core::Result<Vec<CatalogApp>> {
            let folder: IShellItem =
                SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
            let items: IEnumShellItems =
                folder.BindToHandler(None::<&IBindCtx>, &BHID_EnumItems)?;
            let mut apps = system_apps();
            let mut seen = std::collections::HashSet::new();
            loop {
                let mut entry = [None];
                let mut count = 0;
                items.Next(&mut entry, Some(&mut count))?;
                if count == 0 {
                    break;
                }
                let Some(item) = entry[0].take() else {
                    continue;
                };
                let (Some(name), Some(app_id)) = (
                    display(&item, SIGDN_NORMALDISPLAY),
                    display(&item, SIGDN_PARENTRELATIVEPARSING),
                ) else {
                    continue;
                };
                if !seen.insert(app_id.to_lowercase())
                    || apps
                        .iter()
                        .any(|app| app.source == "system" && app.name.eq_ignore_ascii_case(&name))
                {
                    continue;
                }
                apps.push(CatalogApp {
                    over: false,
                    id: format!("apps-folder:{app_id}"),
                    name,
                    aliases: Vec::new(),
                    source: "start-apps".into(),
                    target: Target {
                        kind: "packaged".into(),
                        app_id,
                        ..Default::default()
                    },
                    icon_reference: String::new(),
                });
            }
            // AppsFolder covers Start and Store applications; desktop-only links
            // are separate shell entries and must remain searchable as well.
            for id in [&FOLDERID_Desktop, &FOLDERID_PublicDesktop] {
                let Ok(path) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) else {
                    continue;
                };
                let root = path.to_string().ok();
                CoTaskMemFree(Some(path.0.cast()));
                let Some(root) = root else { continue };
                let mut pending = vec![std::path::PathBuf::from(root)];
                while let Some(dir) = pending.pop() {
                    let Ok(entries) = std::fs::read_dir(dir) else {
                        continue;
                    };
                    for entry in entries.flatten() {
                        let path = entry.path();
                        let Ok(kind) = entry.file_type() else {
                            continue;
                        };
                        // Desktop folders contain user data and source trees, not an app catalog.
                        if kind.is_dir() { continue; }
                        if !path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
                        {
                            continue;
                        }
                        let Some(name) = path.file_stem().and_then(|value| value.to_str()) else {
                            continue;
                        };
                        if apps.iter().any(|app| app.name.eq_ignore_ascii_case(name)) {
                            continue;
                        }
                        let path = path.to_string_lossy().into_owned();
                        apps.push(CatalogApp {
                            over: false,
                            id: format!("desktop:{path}"),
                            name: name.into(),
                            aliases: Vec::new(),
                            source: "desktop".into(),
                            target: Target {
                                kind: "shortcut".into(),
                                shortcut_path: path,
                                ..Default::default()
                            },
                            icon_reference: String::new(),
                        });
                    }
                }
            }
            append_registered_apps(&mut apps);
            Ok(apps)
        })();
        if initialized {
            CoUninitialize();
        }
        match result {
            Ok(apps) => Some(Snapshot {
                schema_version: 1,
                apps,
            }),
            Err(error) => {
                eprintln!("index: Windows app discovery failed: {error}");
                None
            }
        }
    }
}

/// System application targets supported by the WPF host catalog.
pub fn system_launch(app: &str) -> Option<(&'static str, &'static str)> {
    if let Some(id) = app.strip_prefix("windows-setting:") {
        return WINDOWS_SETTINGS
            .iter()
            .find(|setting| setting.uri.strip_prefix("ms-settings:") == Some(id))
            .map(|setting| (setting.uri, ""));
    }
    match app {
        "file-explorer" => Some(("explorer.exe", "")),
        "control-panel" => Some(("control.exe", "")),
        "device-manager" => Some(("mmc.exe", "devmgmt.msc")),
        "disk-management" => Some(("mmc.exe", "diskmgmt.msc")),
        "recycle-bin" => Some(("explorer.exe", "shell:RecycleBinFolder")),
        _ => None,
    }
}

pub fn system_icon_source(app: &str) -> Option<&'static str> {
    if app.starts_with("windows-setting:") {
        Some("shell:AppsFolder\\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel")
    } else {
        system_launch(app).map(|(path, _)| path)
    }
}
