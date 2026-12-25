//! Built-in catalogue of Windows Settings pages exposed to launcher search.
//!
//! Windows has no public API that enumerates `ms-settings:` pages, so the launcher ships a
//! curated static catalogue: each entry pairs a short Chinese name with the page URI, a
//! category (used for the row subtitle and icon), and extra search terms. The UI only ever
//! opens URIs that appear here, which keeps arbitrary strings away from the shell.

use cpui::IconName;

/// The settings categories shown in Windows Settings. Used for row subtitles and grouping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingCategory {
    System,
    Devices,
    Network,
    Personalization,
    Apps,
    Accounts,
    TimeLanguage,
    Gaming,
    Accessibility,
    PrivacySecurity,
    WindowsUpdate,
}

impl SettingCategory {
    /// Localized category name, e.g. shown as the subtitle of a settings row.
    pub fn label(self) -> &'static str {
        match self {
            SettingCategory::System => "系统",
            SettingCategory::Devices => "蓝牙和其他设备",
            SettingCategory::Network => "网络和 Internet",
            SettingCategory::Personalization => "个性化",
            SettingCategory::Apps => "应用",
            SettingCategory::Accounts => "账户",
            SettingCategory::TimeLanguage => "时间和语言",
            SettingCategory::Gaming => "游戏",
            SettingCategory::Accessibility => "辅助功能",
            SettingCategory::PrivacySecurity => "隐私和安全性",
            SettingCategory::WindowsUpdate => "Windows 更新",
        }
    }
}

#[cfg(test)]
impl SettingCategory {
    /// Every category in display order, used to check catalogue coverage.
    pub const ALL: &'static [SettingCategory] = &[
        SettingCategory::System,
        SettingCategory::Devices,
        SettingCategory::Network,
        SettingCategory::Personalization,
        SettingCategory::Apps,
        SettingCategory::Accounts,
        SettingCategory::TimeLanguage,
        SettingCategory::Gaming,
        SettingCategory::Accessibility,
        SettingCategory::PrivacySecurity,
        SettingCategory::WindowsUpdate,
    ];
}

/// One Windows Settings page in the catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingItem {
    /// Short Chinese name shown as the row title and matched with the highest weight.
    pub name: &'static str,
    /// `ms-settings:` page URI. Also the whitelist key for [`open_setting`].
    pub uri: &'static str,
    /// Category shown as the row subtitle; also selects the icon family.
    pub category: SettingCategory,
    /// Icon shown in the row's rounded tile.
    pub icon: IconName,
    /// Extra search terms: English aliases, common synonyms and the URI slug. Lowercase ASCII.
    pub keywords: &'static [&'static str],
}

