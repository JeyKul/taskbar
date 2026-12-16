//! The catalogue: every setting we can open, by category.

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Modern,  // ms-settings: URI
    Classic, // control.exe argument: file.cpl[,@n] applets only (they run without Explorer;
             // /name pages open inside Explorer, so those map to Settings pages instead)
    Console, // .msc or other program
}

pub struct Item {
    pub cat: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    pub target: &'static str,
    pub words: &'static str,
}

const fn m(cat: &'static str, name: &'static str, target: &'static str, words: &'static str) -> Item {
    Item { cat, name, kind: Kind::Modern, target, words }
}
const fn c(cat: &'static str, name: &'static str, target: &'static str, words: &'static str) -> Item {
    Item { cat, name, kind: Kind::Classic, target, words }
}
const fn x(cat: &'static str, name: &'static str, target: &'static str, words: &'static str) -> Item {
    Item { cat, name, kind: Kind::Console, target, words }
}

#[allow(dead_code)]
pub const CATS: &[&str] = &[
    "All items",
    "System and Security",
    "Network and Internet",
    "Hardware and Sound",
    "Programs",
    "User Accounts",
    "Appearance and Personalization",
    "Taskbar",
    "Clock, Language, and Region",
    "Ease of Access",
    "Administrative Tools",
];

