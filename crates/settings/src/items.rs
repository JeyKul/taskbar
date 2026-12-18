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

const fn m(
    cat: &'static str,
    name: &'static str,
    target: &'static str,
    words: &'static str,
) -> Item {
    Item {
        cat,
        name,
        kind: Kind::Modern,
        target,
        words,
    }
}
const fn c(
    cat: &'static str,
    name: &'static str,
    target: &'static str,
    words: &'static str,
) -> Item {
    Item {
        cat,
        name,
        kind: Kind::Classic,
        target,
        words,
    }
}
const fn x(
    cat: &'static str,
    name: &'static str,
    target: &'static str,
    words: &'static str,
) -> Item {
    Item {
        cat,
        name,
        kind: Kind::Console,
        target,
        words,
    }
}

pub static ITEMS: &[Item] = &[
    // System and Security
    c(
        "System",
        "System (advanced: performance, env vars)",
        "sysdm.cpl",
        "computer name environment variables performance virtual memory startup recovery",
    ),
    m(
        "System",
        "About this PC",
        "ms-settings:about",
        "system info rename pc specs",
    ),
    m(
        "System",
        "Security and Maintenance",
        "ms-settings:troubleshoot",
        "action center messages troubleshoot",
    ),
    m(
        "Privacy",
        "Windows Security",
        "windowsdefender:",
        "defender antivirus virus firewall protection",
    ),
    m(
        "Privacy",
        "Windows Defender Firewall",
        "windowsdefender://network/",
        "firewall allow app port",
    ),
    m(
        "Update",
        "Windows Update",
        "ms-settings:windowsupdate",
        "updates patch",
    ),
    m(
        "System",
        "Power Options",
        "ms-settings:powersleep",
        "power plan sleep battery lid",
    ),
    m(
        "System",
        "Power & battery",
        "ms-settings:powersleep",
        "sleep screen timeout energy",
    ),
    m(
        "System",
        "File History",
        "ms-settings:backup",
        "backup restore",
    ),
    m("System", "Backup", "ms-settings:backup", "backup image"),
    m(
        "System",
        "Device encryption (BitLocker)",
        "ms-settings:deviceencryption",
        "encrypt drive",
    ),
    m(
        "System",
        "Disks & volumes (Storage Spaces)",
        "ms-settings:disksandvolumes",
        "pool raid",
    ),
    m(
        "System",
        "Storage",
        "ms-settings:storagesense",
        "disk space cleanup storage sense",
    ),
    x(
        "System",
        "System Restore",
        "rstrui.exe",
        "restore point reset",
    ),
    m(
        "System",
        "Recovery (reset this PC)",
        "ms-settings:recovery",
        "reset advanced startup",
    ),
    m(
        "System",
        "Activation",
        "ms-settings:activation",
        "product key license",
    ),
    m(
        "System",
        "Remote Desktop",
        "ms-settings:remotedesktop",
        "rdp remote",
    ),
    m(
        "System",
        "For developers",
        "ms-settings:developers",
        "developer mode sudo",
    ),
    m(
        "System",
        "Notifications",
        "ms-settings:notifications",
        "toast focus do not disturb",
    ),
    m(
        "System",
        "Multitasking",
        "ms-settings:multitasking",
        "snap alt tab virtual desktops",
    ),
    m(
        "System",
        "Clipboard",
        "ms-settings:clipboard",
        "history copy paste",
    ),
    m(
        "Privacy",
        "Privacy & security",
        "ms-settings:privacy",
        "permissions camera microphone location",
    ),
    // Network and Internet
    m(
        "Network",
        "Network and Sharing Center",
        "ms-settings:network-advancedsettings",
        "network sharing",
    ),
    m(
        "Network",
        "Network Connections (adapters)",
        "ms-settings:network-advancedsettings",
        "adapter ip dns ethernet ipv4",
    ),
    m(
        "Network",
        "Network & internet",
        "ms-settings:network",
        "status",
    ),
    m(
        "Network",
        "Wi-Fi",
        "ms-settings:network-wifi",
        "wireless wlan",
    ),
    m(
        "Network",
        "Ethernet",
        "ms-settings:network-ethernet",
        "lan cable",
    ),
    m("Network", "VPN", "ms-settings:network-vpn", "vpn"),
    m("Network", "Proxy", "ms-settings:network-proxy", "proxy"),
    m(
        "Network",
        "Airplane mode",
        "ms-settings:network-airplanemode",
        "flight",
    ),
    c(
        "Network",
        "Internet Options",
        "inetcpl.cpl",
        "internet explorer certificates proxy",
    ),
    m(
        "Network",
        "Advanced network settings",
        "ms-settings:network-advancedsettings",
        "reset adapters",
    ),
    // Hardware and Sound
    m(
        "Devices",
        "Devices and Printers",
        "ms-settings:devices",
        "printer device",
    ),
    m(
        "Devices",
        "Bluetooth & devices",
        "ms-settings:bluetooth",
        "bluetooth pair",
    ),
    m(
        "Devices",
        "Printers & scanners",
        "ms-settings:printers",
        "printer scanner",
    ),
    c(
        "System",
        "Sound (playback/recording devices)",
        "mmsys.cpl",
        "audio speakers microphone volume",
    ),
    m(
        "System",
        "Sound",
        "ms-settings:sound",
        "audio volume output input",
    ),
    c(
        "Devices",
        "Mouse",
        "main.cpl",
        "pointer cursor double click wheel",
    ),
    m(
        "Devices",
        "Mouse settings",
        "ms-settings:mousetouchpad",
        "pointer speed scroll",
    ),
    c(
        "Devices",
        "Keyboard",
        "main.cpl @1",
        "repeat delay cursor blink",
    ),
    m(
        "System",
        "Display",
        "ms-settings:display",
        "resolution scale monitor brightness night light hdr",
    ),
    m(
        "Devices",
        "AutoPlay",
        "ms-settings:autoplay",
        "removable media",
    ),
    c("Devices", "Game Controllers", "joy.cpl", "gamepad joystick"),
    x(
        "Devices",
        "Device Manager",
        "devmgmt.msc",
        "drivers hardware",
    ),
    x("Devices", "Color Management", "colorcpl.exe", "icc profile"),
    m("Devices", "Pen & Windows Ink", "ms-settings:pen", "stylus"),
    // Programs
    m(
        "Apps",
        "Programs and Features",
        "ms-settings:appsfeatures",
        "uninstall programs",
    ),
    m(
        "Apps",
        "Installed apps",
        "ms-settings:appsfeatures",
        "uninstall apps",
    ),
    m(
        "Apps",
        "Default apps",
        "ms-settings:defaultapps",
        "file association open with browser",
    ),
    m(
        "Apps",
        "Optional features",
        "ms-settings:optionalfeatures",
        "capabilities",
    ),
    x(
        "Apps",
        "Turn Windows features on or off",
        "optionalfeatures.exe",
        "hyper-v wsl features",
    ),
    m(
        "Apps",
        "Startup apps",
        "ms-settings:startupapps",
        "autostart login",
    ),
    // User Accounts
    m(
        "Accounts",
        "User Accounts",
        "ms-settings:accounts",
        "account password uac",
    ),
    x(
        "Accounts",
        "Advanced user accounts (netplwiz)",
        "netplwiz",
        "autologon users groups",
    ),
    m(
        "Accounts",
        "Your info",
        "ms-settings:yourinfo",
        "account picture microsoft account",
    ),
    m(
        "Accounts",
        "Sign-in options",
        "ms-settings:signinoptions",
        "pin password hello",
    ),
    m(
        "Accounts",
        "Other users",
        "ms-settings:otherusers",
        "family add user",
    ),
    x(
        "Accounts",
        "Credential Manager",
        "rundll32.exe keymgr.dll,KRShowKeyMgr",
        "passwords vault",
    ),
    x(
        "Accounts",
        "User Account Control settings",
        "UserAccountControlSettings.exe",
        "uac prompt",
    ),
    // Appearance and Personalization
    m(
        "Personalization",
        "Personalization",
        "ms-settings:personalization",
        "theme",
    ),
    m(
        "Personalization",
        "Background",
        "ms-settings:personalization-background",
        "wallpaper",
    ),
    m(
        "Personalization",
        "Colors",
        "ms-settings:colors",
        "accent dark mode light",
    ),
    m(
        "Personalization",
        "Themes",
        "ms-settings:themes",
        "theme desktop icons",
    ),
    m(
        "Personalization",
        "Lock screen",
        "ms-settings:lockscreen",
        "lock",
    ),
    // Taskbar
    m(
        "Personalization",
        "Notification area icons (Windows)",
        "ms-settings:taskbar",
        "tray icons",
    ),
    x(
        "Personalization",
        "File Explorer Options",
        "rundll32.exe shell32.dll,Options_RunDLL 0",
        "folder options hidden files extensions",
    ),
    m(
        "Personalization",
        "Fonts",
        "ms-settings:fonts",
        "font install",
    ),
    c(
        "Personalization",
        "Desktop icon settings",
        "desk.cpl,,@Web",
        "computer recycle bin icons",
    ),
    x(
        "Personalization",
        "Performance options (visual effects)",
        "SystemPropertiesPerformance.exe",
        "animations shadows visual effects",
    ),
    // Clock, Language, and Region
    c(
        "Time",
        "Date and Time",
        "timedate.cpl",
        "clock time zone internet time",
    ),
    m(
        "Time",
        "Date & time",
        "ms-settings:dateandtime",
        "time zone sync",
    ),
    c(
        "Time",
        "Region (formats)",
        "intl.cpl",
        "format date number currency locale",
    ),
    m(
        "Time",
        "Language & region",
        "ms-settings:regionlanguage",
        "language display keyboard",
    ),
    m("Time", "Typing", "ms-settings:typing", "autocorrect"),
    m("Time", "Speech", "ms-settings:speech", "voice"),
    // Ease of Access
    m(
        "Accessibility",
        "Accessibility",
        "ms-settings:easeofaccess",
        "accessibility ease of access center",
    ),
    m(
        "Accessibility",
        "Text size",
        "ms-settings:easeofaccess-display",
        "bigger text",
    ),
    m(
        "Accessibility",
        "Magnifier",
        "ms-settings:easeofaccess-magnifier",
        "zoom",
    ),
    m(
        "Accessibility",
        "Narrator",
        "ms-settings:easeofaccess-narrator",
        "screen reader",
    ),
    m(
        "Accessibility",
        "Contrast themes",
        "ms-settings:easeofaccess-highcontrast",
        "high contrast",
    ),
    m(
        "Accessibility",
        "Mouse pointer and touch",
        "ms-settings:easeofaccess-mousepointer",
        "cursor size",
    ),
    m(
        "Accessibility",
        "Keyboard (sticky keys)",
        "ms-settings:easeofaccess-keyboard",
        "sticky filter keys on-screen keyboard",
    ),
    // Administrative Tools
    x("Tools", "Computer Management", "compmgmt.msc", "management"),
    x(
        "Tools",
        "Disk Management",
        "diskmgmt.msc",
        "partition format volume",
    ),
    x("Tools", "Services", "services.msc", "service start stop"),
    x("Tools", "Event Viewer", "eventvwr.msc", "logs errors"),
    x("Tools", "Task Scheduler", "taskschd.msc", "scheduled tasks"),
    x(
        "Tools",
        "Local Group Policy Editor",
        "gpedit.msc",
        "policy gpo",
    ),
    x(
        "Tools",
        "Local Security Policy",
        "secpol.msc",
        "security policy",
    ),
    x("Tools", "Registry Editor", "regedit.exe", "registry"),
    x(
        "Tools",
        "System Configuration",
        "msconfig.exe",
        "boot startup",
    ),
    x(
        "Tools",
        "System Information",
        "msinfo32.exe",
        "hardware info",
    ),
    x("Tools", "Task Manager", "taskmgr.exe", "processes"),
    x(
        "Tools",
        "Resource Monitor",
        "resmon.exe",
        "cpu disk network",
    ),
    x("Tools", "Performance Monitor", "perfmon.msc", "counters"),
    x(
        "Tools",
        "Windows Defender Firewall with Advanced Security",
        "wf.msc",
        "firewall rules inbound outbound",
    ),
    x(
        "Tools",
        "Certificates (current user)",
        "certmgr.msc",
        "certificate",
    ),
    x("Tools", "Disk Cleanup", "cleanmgr.exe", "free space"),
    x(
        "Tools",
        "Defragment and Optimize Drives",
        "dfrgui.exe",
        "defrag trim",
    ),
    x("Tools", "ODBC Data Sources", "odbcad32.exe", "database"),
    m(
        "Update",
        "Update history",
        "ms-settings:windowsupdate-history",
        "installed updates",
    ),
    m(
        "Update",
        "Advanced update options",
        "ms-settings:windowsupdate-options",
        "delivery optimization active hours",
    ),
    m(
        "Privacy",
        "Location",
        "ms-settings:privacy-location",
        "gps location services",
    ),
    m("Privacy", "Camera", "ms-settings:privacy-webcam", "webcam"),
    m(
        "Privacy",
        "Microphone",
        "ms-settings:privacy-microphone",
        "mic",
    ),
    m(
        "Privacy",
        "General privacy (ads, tracking)",
        "ms-settings:privacy-general",
        "advertising id",
    ),
    m(
        "Privacy",
        "Diagnostics & feedback",
        "ms-settings:privacy-feedback",
        "telemetry",
    ),
    m(
        "Privacy",
        "Activity history",
        "ms-settings:privacy-activityhistory",
        "timeline",
    ),
    x(
        "Tools",
        "Environment variables",
        "rundll32.exe sysdm.cpl,EditEnvironmentVariables",
        "path env",
    ),
];