/// The complete built-in catalogue of Windows Settings pages.
pub static CATALOG: &[SettingItem] = &[
    // System
    SettingItem {
        name: "显示",
        uri: "ms-settings:display",
        category: SettingCategory::System,
        icon: IconName::Monitor,
        keywords: &[
            "显示设置",
            "屏幕",
            "分辨率",
            "亮度",
            "夜间模式",
            "缩放",
            "display",
            "screen",
            "brightness",
            "resolution",
            "night light",
        ],
    },
    SettingItem {
        name: "声音",
        uri: "ms-settings:sound",
        category: SettingCategory::System,
        icon: IconName::VolumeHigh,
        keywords: &[
            "声音设置",
            "音量",
            "扬声器",
            "麦克风",
            "输出",
            "输入",
            "sound",
            "audio",
            "volume",
            "speaker",
        ],
    },
    SettingItem {
        name: "通知",
        uri: "ms-settings:notifications",
        category: SettingCategory::System,
        icon: IconName::Bell,
        keywords: &[
            "通知和操作",
            "通知设置",
            "专注",
            "勿扰",
            "notifications",
            "notification",
            "focus",
        ],
    },
    SettingItem {
        name: "电源和睡眠",
        uri: "ms-settings:powersleep",
        category: SettingCategory::System,
        icon: IconName::Power,
        keywords: &[
            "电源",
            "睡眠",
            "休眠",
            "屏幕超时",
            "电源计划",
            "power",
            "sleep",
            "hibernate",
        ],
    },
    SettingItem {
        name: "存储",
        uri: "ms-settings:storagesense",
        category: SettingCategory::System,
        icon: IconName::HardDrive,
        keywords: &[
            "存储设置",
            "储存",
            "磁盘",
            "空间",
            "清理",
            "临时文件",
            "storage",
            "disk",
            "storage sense",
        ],
    },
    SettingItem {
        name: "图形设置",
        uri: "ms-settings:display-advancedgraphics",
        category: SettingCategory::System,
        icon: IconName::Cpu,
        keywords: &[
            "显卡",
            "硬件加速",
            "图形性能",
            "graphics",
            "gpu",
            "hardware acceleration",
        ],
    },
    SettingItem {
        name: "剪贴板",
        uri: "ms-settings:clipboard",
        category: SettingCategory::System,
        icon: IconName::Clipboard,
        keywords: &["剪贴板历史", "复制", "粘贴", "clipboard", "paste"],
    },
    SettingItem {
        name: "关于",
        uri: "ms-settings:about",
        category: SettingCategory::System,
        icon: IconName::Info,
        keywords: &[
            "系统信息",
            "设备规格",
            "windows 版本",
            "重命名电脑",
            "about",
            "system info",
            "rename",
        ],
    },
    SettingItem {
        name: "开发者选项",
        uri: "ms-settings:developers",
        category: SettingCategory::System,
        icon: IconName::Terminal,
        keywords: &[
            "开发者",
            "开发人员模式",
            "开发者模式",
            "旁加载",
            "developers",
            "developer mode",
            "sideload",
        ],
    },
    // Bluetooth & devices
    SettingItem {
        name: "蓝牙",
        uri: "ms-settings:bluetooth",
        category: SettingCategory::Devices,
        icon: IconName::Bluetooth,
        keywords: &["蓝牙设备", "配对", "蓝牙设置", "bluetooth", "pairing"],
    },
    SettingItem {
        name: "打印机和扫描仪",
        uri: "ms-settings:printers",
        category: SettingCategory::Devices,
        icon: IconName::Printer,
        keywords: &["打印机", "扫描仪", "打印", "printer", "scanner", "print"],
    },
    SettingItem {
        name: "鼠标",
        uri: "ms-settings:mousetouchpad",
        category: SettingCategory::Devices,
        icon: IconName::Mouse,
        keywords: &[
            "鼠标设置",
            "触控板",
            "指针",
            "光标",
            "mouse",
            "touchpad",
            "pointer",
            "cursor",
        ],
    },
    SettingItem {
        name: "触控笔和 Windows Ink",
        uri: "ms-settings:pen",
        category: SettingCategory::Devices,
        icon: IconName::PenTool,
        keywords: &["触控笔", "手写笔", "手写", "pen", "ink", "stylus"],
    },
    // Network & internet
    SettingItem {
        name: "WLAN",
        uri: "ms-settings:network-wifi",
        category: SettingCategory::Network,
        icon: IconName::Wifi,
        keywords: &[
            "wi-fi",
            "wifi",
            "无线网络",
            "无线网",
            "无线",
            "wlan",
            "wireless",
            "network",
        ],
    },
    SettingItem {
        name: "以太网",
        uri: "ms-settings:network-ethernet",
        category: SettingCategory::Network,
        icon: IconName::Plug,
        keywords: &["有线网络", "网卡", "ethernet", "lan", "network adapter"],
    },
    SettingItem {
        name: "VPN",
        uri: "ms-settings:network-vpn",
        category: SettingCategory::Network,
        icon: IconName::Lock,
        keywords: &["虚拟专用网络", "vpn"],
    },
    SettingItem {
        name: "代理",
        uri: "ms-settings:network-proxy",
        category: SettingCategory::Network,
        icon: IconName::Globe,
        keywords: &["代理服务器", "代理设置", "网络代理", "proxy"],
    },
    SettingItem {
        name: "移动热点",
        uri: "ms-settings:network-mobilehotspot",
        category: SettingCategory::Network,
        icon: IconName::Rss,
        keywords: &["热点", "网络共享", "共享网络", "hotspot", "tethering", "mobile hotspot"],
    },
    // Personalization
    SettingItem {
        name: "背景",
        uri: "ms-settings:personalization-background",
        category: SettingCategory::Personalization,
        icon: IconName::Image,
        keywords: &[
            "壁纸",
            "桌面背景",
            "桌面",
            "background",
            "wallpaper",
            "desktop",
        ],
    },
    SettingItem {
        name: "颜色",
        uri: "ms-settings:colors",
        category: SettingCategory::Personalization,
        icon: IconName::Palette,
        keywords: &[
            "主题色",
            "深色模式",
            "浅色模式",
            "夜间模式",
            "强调色",
            "colors",
            "dark mode",
            "accent color",
        ],
    },
    SettingItem {
        name: "主题",
        uri: "ms-settings:themes",
        category: SettingCategory::Personalization,
        icon: IconName::Brush,
        keywords: &["主题设置", "皮肤", "themes", "theme"],
    },
    SettingItem {
        name: "锁屏界面",
        uri: "ms-settings:lockscreen",
        category: SettingCategory::Personalization,
        icon: IconName::Lock,
        keywords: &["锁屏", "屏幕保护", "登录屏幕", "lockscreen", "lock screen"],
    },
    SettingItem {
        name: "任务栏",
        uri: "ms-settings:taskbar",
        category: SettingCategory::Personalization,
        icon: IconName::PanelBottom,
        keywords: &["任务栏设置", "系统托盘", "托盘", "taskbar", "system tray"],
    },
    // Apps
    SettingItem {
        name: "已安装的应用",
        uri: "ms-settings:appsfeatures",
        category: SettingCategory::Apps,
        icon: IconName::Package,
        keywords: &[
            "应用和功能",
            "卸载",
            "应用列表",
            "程序",
            "installed apps",
            "apps",
            "uninstall",
            "programs",
        ],
    },
    SettingItem {
        name: "默认应用",
        uri: "ms-settings:defaultapps",
        category: SettingCategory::Apps,
        icon: IconName::Sparkle,
        keywords: &[
            "默认程序",
            "默认浏览器",
            "文件关联",
            "default apps",
            "default browser",
            "file association",
        ],
    },
    SettingItem {
        name: "启动应用",
        uri: "ms-settings:startupapps",
        category: SettingCategory::Apps,
        icon: IconName::Rocket,
        keywords: &["开机启动", "开机自启", "自启动", "startup", "startup apps", "boot"],
    },
    SettingItem {
        name: "可选功能",
        uri: "ms-settings:optionalfeatures",
        category: SettingCategory::Apps,
        icon: IconName::Modules,
        keywords: &["windows 功能", "optional features", "windows features"],
    },
    // Accounts
    SettingItem {
        name: "你的信息",
        uri: "ms-settings:yourinfo",
        category: SettingCategory::Accounts,
        icon: IconName::User,
        keywords: &["账户信息", "头像", "个人资料", "用户", "account", "profile", "your info"],
    },
    SettingItem {
        name: "登录选项",
        uri: "ms-settings:signinoptions",
        category: SettingCategory::Accounts,
        icon: IconName::Key,
        keywords: &[
            "密码",
            "pin",
            "windows hello",
            "指纹",
            "人脸识别",
            "登录",
            "sign-in",
            "sign in",
            "password",
        ],
    },
    SettingItem {
        name: "家庭和其他用户",
        uri: "ms-settings:otherusers",
        category: SettingCategory::Accounts,
        icon: IconName::Users,
        keywords: &[
            "添加用户",
            "其他用户",
            "家庭",
            "family",
            "other users",
            "add user",
        ],
    },
    // Time & language
    SettingItem {
        name: "日期和时间",
        uri: "ms-settings:dateandtime",
        category: SettingCategory::TimeLanguage,
        icon: IconName::Clock,
        keywords: &[
            "日期",
            "时间",
            "时区",
            "时钟",
            "自动设置时间",
            "date",
            "time",
            "timezone",
            "clock",
        ],
    },
    SettingItem {
        name: "语言和区域",
        uri: "ms-settings:regionlanguage",
        category: SettingCategory::TimeLanguage,
        icon: IconName::Globe,
        keywords: &[
            "语言",
            "区域",
            "输入法",
            "中文",
            "键盘布局",
            "language",
            "region",
            "locale",
            "input method",
        ],
    },
    SettingItem {
        name: "输入",
        uri: "ms-settings:typing",
        category: SettingCategory::TimeLanguage,
        icon: IconName::Keyboard,
        keywords: &[
            "键盘",
            "拼写检查",
            "自动更正",
            "触摸键盘",
            "typing",
            "keyboard",
            "autocorrect",
        ],
    },
    SettingItem {
        name: "语音",
        uri: "ms-settings:speech",
        category: SettingCategory::TimeLanguage,
        icon: IconName::Mic,
        keywords: &["语音识别", "语音包", "speech", "voice", "speech recognition"],
    },
    // Gaming
    SettingItem {
        name: "游戏模式",
        uri: "ms-settings:gaming-gamemode",
        category: SettingCategory::Gaming,
        icon: IconName::Zap,
        keywords: &["游戏", "gaming", "game mode"],
    },
    SettingItem {
        name: "屏幕截图和录制",
        uri: "ms-settings:gaming-gamedvr",
        category: SettingCategory::Gaming,
        icon: IconName::Video,
        keywords: &[
            "游戏栏",
            "捕获",
            "录屏",
            "截图",
            "game bar",
            "gamedvr",
            "capture",
            "recording",
        ],
    },
    // Accessibility
    SettingItem {
        name: "讲述人",
        uri: "ms-settings:easeofaccess-narrator",
        category: SettingCategory::Accessibility,
        icon: IconName::Headphones,
        keywords: &["屏幕阅读器", "读屏", "旁白", "narrator", "screen reader"],
    },
    SettingItem {
        name: "放大镜",
        uri: "ms-settings:easeofaccess-magnifier",
        category: SettingCategory::Accessibility,
        icon: IconName::ZoomIn,
        keywords: &["缩放", "放大", "magnifier", "zoom"],
    },
    SettingItem {
        name: "高对比度",
        uri: "ms-settings:easeofaccess-highcontrast",
        category: SettingCategory::Accessibility,
        icon: IconName::Contrast,
        keywords: &["对比度", "高对比度主题", "high contrast", "contrast"],
    },
    // Privacy & security
    SettingItem {
        name: "摄像头",
        uri: "ms-settings:privacy-webcam",
        category: SettingCategory::PrivacySecurity,
        icon: IconName::Camera,
        keywords: &[
            "相机",
            "摄像头权限",
            "应用权限",
            "camera",
            "webcam",
            "privacy",
        ],
    },
    SettingItem {
        name: "麦克风",
        uri: "ms-settings:privacy-microphone",
        category: SettingCategory::PrivacySecurity,
        icon: IconName::Mic,
        keywords: &["麦克风权限", "录音", "microphone", "privacy"],
    },
    SettingItem {
        name: "Windows 安全中心",
        uri: "ms-settings:windowsdefender",
        category: SettingCategory::PrivacySecurity,
        icon: IconName::ShieldCheck,
        keywords: &[
            "安全中心",
            "杀毒",
            "病毒和威胁防护",
            "防火墙",
            "defender",
            "security",
            "antivirus",
            "firewall",
        ],
    },
    // Windows Update
    SettingItem {
        name: "Windows 更新",
        uri: "ms-settings:windowsupdate",
        category: SettingCategory::WindowsUpdate,
        icon: IconName::Refresh,
        keywords: &[
            "更新",
            "检查更新",
            "系统更新",
            "升级",
            "windows update",
            "update",
            "upgrade",
        ],
    },
    SettingItem {
        name: "恢复",
        uri: "ms-settings:recovery",
        category: SettingCategory::WindowsUpdate,
        icon: IconName::RotateCcw,
        keywords: &[
            "重置电脑",
            "重置",
            "恢复",
            "高级启动",
            "还原",
            "recovery",
            "reset",
            "reset this pc",
        ],
    },
    SettingItem {
        name: "激活",
        uri: "ms-settings:activation",
        category: SettingCategory::WindowsUpdate,
        icon: IconName::Award,
        keywords: &["产品密钥", "激活", "许可证", "正版", "activation", "product key", "license"],
    },
];