pub static ITEMS: &[Item] = &[
    // System and Security
    c("System and Security", "System (advanced: performance, env vars)", "sysdm.cpl", "computer name environment variables performance virtual memory startup recovery"),
    m("System and Security", "About this PC", "ms-settings:about", "system info rename pc specs"),
    m("System and Security", "Security and Maintenance", "ms-settings:troubleshoot", "action center messages troubleshoot"),
    m("System and Security", "Windows Security", "windowsdefender:", "defender antivirus virus firewall protection"),
    m("System and Security", "Windows Defender Firewall", "windowsdefender://network/", "firewall allow app port"),
    m("System and Security", "Windows Update", "ms-settings:windowsupdate", "updates patch"),
    m("System and Security", "Power Options", "ms-settings:powersleep", "power plan sleep battery lid"),
    m("System and Security", "Power & battery", "ms-settings:powersleep", "sleep screen timeout energy"),
    m("System and Security", "File History", "ms-settings:backup", "backup restore"),
    m("System and Security", "Backup", "ms-settings:backup", "backup image"),
    m("System and Security", "Device encryption (BitLocker)", "ms-settings:deviceencryption", "encrypt drive"),
    m("System and Security", "Disks & volumes (Storage Spaces)", "ms-settings:disksandvolumes", "pool raid"),
    m("System and Security", "Storage", "ms-settings:storagesense", "disk space cleanup storage sense"),
    x("System and Security", "System Restore", "rstrui.exe", "restore point reset"),
    m("System and Security", "Recovery (reset this PC)", "ms-settings:recovery", "reset advanced startup"),
    m("System and Security", "Activation", "ms-settings:activation", "product key license"),
    m("System and Security", "Remote Desktop", "ms-settings:remotedesktop", "rdp remote"),
    m("System and Security", "For developers", "ms-settings:developers", "developer mode sudo"),
    m("System and Security", "Notifications", "ms-settings:notifications", "toast focus do not disturb"),
    m("System and Security", "Multitasking", "ms-settings:multitasking", "snap alt tab virtual desktops"),
    m("System and Security", "Clipboard", "ms-settings:clipboard", "history copy paste"),
    m("System and Security", "Privacy & security", "ms-settings:privacy", "permissions camera microphone location"),
    // Network and Internet
    m("Network and Internet", "Network and Sharing Center", "ms-settings:network-advancedsettings", "network sharing"),
    m("Network and Internet", "Network Connections (adapters)", "ms-settings:network-advancedsettings", "adapter ip dns ethernet ipv4"),
    m("Network and Internet", "Network & internet", "ms-settings:network", "status"),
    m("Network and Internet", "Wi-Fi", "ms-settings:network-wifi", "wireless wlan"),
    m("Network and Internet", "Ethernet", "ms-settings:network-ethernet", "lan cable"),
    m("Network and Internet", "VPN", "ms-settings:network-vpn", "vpn"),
    m("Network and Internet", "Proxy", "ms-settings:network-proxy", "proxy"),
    m("Network and Internet", "Airplane mode", "ms-settings:network-airplanemode", "flight"),
    c("Network and Internet", "Internet Options", "inetcpl.cpl", "internet explorer certificates proxy"),
    m("Network and Internet", "Advanced network settings", "ms-settings:network-advancedsettings", "reset adapters"),
    // Hardware and Sound
    m("Hardware and Sound", "Devices and Printers", "ms-settings:devices", "printer device"),
    m("Hardware and Sound", "Bluetooth & devices", "ms-settings:bluetooth", "bluetooth pair"),
    m("Hardware and Sound", "Printers & scanners", "ms-settings:printers", "printer scanner"),
    c("Hardware and Sound", "Sound (playback/recording devices)", "mmsys.cpl", "audio speakers microphone volume"),
    m("Hardware and Sound", "Sound", "ms-settings:sound", "audio volume output input"),
    c("Hardware and Sound", "Mouse", "main.cpl", "pointer cursor double click wheel"),
    m("Hardware and Sound", "Mouse settings", "ms-settings:mousetouchpad", "pointer speed scroll"),
    c("Hardware and Sound", "Keyboard", "main.cpl @1", "repeat delay cursor blink"),
    m("Hardware and Sound", "Display", "ms-settings:display", "resolution scale monitor brightness night light hdr"),
    m("Hardware and Sound", "AutoPlay", "ms-settings:autoplay", "removable media"),
    c("Hardware and Sound", "Game Controllers", "joy.cpl", "gamepad joystick"),
    x("Hardware and Sound", "Device Manager", "devmgmt.msc", "drivers hardware"),
    x("Hardware and Sound", "Color Management", "colorcpl.exe", "icc profile"),
    m("Hardware and Sound", "Pen & Windows Ink", "ms-settings:pen", "stylus"),
    // Programs
    m("Programs", "Programs and Features", "ms-settings:appsfeatures", "uninstall programs"),
    m("Programs", "Installed apps", "ms-settings:appsfeatures", "uninstall apps"),
    m("Programs", "Default apps", "ms-settings:defaultapps", "file association open with browser"),
    m("Programs", "Optional features", "ms-settings:optionalfeatures", "capabilities"),
    x("Programs", "Default file manager (Files or Windows Explorer)", "tb:files-default", "explorer file manager default folders open replace"),
    x("Programs", "Turn Windows features on or off", "optionalfeatures.exe", "hyper-v wsl features"),
    m("Programs", "Startup apps", "ms-settings:startupapps", "autostart login"),
    // User Accounts
    m("User Accounts", "User Accounts", "ms-settings:accounts", "account password uac"),
    x("User Accounts", "Advanced user accounts (netplwiz)", "netplwiz", "autologon users groups"),
    m("User Accounts", "Your info", "ms-settings:yourinfo", "account picture microsoft account"),
    m("User Accounts", "Sign-in options", "ms-settings:signinoptions", "pin password hello"),
    m("User Accounts", "Other users", "ms-settings:otherusers", "family add user"),
    x("User Accounts", "Credential Manager", "rundll32.exe keymgr.dll,KRShowKeyMgr", "passwords vault"),
    x("User Accounts", "User Account Control settings", "UserAccountControlSettings.exe", "uac prompt"),
    // Appearance and Personalization
    m("Appearance and Personalization", "Personalization", "ms-settings:personalization", "theme"),
    m("Appearance and Personalization", "Background", "ms-settings:personalization-background", "wallpaper"),
    m("Appearance and Personalization", "Colors", "ms-settings:colors", "accent dark mode light"),
    m("Appearance and Personalization", "Themes", "ms-settings:themes", "theme desktop icons"),
    m("Appearance and Personalization", "Lock screen", "ms-settings:lockscreen", "lock"),
    x("Appearance and Personalization", "Taskbar options (displays, windows, pins)", "tb:taskbar", "taskbar multiple monitors displays second screen pins buttons"),
    m("Appearance and Personalization", "Taskbar (Windows)", "ms-settings:taskbar", "tray"),
    // Taskbar
    x("Taskbar", "Taskbar options (displays, windows, pins)", "tb:taskbar", "multiple monitors displays second screen pins buttons all"),
    m("Taskbar", "Notification area icons (Windows)", "ms-settings:taskbar", "tray icons"),
    m("Taskbar", "Notifications", "ms-settings:notifications", "toast banners do not disturb"),
    m("Taskbar", "Date and time", "ms-settings:dateandtime", "clock"),
    x("Appearance and Personalization", "File Explorer Options", "rundll32.exe shell32.dll,Options_RunDLL 0", "folder options hidden files extensions"),
    m("Appearance and Personalization", "Fonts", "ms-settings:fonts", "font install"),
    c("Appearance and Personalization", "Desktop icon settings", "desk.cpl,,@Web", "computer recycle bin icons"),
    x("Appearance and Personalization", "Performance options (visual effects)", "SystemPropertiesPerformance.exe", "animations shadows visual effects"),
    // Clock, Language, and Region
    c("Clock, Language, and Region", "Date and Time", "timedate.cpl", "clock time zone internet time"),
    m("Clock, Language, and Region", "Date & time", "ms-settings:dateandtime", "time zone sync"),
    c("Clock, Language, and Region", "Region (formats)", "intl.cpl", "format date number currency locale"),
    m("Clock, Language, and Region", "Language & region", "ms-settings:regionlanguage", "language display keyboard"),
    m("Clock, Language, and Region", "Typing", "ms-settings:typing", "autocorrect"),
    m("Clock, Language, and Region", "Speech", "ms-settings:speech", "voice"),
    // Ease of Access
    m("Ease of Access", "Accessibility", "ms-settings:easeofaccess", "accessibility ease of access center"),
    m("Ease of Access", "Text size", "ms-settings:easeofaccess-display", "bigger text"),
    m("Ease of Access", "Magnifier", "ms-settings:easeofaccess-magnifier", "zoom"),
    m("Ease of Access", "Narrator", "ms-settings:easeofaccess-narrator", "screen reader"),
    m("Ease of Access", "Contrast themes", "ms-settings:easeofaccess-highcontrast", "high contrast"),
    m("Ease of Access", "Mouse pointer and touch", "ms-settings:easeofaccess-mousepointer", "cursor size"),
    m("Ease of Access", "Keyboard (sticky keys)", "ms-settings:easeofaccess-keyboard", "sticky filter keys on-screen keyboard"),
    // Administrative Tools
    x("Administrative Tools", "Computer Management", "compmgmt.msc", "management"),
    x("Administrative Tools", "Disk Management", "diskmgmt.msc", "partition format volume"),
    x("Administrative Tools", "Services", "services.msc", "service start stop"),
    x("Administrative Tools", "Event Viewer", "eventvwr.msc", "logs errors"),
    x("Administrative Tools", "Task Scheduler", "taskschd.msc", "scheduled tasks"),
    x("Administrative Tools", "Local Group Policy Editor", "gpedit.msc", "policy gpo"),
    x("Administrative Tools", "Local Security Policy", "secpol.msc", "security policy"),
    x("Administrative Tools", "Registry Editor", "regedit.exe", "registry"),
    x("Administrative Tools", "System Configuration", "msconfig.exe", "boot startup"),
    x("Administrative Tools", "System Information", "msinfo32.exe", "hardware info"),
    x("Administrative Tools", "Task Manager", "taskmgr.exe", "processes"),
    x("Administrative Tools", "Resource Monitor", "resmon.exe", "cpu disk network"),
    x("Administrative Tools", "Performance Monitor", "perfmon.msc", "counters"),
    x("Administrative Tools", "Windows Defender Firewall with Advanced Security", "wf.msc", "firewall rules inbound outbound"),
    x("Administrative Tools", "Certificates (current user)", "certmgr.msc", "certificate"),
    x("Administrative Tools", "Disk Cleanup", "cleanmgr.exe", "free space"),
    x("Administrative Tools", "Defragment and Optimize Drives", "dfrgui.exe", "defrag trim"),
    x("Administrative Tools", "ODBC Data Sources", "odbcad32.exe", "database"),
    x("Administrative Tools", "Environment variables", "rundll32.exe sysdm.cpl,EditEnvironmentVariables", "path env"),
];


