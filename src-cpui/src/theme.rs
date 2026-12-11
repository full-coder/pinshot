//! Colours and metrics copied from `src/styles.css`, so the CPUI shell can match the
//! WebView UI instead of merely resembling it.

use cpui::Color;

/// `--accent: #e8452c`
pub const ACCENT: u32 = 0xe8_452c;

pub fn accent() -> Color {
    Color::hex(ACCENT)
}

/// `--panel: rgba(28, 28, 30, 0.92)`
pub fn panel() -> Color {
    Color::hex(0x1c1c1e).alpha(0.92)
}

/// `--panel-border: rgba(255, 255, 255, 0.14)`
pub fn panel_border() -> Color {
    Color::hex(0xffffff).alpha(0.14)
}

/// `--text: #f5f5f7`
pub fn text() -> Color {
    Color::hex(0xf5f5f7)
}

/// `--text-dim: rgba(245, 245, 247, 0.62)`
pub fn text_dim() -> Color {
    Color::hex(0xf5f5f7).alpha(0.62)
}

/// `.toolbar button.tool.active { background: var(--accent-soft) }`
pub fn accent_soft() -> Color {
    accent().alpha(0.14)
}

/// The eight palette entries of `PALETTE` in `src/Toolbar.tsx`.
pub const PALETTE: [u32; 8] = [
    0xe8_452c, 0xf5_a623, 0xf8_e71c, 0x7e_d321, 0x4a_90d9, 0x90_13fe, 0xff_ffff, 0x1c_1c1e,
];

// Light pages (settings and history), from `.window`, `.group`, `.card`.

pub fn page() -> Color {
    Color::hex(0xf6f7f9)
}

pub fn card() -> Color {
    Color::hex(0xffffff)
}

pub fn card_border() -> Color {
    Color::hex(0xe3e6ea)
}

pub fn dark_text() -> Color {
    Color::hex(0x1f2329)
}

pub fn mid_text() -> Color {
    Color::hex(0x5a6069)
}

pub fn muted_text() -> Color {
    Color::hex(0x8a9099)
}

#[allow(dead_code)]
pub fn input_border() -> Color {
    Color::hex(0xd5d8dd)
}

pub fn muted() -> Color {
    Color::hex(0xeef0f3)
}