/// Opens the Settings page identified by `uri`.
///
/// Only URIs present in [`CATALOG`] are accepted; anything else is rejected before reaching
/// the shell, so no caller-controlled string is ever handed to `ShellExecuteW`.
pub fn open_setting(uri: &str) -> Result<(), String> {
    if !CATALOG.iter().any(|item| item.uri == uri) {
        return Err("不在内置设置目录中的页面".to_owned());
    }
    open_uri(uri)
}

/// Opens a directory in the system file manager (used for the configuration directory).
pub fn open_directory(path: &std::path::Path) -> Result<(), String> {
    if !path.is_dir() {
        return Err(format!("目录不存在：{}", path.display()));
    }
    #[cfg(target_os = "windows")]
    {
        open_uri(&path.to_string_lossy())
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("当前平台不支持打开配置目录".to_owned())
    }
}

#[cfg(target_os = "windows")]
fn open_uri(uri: &str) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;

    let to_wide = |text: &str| -> Vec<u16> { OsStr::new(text).encode_wide().chain(Some(0)).collect() };
    let verb = to_wide("open");
    let target = to_wide(uri);
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            None,
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        Err(format!("ShellExecuteW 返回 {}", result.0 as isize))
    } else {
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
fn open_uri(_uri: &str) -> Result<(), String> {
    Err("当前平台暂不支持打开 Windows 设置".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::filter_items;

    fn matches(query: &str) -> Vec<&'static str> {
        // `filter_items` works on `&[String]` keywords; mirror the catalogue into that shape so
        // the test exercises the exact ranking the launcher uses.
        let entries: Vec<(&'static str, Vec<String>)> = CATALOG
            .iter()
            .map(|item| {
                (
                    item.name,
                    item.keywords.iter().map(|keyword| (*keyword).to_owned()).collect(),
                )
            })
            .collect();
        filter_items(&entries, |entry| entry.0, |entry| entry.1.as_slice(), query)
            .into_iter()
            .map(|index| entries[index].0)
            .collect()
    }

    #[test]
    fn catalog_has_45_items_across_all_categories() {
        assert_eq!(CATALOG.len(), 45);
        for category in SettingCategory::ALL {
            let count = CATALOG
                .iter()
                .filter(|item| item.category == *category)
                .count();
            assert!(count >= 2, "{:?} only has {count} entries", category);
        }
        let covered = SettingCategory::ALL
            .iter()
            .filter(|category| CATALOG.iter().any(|item| item.category == **category))
            .count();
        assert_eq!(covered, SettingCategory::ALL.len());
    }

    #[test]
    fn catalog_names_and_uris_are_unique() {
        let mut names: Vec<&str> = CATALOG.iter().map(|item| item.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), CATALOG.len(), "duplicate setting names");

        let mut uris: Vec<&str> = CATALOG.iter().map(|item| item.uri).collect();
        uris.sort_unstable();
        uris.dedup();
        assert_eq!(uris.len(), CATALOG.len(), "duplicate setting URIs");
    }

    #[test]
    fn catalog_entries_are_well_formed() {
        for item in CATALOG {
            assert!(!item.name.trim().is_empty(), "empty name for {}", item.uri);
            assert_eq!(item.name, item.name.trim(), "untrimmed name {:?}", item.name);
            assert!(
                item.uri.starts_with("ms-settings:"),
                "{} is not an ms-settings URI",
                item.uri
            );
            let slug = &item.uri["ms-settings:".len()..];
            assert!(!slug.is_empty(), "empty slug for {}", item.uri);
            assert!(
                slug.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-'),
                "unexpected character in URI {}",
                item.uri
            );

            assert!(!item.keywords.is_empty(), "{} has no keywords", item.uri);
            assert!(item.keywords.len() <= 12, "{} has too many keywords", item.uri);
            for keyword in item.keywords {
                assert!(!keyword.trim().is_empty(), "empty keyword in {}", item.uri);
                assert_eq!(keyword, &keyword.trim(), "untrimmed keyword {keyword:?}");
                assert!(
                    !keyword.chars().any(|ch| ch.is_ascii_uppercase()),
                    "keyword {keyword:?} in {} must be lowercase",
                    item.uri
                );
                assert!(
                    *keyword != "设置" && *keyword != "settings",
                    "generic keyword {keyword:?} in {} would flood results",
                    item.uri
                );
            }
            let mut unique: Vec<String> = item.keywords.iter().map(|k| k.to_lowercase()).collect();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(unique.len(), item.keywords.len(), "duplicate keyword in {}", item.uri);
        }
    }

    #[test]
    fn category_labels_are_non_empty_and_distinct() {
        let mut labels: Vec<&str> = SettingCategory::ALL
            .iter()
            .map(|category| category.label())
            .collect();
        assert_eq!(labels.len(), 11);
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), 11, "duplicate category labels");
    }

    #[test]
    fn open_setting_rejects_uris_outside_the_catalog() {
        let error = open_setting("ms-settings:not-in-catalog").unwrap_err();
        assert!(error.contains("内置设置目录"), "unexpected error: {error}");
        assert!(open_setting("https://example.com").is_err());
        assert!(open_setting("ms-settings:").is_err());
        // Every catalog URI passes validation; only the platform call decides the rest.
        assert!(CATALOG.iter().all(|item| item.uri.starts_with("ms-settings:")));
    }

    #[test]
    fn catalog_entries_rank_with_the_shared_search() {
        assert_eq!(matches("蓝牙").first(), Some(&"蓝牙"));
        assert_eq!(matches("bluetooth").first(), Some(&"蓝牙"));
        assert_eq!(matches("wifi").first(), Some(&"WLAN"));
        assert_eq!(matches("代理").first(), Some(&"代理"));
        assert_eq!(matches("深色模式").first(), Some(&"颜色"));
        assert_eq!(matches("xianshi").first(), Some(&"显示"));
        assert_eq!(matches("xs").first(), Some(&"显示"));
        assert_eq!(matches("windows 更新").first(), Some(&"Windows 更新"));
        assert_eq!(matches("卸载").first(), Some(&"已安装的应用"));
    }

    #[test]
    fn generic_setting_query_does_not_return_the_whole_catalog() {
        let hits = matches("设置");
        assert!(hits.len() < 15, "too many hits for 设置: {hits:?}");
        assert_eq!(hits.first(), Some(&"图形设置"));
    }
}
