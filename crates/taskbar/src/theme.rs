//! Theme values (96-DPI units, COLORREF 0x00BBGGRR). Becomes data-driven in the theme step.

pub struct Theme {
    pub height: i32,
    pub start_w: i32,
    pub task_w: i32,
    pub icon: i32,
    pub clock_w: i32,
    pub gap: i32,
    pub tray_cell: i32,
    pub tray_icon: i32,
    pub showdesk_w: i32,
    pub bg: u32,
    pub top_line: u32,
    pub hover: u32,
    pub active: u32,
    pub border: u32,
    pub text: u32,
    pub start_bg: u32,
    pub start_glyph: u32,
    /// Button of a running (not active) program: pinned-only items have none.
    pub running: u32,
    pub running_border: u32,
    /// Line under running programs (brighter under the active one).
    pub accent: u32,
    pub accent_active: u32,
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

pub const W7_FLAT: Theme = Theme {
    height: 40,
    start_w: 54,
    task_w: 62,
    icon: 24,
    clock_w: 76,
    gap: 2,
    tray_cell: 24,
    tray_icon: 16,
    showdesk_w: 15,
    bg: rgb(24, 38, 56),
    top_line: rgb(70, 95, 125),
    hover: rgb(58, 82, 110),
    active: rgb(78, 108, 140),
    border: rgb(130, 160, 190),
    text: rgb(255, 255, 255),
    start_bg: rgb(32, 92, 150),
    start_glyph: rgb(235, 240, 245),
    running: rgb(38, 56, 78),
    running_border: rgb(84, 108, 136),
    accent: rgb(110, 170, 230),
    accent_active: rgb(170, 215, 255),
};