/// How a category shows in the nav pane and as a Home tile.
pub struct Look {
    pub cat: &'static str,
    pub label: &'static str,
    pub glyph: char,
    pub sub: &'static str,
}

/// Navigation sections (Windows 11 order) and Home tiles; `cat` keys the catalogue.
pub static LOOKS: &[Look] = &[
    Look {
        cat: "System",
        label: "System",
        glyph: '\u{E770}',
        sub: "Display, sound, power, storage, about",
    },
    Look {
        cat: "Devices",
        label: "Bluetooth & devices",
        glyph: '\u{E772}',
        sub: "Bluetooth, mouse, keyboard, printers",
    },
    Look {
        cat: "Network",
        label: "Network & internet",
        glyph: '\u{E774}',
        sub: "Wi-Fi, Ethernet, VPN, proxy",
    },
    Look {
        cat: "Personalization",
        label: "Personalization",
        glyph: '\u{E771}',
        sub: "Background, colors, taskbar",
    },
    Look {
        cat: "Apps",
        label: "Apps",
        glyph: '\u{E71D}',
        sub: "Installed apps, startup, default apps",
    },
    Look {
        cat: "Accounts",
        label: "Accounts",
        glyph: '\u{E77B}',
        sub: "Your info, sign-in, other users",
    },
    Look {
        cat: "Time",
        label: "Time & language",
        glyph: '\u{E775}',
        sub: "Date, time zone, region, language",
    },
    Look {
        cat: "Accessibility",
        label: "Accessibility",
        glyph: '\u{E776}',
        sub: "Animations, scroll bars, keyboard",
    },
    Look {
        cat: "Privacy",
        label: "Privacy & security",
        glyph: '\u{E72E}',
        sub: "Location, camera, microphone, Defender",
    },
    Look {
        cat: "Update",
        label: "Windows Update",
        glyph: '\u{E895}',
        sub: "Updates, history, options",
    },
    Look {
        cat: "Tools",
        label: "Windows tools",
        glyph: '\u{E90F}',
        sub: "Services, disks, events, registry",
    },
];