/// How a category shows in the nav pane and as a Home tile.
pub struct Look {
    pub cat: &'static str,
    pub label: &'static str,
    pub glyph: char,
    pub sub: &'static str,
}

/// Home tiles, in nav order (Segoe Fluent Icons glyphs).
pub static LOOKS: &[Look] = &[
    Look { cat: "System and Security", label: "System & security", glyph: '\u{E770}', sub: "Update, security, power, storage, recovery" },
    Look { cat: "Network and Internet", label: "Network & internet", glyph: '\u{E774}', sub: "Wi-Fi, Ethernet, VPN, proxy, adapters" },
    Look { cat: "Hardware and Sound", label: "Devices & sound", glyph: '\u{E772}', sub: "Bluetooth, printers, display, sound, mouse" },
    Look { cat: "Programs", label: "Apps", glyph: '\u{E71D}', sub: "Installed apps, defaults, startup, features" },
    Look { cat: "User Accounts", label: "Accounts", glyph: '\u{E77B}', sub: "Your info, sign-in, other users, UAC" },
    Look { cat: "Appearance and Personalization", label: "Personalization", glyph: '\u{E771}', sub: "Background, colors, themes, fonts" },
    Look { cat: "Taskbar", label: "Taskbar", glyph: '\u{E7C4}', sub: "Displays, open windows, pinned programs" },
    Look { cat: "Clock, Language, and Region", label: "Time & language", glyph: '\u{E775}', sub: "Date, time zone, region, language" },
    Look { cat: "Ease of Access", label: "Accessibility", glyph: '\u{E776}', sub: "Text size, magnifier, narrator, contrast" },
    Look { cat: "Administrative Tools", label: "Windows tools", glyph: '\u{E90F}', sub: "Services, disks, events, registry, policy" },
];

pub fn count(cat: &str) -> usize {
    ITEMS.iter().filter(|i| i.cat == cat).count()
}
