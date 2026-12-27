use crate::app::icons::IconCache;
use crate::data::Category;

use std::sync::atomic::{AtomicU8, Ordering};

const fn rgb(hex: u32) -> egui::Color32 {
    egui::Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// Semantic colors: a theme may change the mood, never what a color means
/// (warning / success / danger are shared by every theme).
pub struct Palette {
    pub bg_deep: egui::Color32,
    pub bg_header: egui::Color32,
    pub bg_card: egui::Color32,
    pub bg_card_hover: egui::Color32,
    pub separator: egui::Color32,
    pub text: egui::Color32,
    pub text_dim: egui::Color32,
    pub text_faint: egui::Color32,
    /// Brand accent: links, progress, section labels.
    pub accent: egui::Color32,
    pub accent_soft: egui::Color32,
    /// Solid fill of the main action button.
    pub primary: egui::Color32,
    pub primary_hover: egui::Color32,
    /// Focus ring and the glow under a focused tile.
    pub focus: egui::Color32,
    pub focus_glow: egui::Color32,
    pub success: egui::Color32,
    pub success_hover: egui::Color32,
    pub warning: egui::Color32,
    pub danger: egui::Color32,
    pub danger_bg: egui::Color32,
    pub glass_edge: egui::Color32,
}

const SUCCESS: egui::Color32 = rgb(0x30d158);
const SUCCESS_HOVER: egui::Color32 = rgb(0x4cdd70);
const WARNING: egui::Color32 = rgb(0xffd60a);
const DANGER: egui::Color32 = rgb(0xff5f5f);
const DANGER_BG: egui::Color32 = rgb(0x3a1c1c);
/// Rating stars are content, not chrome: same gold in every theme.
pub const STAR: egui::Color32 = WARNING;
/// Plugin adaptive-icon plate colors shared by grid tiles and detail headers.
pub const PLUGIN_PLATE: egui::Color32 = rgb(0x009688);
pub const PLUGIN_PLATE_HI: egui::Color32 = rgb(0x26a69a);

/// Translucent color given as plain RGB + alpha. egui stores premultiplied
/// values, and passing RGB above alpha there renders as additive light.
const fn glow(hex: u32, alpha: u8) -> egui::Color32 {
    let a = alpha as u32;
    egui::Color32::from_rgba_premultiplied(
        (((hex >> 16) & 0xff) * a / 255) as u8,
        (((hex >> 8) & 0xff) * a / 255) as u8,
        ((hex & 0xff) * a / 255) as u8,
        alpha,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub enum ThemeId {
    #[default]
    Midnight,
    Obsidian,
    Aurora,
    Sunset,
    HighContrast,
    VitaClassic,
    Graphite,
    Forest,
    Nebula,
    Sakura,
    Mocha,
    TokyoNight,
    Catppuccin,
    Nord,
    Gruvbox,
    Dracula,
    RosePine,
    Everforest,
    Kanagawa,
    OledBlack,
    Daylight,
    Paper,
    Latte,
}

impl<'de> serde::Deserialize<'de> for ThemeId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        let clean = s.to_ascii_lowercase().replace(['-', '_', ' '], "");
        for theme in Self::ALL {
            let candidate = format!("{theme:?}").to_ascii_lowercase();
            if clean == candidate {
                return Ok(theme);
            }
        }
        Ok(ThemeId::default())
    }
}

impl ThemeId {
    pub const ALL: [Self; 23] = [
        Self::Midnight,
        Self::VitaClassic,
        Self::Obsidian,
        Self::OledBlack,
        Self::Graphite,
        Self::Aurora,
        Self::Forest,
        Self::Nebula,
        Self::Sakura,
        Self::Sunset,
        Self::Mocha,
        Self::TokyoNight,
        Self::Catppuccin,
        Self::Nord,
        Self::Gruvbox,
        Self::Dracula,
        Self::RosePine,
        Self::Everforest,
        Self::Kanagawa,
        Self::HighContrast,
        Self::Daylight,
        Self::Paper,
        Self::Latte,
    ];

    pub fn is_light(self) -> bool {
        matches!(self, Self::Daylight | Self::Paper | Self::Latte)
    }

    pub fn palette(self) -> &'static Palette {
        match self {
            Self::Midnight => &MIDNIGHT,
            Self::Obsidian => &OBSIDIAN,
            Self::OledBlack => &OLED_BLACK,
            Self::Aurora => &AURORA,
            Self::Sunset => &SUNSET,
            Self::HighContrast => &HIGH_CONTRAST,
            Self::VitaClassic => &VITA_CLASSIC,
            Self::Graphite => &GRAPHITE,
            Self::Forest => &FOREST,
            Self::Nebula => &NEBULA,
            Self::Sakura => &SAKURA,
            Self::Mocha => &MOCHA,
            Self::TokyoNight => &TOKYO_NIGHT,
            Self::Catppuccin => &CATPPUCCIN,
            Self::Nord => &NORD,
            Self::Gruvbox => &GRUVBOX,
            Self::Dracula => &DRACULA,
            Self::RosePine => &ROSE_PINE,
            Self::Everforest => &EVERFOREST,
            Self::Kanagawa => &KANAGAWA,
            Self::Daylight => &DAYLIGHT,
            Self::Paper => &PAPER,
            Self::Latte => &LATTE,
        }
    }
}

const DAYLIGHT: Palette = Palette {
    bg_deep: rgb(0xf4f6f9),
    bg_header: rgb(0xffffff),
    bg_card: rgb(0xffffff),
    bg_card_hover: rgb(0xe6ecf4),
    separator: rgb(0xcbd5e1),
    text: rgb(0x0f172a),
    text_dim: rgb(0x334155),
    text_faint: rgb(0x526074),
    accent: rgb(0x0066cc),
    accent_soft: rgb(0x0284c7),
    primary: rgb(0x0066cc),
    primary_hover: rgb(0x0052a3),
    focus: rgb(0x0052a3),
    focus_glow: glow(0x0066cc, 55),
    success: rgb(0x16803c),
    success_hover: rgb(0x156932),
    warning: rgb(0xb45309),
    danger: rgb(0xc81e1e),
    danger_bg: rgb(0xfde8e8),
    glass_edge: glow(0x94a3b8, 0x66),
};

const PAPER: Palette = Palette {
    bg_deep: rgb(0xf7f3ea),
    bg_header: rgb(0xfdfaf3),
    bg_card: rgb(0xfdfaf3),
    bg_card_hover: rgb(0xebe4d4),
    separator: rgb(0xd4cab6),
    text: rgb(0x1f1c18),
    text_dim: rgb(0x453f36),
    text_faint: rgb(0x635b4e),
    accent: rgb(0x0f766e),
    accent_soft: rgb(0x0d9488),
    primary: rgb(0x0f766e),
    primary_hover: rgb(0x115e59),
    focus: rgb(0x0f766e),
    focus_glow: glow(0x0f766e, 55),
    success: rgb(0x16803c),
    success_hover: rgb(0x156932),
    warning: rgb(0xb45309),
    danger: rgb(0xc81e1e),
    danger_bg: rgb(0xfce7e7),
    glass_edge: glow(0xa89f8d, 0x66),
};

const LATTE: Palette = Palette {
    bg_deep: rgb(0xeff1f5),
    bg_header: rgb(0xe6e9ef),
    bg_card: rgb(0xfafbfd),
    bg_card_hover: rgb(0xdce0e8),
    separator: rgb(0xbcc0cc),
    text: rgb(0x282b3a),
    text_dim: rgb(0x4c4f69),
    text_faint: rgb(0x5c5f77),
    accent: rgb(0x1e66f5),
    accent_soft: rgb(0x209fb5),
    primary: rgb(0x1e66f5),
    primary_hover: rgb(0x1752c7),
    focus: rgb(0x1e66f5),
    focus_glow: glow(0x1e66f5, 55),
    success: rgb(0x2e8540),
    success_hover: rgb(0x256b33),
    warning: rgb(0xbd6b00),
    danger: rgb(0xc81d3d),
    danger_bg: rgb(0xfbe5ea),
    glass_edge: glow(0x8c8fa1, 0x66),
};

const MIDNIGHT: Palette = Palette {
    bg_deep: rgb(0x000000),
    bg_header: rgb(0x000000),
    bg_card: rgb(0x121314),
    bg_card_hover: rgb(0x1f1f1f),
    separator: rgb(0x2e3033),
    text: rgb(0xffffff),
    text_dim: rgb(0xcccccc),
    text_faint: rgb(0x8c8c8c),
    accent: rgb(0x53b1ff),
    accent_soft: rgb(0x53b1ff),
    primary: rgb(0x0070cc),
    primary_hover: rgb(0x1eaedb),
    focus: rgb(0x1eaedb),
    focus_glow: glow(0x0070cc, 90),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x2e3033, 0x55),
};

const OBSIDIAN: Palette = Palette {
    bg_deep: rgb(0x0b0c10),
    bg_header: rgb(0x111318),
    bg_card: rgb(0x1c1e24),
    bg_card_hover: rgb(0x2a2d35),
    separator: rgb(0x34373f),
    text: rgb(0xf5f5f7),
    text_dim: rgb(0xc8cad0),
    text_faint: rgb(0x8f939c),
    accent: rgb(0x4c8dff),
    accent_soft: rgb(0x8ab4ff),
    primary: rgb(0x1f6fe5),
    primary_hover: rgb(0x3b82f6),
    focus: rgb(0xffffff),
    focus_glow: glow(0xffffff, 28),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x3a3d45, 0x66),
};

const OLED_BLACK: Palette = Palette {
    bg_deep: rgb(0x000000),
    bg_header: rgb(0x000000),
    bg_card: rgb(0x0a0a0a),
    bg_card_hover: rgb(0x1a1a1a),
    separator: rgb(0x2d2d2d),
    text: rgb(0xf5f5f7),
    text_dim: rgb(0xc8cad0),
    text_faint: rgb(0x8f939c),
    accent: rgb(0x4c8dff),
    accent_soft: rgb(0x8ab4ff),
    primary: rgb(0x1f6fe5),
    primary_hover: rgb(0x3b82f6),
    focus: rgb(0xffffff),
    focus_glow: glow(0xffffff, 28),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x3a3d45, 0x66),
};

const AURORA: Palette = Palette {
    bg_deep: rgb(0x04161a),
    bg_header: rgb(0x08222a),
    bg_card: rgb(0x0f2f38),
    bg_card_hover: rgb(0x17414c),
    separator: rgb(0x245059),
    text: rgb(0xf0fbfa),
    text_dim: rgb(0xc2dedb),
    text_faint: rgb(0x80aaa6),
    accent: rgb(0x2dd4bf),
    accent_soft: rgb(0x7ae8d9),
    primary: rgb(0x0f766e),
    primary_hover: rgb(0x0d9488),
    focus: rgb(0xd5fff8),
    focus_glow: glow(0x2dd4bf, 45),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x1d4a52, 0x66),
};

const SUNSET: Palette = Palette {
    bg_deep: rgb(0x160a14),
    bg_header: rgb(0x22101e),
    bg_card: rgb(0x301829),
    bg_card_hover: rgb(0x45223a),
    separator: rgb(0x5a3150),
    text: rgb(0xfff5f0),
    text_dim: rgb(0xead0d6),
    text_faint: rgb(0xb88f9f),
    accent: rgb(0xff7a45),
    accent_soft: rgb(0xffb38a),
    primary: rgb(0xc2410c),
    primary_hover: rgb(0xd9480f),
    focus: rgb(0xffe4d6),
    focus_glow: glow(0xff7a45, 45),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x4a2640, 0x66),
};

const HIGH_CONTRAST: Palette = Palette {
    bg_deep: rgb(0x000000),
    bg_header: rgb(0x000000),
    bg_card: rgb(0x141414),
    bg_card_hover: rgb(0x2a2a2a),
    separator: rgb(0x8a8a8a),
    text: rgb(0xffffff),
    text_dim: rgb(0xeeeeee),
    text_faint: rgb(0xc4c4c4),
    accent: rgb(0x66b3ff),
    accent_soft: rgb(0x99ccff),
    primary: rgb(0x0050d0),
    primary_hover: rgb(0x1a66e0),
    focus: rgb(0xffd60a),
    focus_glow: glow(0xffd60a, 40),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0xffffff, 0x80),
};

const VITA_CLASSIC: Palette = Palette {
    bg_deep: rgb(0x061a33),
    bg_header: rgb(0x0a2445),
    bg_card: rgb(0x103059),
    bg_card_hover: rgb(0x1a4275),
    separator: rgb(0x2b5a8f),
    text: rgb(0xf2f8ff),
    text_dim: rgb(0xc4d9f0),
    text_faint: rgb(0x86a6cc),
    accent: rgb(0x00a2ff),
    accent_soft: rgb(0x6cc8ff),
    primary: rgb(0x0067c0),
    primary_hover: rgb(0x0a7fd9),
    focus: rgb(0xf2f8ff),
    focus_glow: glow(0x00a2ff, 50),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x2b5a8f, 0x66),
};

const GRAPHITE: Palette = Palette {
    bg_deep: rgb(0x121212),
    bg_header: rgb(0x181818),
    bg_card: rgb(0x232323),
    bg_card_hover: rgb(0x303030),
    separator: rgb(0x3d3d3d),
    text: rgb(0xf2f2f2),
    text_dim: rgb(0xcfcfcf),
    text_faint: rgb(0x959595),
    accent: rgb(0xe0e0e0),
    accent_soft: rgb(0xbdbdbd),
    primary: rgb(0x4a4a4a),
    primary_hover: rgb(0x5c5c5c),
    focus: rgb(0xffffff),
    focus_glow: glow(0xffffff, 24),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x444444, 0x66),
};

const FOREST: Palette = Palette {
    bg_deep: rgb(0x0a140d),
    bg_header: rgb(0x0f1d13),
    bg_card: rgb(0x16291b),
    bg_card_hover: rgb(0x213a27),
    separator: rgb(0x2f5236),
    text: rgb(0xf1faf2),
    text_dim: rgb(0xcde3d0),
    text_faint: rgb(0x8fb095),
    accent: rgb(0x4ade80),
    accent_soft: rgb(0x86efac),
    primary: rgb(0x15803d),
    primary_hover: rgb(0x16a34a),
    focus: rgb(0xe6ffe9),
    focus_glow: glow(0x4ade80, 40),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x2f5236, 0x66),
};

const NEBULA: Palette = Palette {
    bg_deep: rgb(0x0f0a1f),
    bg_header: rgb(0x16102b),
    bg_card: rgb(0x21183d),
    bg_card_hover: rgb(0x2e2354),
    separator: rgb(0x44366f),
    text: rgb(0xf6f3ff),
    text_dim: rgb(0xd6cdf0),
    text_faint: rgb(0x9e92c4),
    accent: rgb(0xa78bfa),
    accent_soft: rgb(0xc4b5fd),
    primary: rgb(0x6d28d9),
    primary_hover: rgb(0x7c3aed),
    focus: rgb(0xede6ff),
    focus_glow: glow(0xa78bfa, 45),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x44366f, 0x66),
};

const SAKURA: Palette = Palette {
    bg_deep: rgb(0x1a0d14),
    bg_header: rgb(0x24121c),
    bg_card: rgb(0x331a28),
    bg_card_hover: rgb(0x472438),
    separator: rgb(0x6b3a55),
    text: rgb(0xfff4f8),
    text_dim: rgb(0xf0d2df),
    text_faint: rgb(0xc095a9),
    accent: rgb(0xf472b6),
    accent_soft: rgb(0xf9a8d4),
    primary: rgb(0xbe185d),
    primary_hover: rgb(0xdb2777),
    focus: rgb(0xffe4f0),
    focus_glow: glow(0xf472b6, 45),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x6b3a55, 0x66),
};

const MOCHA: Palette = Palette {
    bg_deep: rgb(0x15100c),
    bg_header: rgb(0x1d1611),
    bg_card: rgb(0x2a2019),
    bg_card_hover: rgb(0x3a2d23),
    separator: rgb(0x54422f),
    text: rgb(0xfaf4ee),
    text_dim: rgb(0xe3d3c3),
    text_faint: rgb(0xab9682),
    accent: rgb(0xd4a373),
    accent_soft: rgb(0xe9c79f),
    primary: rgb(0x8b5a2b),
    primary_hover: rgb(0xa0693a),
    focus: rgb(0xfff1e0),
    focus_glow: glow(0xd4a373, 40),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x54422f, 0x66),
};

const TOKYO_NIGHT: Palette = Palette {
    bg_deep: rgb(0x16161e),
    bg_header: rgb(0x1a1b26),
    bg_card: rgb(0x24283b),
    bg_card_hover: rgb(0x292e42),
    separator: rgb(0x3b4261),
    text: rgb(0xc0caf5),
    text_dim: rgb(0xa9b1d6),
    text_faint: rgb(0x8089b3),
    accent: rgb(0x7aa2f7),
    accent_soft: rgb(0x7dcfff),
    primary: rgb(0x3d59a1),
    primary_hover: rgb(0x4a6bc0),
    focus: rgb(0xc0caf5),
    focus_glow: glow(0x7aa2f7, 45),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x3b4261, 0x80),
};

const CATPPUCCIN: Palette = Palette {
    bg_deep: rgb(0x11111b),
    bg_header: rgb(0x181825),
    bg_card: rgb(0x1e1e2e),
    bg_card_hover: rgb(0x313244),
    separator: rgb(0x45475a),
    text: rgb(0xcdd6f4),
    text_dim: rgb(0xbac2de),
    text_faint: rgb(0x9399b2),
    accent: rgb(0xcba6f7),
    accent_soft: rgb(0xb4befe),
    primary: rgb(0x8839ef),
    primary_hover: rgb(0x9d5bf5),
    focus: rgb(0xf5e0dc),
    focus_glow: glow(0xcba6f7, 45),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x45475a, 0x80),
};

const NORD: Palette = Palette {
    bg_deep: rgb(0x242933),
    bg_header: rgb(0x2e3440),
    bg_card: rgb(0x3b4252),
    bg_card_hover: rgb(0x434c5e),
    separator: rgb(0x4c566a),
    text: rgb(0xeceff4),
    text_dim: rgb(0xd8dee9),
    text_faint: rgb(0xaab1c0),
    accent: rgb(0x88c0d0),
    accent_soft: rgb(0x8fbcbb),
    primary: rgb(0x4c6a94),
    primary_hover: rgb(0x5e81ac),
    focus: rgb(0xeceff4),
    focus_glow: glow(0x88c0d0, 45),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x4c566a, 0x80),
};

const GRUVBOX: Palette = Palette {
    bg_deep: rgb(0x1d2021),
    bg_header: rgb(0x282828),
    bg_card: rgb(0x32302f),
    bg_card_hover: rgb(0x3c3836),
    separator: rgb(0x504945),
    text: rgb(0xfbf1c7),
    text_dim: rgb(0xebdbb2),
    text_faint: rgb(0xbdae93),
    accent: rgb(0xfe8019),
    accent_soft: rgb(0x8ec07c),
    primary: rgb(0x076678),
    primary_hover: rgb(0x458588),
    focus: rgb(0xfbf1c7),
    focus_glow: glow(0xfe8019, 40),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x504945, 0x80),
};

const DRACULA: Palette = Palette {
    bg_deep: rgb(0x21222c),
    bg_header: rgb(0x282a36),
    bg_card: rgb(0x343746),
    bg_card_hover: rgb(0x44475a),
    separator: rgb(0x6272a4),
    text: rgb(0xf8f8f2),
    text_dim: rgb(0xe2e2dc),
    text_faint: rgb(0xb0b8dc),
    accent: rgb(0xbd93f9),
    accent_soft: rgb(0xff79c6),
    primary: rgb(0x7c4dcc),
    primary_hover: rgb(0x9061e0),
    focus: rgb(0xf8f8f2),
    focus_glow: glow(0xbd93f9, 45),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x6272a4, 0x80),
};

const ROSE_PINE: Palette = Palette {
    bg_deep: rgb(0x191724),
    bg_header: rgb(0x1f1d2e),
    bg_card: rgb(0x26233a),
    bg_card_hover: rgb(0x403d52),
    separator: rgb(0x524f67),
    text: rgb(0xe0def4),
    text_dim: rgb(0xcfcce6),
    text_faint: rgb(0xa29fbd),
    accent: rgb(0xc4a7e7),
    accent_soft: rgb(0xebbcba),
    primary: rgb(0x6e5a9a),
    primary_hover: rgb(0x7d68ab),
    focus: rgb(0xebbcba),
    focus_glow: glow(0xc4a7e7, 45),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x524f67, 0x80),
};

const EVERFOREST: Palette = Palette {
    bg_deep: rgb(0x1e2326),
    bg_header: rgb(0x232a2e),
    bg_card: rgb(0x2d353b),
    bg_card_hover: rgb(0x3d484d),
    separator: rgb(0x475258),
    text: rgb(0xd3c6aa),
    text_dim: rgb(0xc9bd9f),
    text_faint: rgb(0xa0aba3),
    accent: rgb(0xa7c080),
    accent_soft: rgb(0x83c092),
    primary: rgb(0x3f6b4e),
    primary_hover: rgb(0x4d7d5c),
    focus: rgb(0xd3c6aa),
    focus_glow: glow(0xa7c080, 40),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x475258, 0x80),
};

const KANAGAWA: Palette = Palette {
    bg_deep: rgb(0x16161d),
    bg_header: rgb(0x1f1f28),
    bg_card: rgb(0x2a2a37),
    bg_card_hover: rgb(0x363646),
    separator: rgb(0x54546d),
    text: rgb(0xdcd7ba),
    text_dim: rgb(0xc8c093),
    text_faint: rgb(0xa6a69c),
    accent: rgb(0x7e9cd8),
    accent_soft: rgb(0x7fb4ca),
    primary: rgb(0x2d4f67),
    primary_hover: rgb(0x3a6585),
    focus: rgb(0xdcd7ba),
    focus_glow: glow(0x7e9cd8, 45),
    success: SUCCESS,
    success_hover: SUCCESS_HOVER,
    warning: WARNING,
    danger: DANGER,
    danger_bg: DANGER_BG,
    glass_edge: glow(0x54546d, 0x80),
};

static ACTIVE: AtomicU8 = AtomicU8::new(0);

/// The active palette; read every frame, so a theme change repaints everything.
pub fn pal() -> &'static Palette {
    ThemeId::ALL[ACTIVE.load(Ordering::Relaxed) as usize % ThemeId::ALL.len()].palette()
}

pub fn active_theme() -> ThemeId {
    ThemeId::ALL[ACTIVE.load(Ordering::Relaxed) as usize % ThemeId::ALL.len()]
}

/// Theme whose palette egui's `Visuals` were last built from.
static APPLIED: AtomicU8 = AtomicU8::new(u8::MAX);

/// Switch the palette; widgets read `pal()` so they follow on the next frame.
pub fn set_theme(theme: ThemeId) {
    let index = ThemeId::ALL.iter().position(|&t| t == theme).unwrap_or(0);
    ACTIVE.store(index as u8, Ordering::Relaxed);
}

/// Rebuild egui's own visuals (panel fill, selection) after a theme change.
pub fn sync_visuals(ctx: &egui::Context) {
    let active = ACTIVE.load(Ordering::Relaxed);
    if APPLIED.swap(active, Ordering::Relaxed) != active {
        apply_visuals(ctx);
    }
    let reduce = reduce_motion();
    if MOTION_APPLIED.swap(u8::from(reduce), Ordering::Relaxed) != u8::from(reduce) {
        ctx.style_mut(|style| style.animation_time = if reduce { 0.0 } else { ANIMATION_TIME });
    }
}

static REDUCE_MOTION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// `reduce_motion` value egui's style was last built for (`u8::MAX`: never).
static MOTION_APPLIED: AtomicU8 = AtomicU8::new(u8::MAX);

/// "Reduce motion" setting: no looping effects, no entrance animations.
pub fn reduce_motion() -> bool {
    REDUCE_MOTION.load(Ordering::Relaxed)
}

pub fn set_reduce_motion(on: bool) {
    REDUCE_MOTION.store(on, Ordering::Relaxed);
}

/// Time-driven effects (focus halo, Home carousel) run for this long after the last input.
pub const LIVELY_AFTER_INPUT: std::time::Duration = std::time::Duration::from_secs(10);
const LIVELY_FRAME_TIME: std::time::Duration = std::time::Duration::from_millis(33);
const LIVELY_KEY: &str = "lively";

pub fn set_lively(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(LIVELY_KEY), on));
}

/// Whether a time-driven effect may move this frame; if so, asks for the next frame (~30 fps).
/// Only screens that show such an effect pay for those frames.
pub fn keep_alive(ctx: &egui::Context) -> bool {
    let on = !reduce_motion() && ctx.data(|d| d.get_temp::<bool>(egui::Id::new(LIVELY_KEY))).unwrap_or(false);
    if on {
        ctx.request_repaint_after(LIVELY_FRAME_TIME);
    }
    on
}

/// 0 → 1 over `secs` each time `id` starts being drawn again (it was skipped for a frame or more); 1 under reduce motion.
pub fn appear_t(ctx: &egui::Context, id: egui::Id, secs: f64) -> f32 {
    if reduce_motion() {
        return 1.0;
    }
    let now = ctx.input(|i| i.time);
    let pass = ctx.cumulative_pass_nr();
    let start = ctx.data_mut(|d| {
        let (start, last) = d.get_temp_mut_or_insert_with(id, || (now, pass));
        if *last + 1 < pass {
            *start = now;
        }
        *last = pass;
        *start
    });
    let t = ((now - start) / secs).clamp(0.0, 1.0) as f32;
    if t < 1.0 {
        ctx.request_repaint();
    }
    t * t * (3.0 - 2.0 * t)
}

/// Lifts a modal 14 px into place while egui fades it in. `id` is the modal's Area id:
/// it is also noted as open this frame, so `fade_out_closed_modals` can fade it away later.
pub fn rise(ctx: &egui::Context, id: egui::Id) -> egui::Vec2 {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        let open = d.get_temp_mut_or_default::<(u64, Vec<egui::Id>)>(egui::Id::new(OPEN_MODALS));
        if open.0 != pass {
            *open = (pass, Vec::new());
        }
        open.1.push(id);
    });
    egui::vec2(0.0, (1.0 - appear_t(ctx, id.with("rise"), 0.15)) * 14.0)
}

const OPEN_MODALS: &str = "open_modals";
const MODAL_GHOST: &str = "modal_ghost";
/// The dark backdrops drawn behind the modals (Order::Middle).
const MODAL_SCRIMS: [&str; 9] = [
    "modal_scrim",
    "downloads_modal_scrim",
    "bg_plugin_modal_scrim",
    "self_update_modal_scrim",
    "filter_picker_scrim",
    "queue_prompt_scrim",
    "update_all_scrim",
    "news_modal_scrim",
    "urgent_news_scrim",
];

#[derive(Clone, Default)]
struct ModalGhost {
    shapes: Vec<(egui::Order, egui::epaint::ClippedShape)>,
    closed_at: Option<f64>,
}

/// Call last in a frame. While a modal is open its painted shapes are kept; the frame after
/// it closes they are painted again, fading out over 0.12 s, instead of vanishing at once.
pub fn fade_out_closed_modals(ctx: &egui::Context) {
    if reduce_motion() {
        return;
    }
    let pass = ctx.cumulative_pass_nr();
    let ghost_id = egui::Id::new(MODAL_GHOST);
    let open = ctx.data(|d| d.get_temp::<(u64, Vec<egui::Id>)>(egui::Id::new(OPEN_MODALS)))
        .filter(|open| open.0 == pass)
        .map(|open| open.1)
        .unwrap_or_default();
    if !open.is_empty() {
        let layers = open.iter().map(|id| egui::LayerId::new(egui::Order::Foreground, *id))
            .chain(MODAL_SCRIMS.iter().map(|id| egui::LayerId::new(egui::Order::Middle, egui::Id::new(*id))));
        let shapes = ctx.graphics(|g| {
            layers.flat_map(|layer| {
                g.get(layer).into_iter().flat_map(move |list| list.all_entries().map(move |s| (layer.order, s.clone())))
            }).collect()
        });
        ctx.data_mut(|d| d.insert_temp(ghost_id, ModalGhost { shapes, closed_at: None }));
        return;
    }
    let Some(mut ghost) = ctx.data(|d| d.get_temp::<ModalGhost>(ghost_id)).filter(|g| !g.shapes.is_empty()) else {
        return;
    };
    let now = ctx.input(|i| i.time);
    let closed_at = *ghost.closed_at.get_or_insert(now);
    let t = ((now - closed_at) / 0.12) as f32;
    if t >= 1.0 {
        ctx.data_mut(|d| d.remove::<ModalGhost>(ghost_id));
        return;
    }
    for (order, clipped) in &ghost.shapes {
        let mut painter = ctx.layer_painter(egui::LayerId::new(*order, ghost_id)).with_clip_rect(clipped.clip_rect);
        painter.set_opacity(1.0 - t);
        painter.add(clipped.shape.clone());
    }
    ctx.data_mut(|d| d.insert_temp(ghost_id, ghost));
    ctx.request_repaint();
}

/// A PS5-style notification: slides in from the top-right edge with the game's cover,
/// stays ~3 s and slides back out.
pub fn toast(ctx: &egui::Context, text: &str, art: Option<egui::TextureId>, age: std::time::Duration) {
    const SHOW: f32 = 3.0;
    const SLIDE: f32 = 0.25;
    let age = age.as_secs_f32();
    if age >= SHOW + SLIDE {
        return;
    }
    // 0 = off screen, 1 = in place; in on arrival, out at the end
    let t = if reduce_motion() { 1.0 } else { (age / SLIDE).min(1.0).min((SHOW + SLIDE - age) / SLIDE) };
    let t = 1.0 - (1.0 - t).powi(3);
    if t < 1.0 {
        ctx.request_repaint();
    } else {
        ctx.request_repaint_after(std::time::Duration::from_secs_f32((SHOW - age).max(0.01)));
    }
    egui::Area::new(egui::Id::new("toast"))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .fade_in(false)
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-SCREEN_MARGIN + (1.0 - t) * 320.0, 46.0))
        .show(ctx, |ui| {
            ui.multiply_opacity(t);
            egui::Frame::NONE
                .fill(glass_modal(pal().bg_card))
                .stroke(egui::Stroke::new(1.0_f32, pal().accent_soft))
                .corner_radius(RADIUS_LG)
                .inner_margin(egui::vec2(8.0, 8.0))
                .show(ui, |ui| {
                    ui.set_max_width(300.0);
                    ui.horizontal(|ui| {
                        if let Some(art) = art {
                            let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(36.0), egui::Sense::hover());
                            ui.painter().add(
                                egui::epaint::RectShape::filled(rect, RADIUS_SM, egui::Color32::WHITE)
                                    .with_texture(art, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0))),
                            );
                            ui.add_space(4.0);
                        }
                        ui.add(egui::Label::new(egui::RichText::new(text).size(FONT_BODY).color(pal().text)).wrap());
                    });
                });
        });
}

/// Glides a value (a bar, a cursor) to `target` instead of jumping; jumps under reduce motion.
pub fn glide(ctx: &egui::Context, id: egui::Id, target: f32) -> f32 {
    ctx.animate_value_with_time(id, target, if reduce_motion() { 0.0 } else { 0.2 })
}

/// The focus highlight of a list: slides from the last focused row to `target` instead of
/// jumping; snaps when the list was not drawn on the previous frame or under reduce motion.
pub fn glide_rect(ctx: &egui::Context, id: egui::Id, target: egui::Rect) -> egui::Rect {
    let pass = ctx.cumulative_pass_nr();
    let fresh = ctx.data_mut(|d| std::mem::replace(d.get_temp_mut_or_insert_with(id, || pass), pass) + 1 < pass);
    let secs = if fresh || reduce_motion() { 0.0 } else { 0.12 };
    let v = |axis: &str, value: f32| ctx.animate_value_with_time(id.with(axis), value, secs);
    egui::Rect::from_min_max(
        egui::pos2(v("l", target.left()), v("t", target.top())),
        egui::pos2(v("r", target.right()), v("b", target.bottom())),
    )
}

const ANIMATION_TIME: f32 = 0.12;
pub const GLASS_ALPHA: f32 = 0.88;
pub const FONT_MICRO: f32 = 12.0;
pub const FONT_SMALL: f32 = 13.0;
pub const FONT_BODY: f32 = 15.0;
pub const FONT_LARGE: f32 = 16.0;
pub const FONT_TITLE: f32 = 18.0;
pub const FONT_HEADLINE: f32 = 24.0;

pub fn font(size: f32) -> egui::FontId {
    if size >= DISPLAY_MIN_SIZE {
        egui::FontId::new(size, egui::FontFamily::Name(DISPLAY_FAMILY.into()))
    } else {
        egui::FontId::proportional(size)
    }
}

const DISPLAY_FAMILY: &str = "display";
const DISPLAY_MIN_SIZE: f32 = 22.0;
/// Packed from `static/fonts` into `app0:fonts` (Noto Sans SC is bundled; SST is optional at build time).
const FONTS_DIR: &str = "app0:fonts";

/// egui panics on bytes that are not a font, so anything without a TrueType header is refused.
fn bundled_font(file: &str) -> Option<Vec<u8>> {
    let bytes = std::fs::read(format!("{FONTS_DIR}/{file}")).ok()?;
    if !is_truetype(&bytes) {
        crate::install::log_file(&format!("ignoring {file}: not a TrueType font"));
        return None;
    }
    Some(bytes)
}

fn is_truetype(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0, 1, 0, 0])
}

/// Puts SST ahead of egui's Latin defaults and appends the CJK fallback after both.
fn add_text_fonts(
    fonts: &mut egui::FontDefinitions,
    regular: Option<Vec<u8>>,
    light: Option<Vec<u8>>,
    cjk: Option<Vec<u8>>,
) {
    let prepend = |fonts: &mut egui::FontDefinitions, family: egui::FontFamily, name: &str, bytes: Vec<u8>| {
        fonts.font_data.insert(name.to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        fonts.families.entry(family).or_default().insert(0, name.to_owned());
    };
    if let Some(bytes) = regular {
        prepend(fonts, egui::FontFamily::Proportional, "sst-regular", bytes);
    }
    if let Some(bytes) = cjk {
        fonts.font_data.insert("noto-sans-sc".to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        fonts.families.entry(egui::FontFamily::Proportional).or_default().push("noto-sans-sc".to_owned());
    }
    // Always registered: `font()` names this family whether or not the file exists.
    let display = egui::FontFamily::Name(DISPLAY_FAMILY.into());
    let fallback = fonts.families[&egui::FontFamily::Proportional].clone();
    fonts.families.insert(display.clone(), fallback);
    if let Some(bytes) = light {
        prepend(fonts, display, "sst-light", bytes);
    }
}

/// PS5 lists: the focused item is full color, everything else recedes.
pub fn dim(color: egui::Color32, focused: bool) -> egui::Color32 {
    if focused { color } else { color.gamma_multiply(0.45) }
}

/// Faint wash behind an unfocused button or the focused list item: white on dark themes,
/// the text color on light ones (a white wash vanishes on a light background).
pub fn wash() -> egui::Color32 {
    if active_theme().is_light() { pal().text.gamma_multiply(0.12) } else { glow(0xffffff, 0x1a) }
}

/// PS5 button: solid when focused, a faint wash otherwise. Returns the text color to use.
/// Dark themes: a white pill; light themes: a text-colored one, so it still stands out.
pub fn focus_pill(painter: &egui::Painter, rect: egui::Rect, focused: bool) -> egui::Color32 {
    let (fill, text) = match (focused, active_theme().is_light()) {
        (true, false) => (egui::Color32::WHITE, rgb(0x121314)),
        (true, true) => (pal().text, pal().bg_deep),
        (false, _) => (wash(), pal().text),
    };
    painter.rect_filled(rect, rect.height() / 2.0, fill);
    text
}

/// Click response for a drawn control whose visible `rect` is shorter than a finger.
pub fn touch_target(ui: &egui::Ui, rect: egui::Rect, id: egui::Id) -> egui::Response {
    let grow = ((TOUCH_MIN - rect.height()) / 2.0).max(0.0);
    ui.interact(rect.expand2(egui::vec2(0.0, grow)), id, egui::Sense::click())
}

pub fn glass(color: egui::Color32) -> egui::Color32 {
    color.gamma_multiply(GLASS_ALPHA)
}

pub fn glass_modal(color: egui::Color32) -> egui::Color32 {
    color.gamma_multiply(0.92)
}

pub const RADIUS_XS: f32 = 5.0;
pub const RADIUS_SM: f32 = 8.0;
pub const RADIUS_MD: f32 = 10.0;
pub const RADIUS_LG: f32 = 14.0;
pub const CARD_RADIUS: f32 = 12.0;
pub const HINT_BAR_HEIGHT: f32 = 38.0;
pub const SEARCH_FIELD_WIDTH: f32 = 160.0;
pub const SEARCH_FIELD_HEIGHT: f32 = 34.0;
pub const SEARCH_CLEAR_SIZE: f32 = 22.0;
pub const GRID_COLUMNS: usize = 5;
pub const ART_LOOKAHEAD: usize = 6;
pub const GRID_COL_SPACING: f32 = 12.0;
pub const GRID_ROW_SPACING: f32 = 8.0;
pub const GRID_BOTTOM_PAD: f32 = 12.0;
pub const TILE_LABEL_HEIGHT: f32 = 22.0;
pub const TILE_LABEL_GAP: f32 = 4.0;
pub const COVER_ASPECT: f32 = 1.0;
pub const SCREEN_MARGIN: f32 = 20.0;
pub const SIDEBAR_WIDTH: f32 = 146.0;
pub const SIDEBAR_GAP: f32 = 14.0;
pub const SIDEBAR_ROW_HEIGHT: f32 = 34.0;
pub const HEADER_HEIGHT: f32 = 44.0;
pub const TAB_PILL_HEIGHT: f32 = 34.0;
pub const FOCUS_STROKE: f32 = 2.5;
/// Shortest a tap target may be; smaller chips keep their look and only grow the area that takes the touch.
pub const TOUCH_MIN: f32 = 40.0;
pub const SCROLLBAR_RESERVE: f32 = 6.0;
pub const PRESS_SHRINK: f32 = 1.5;
pub const SELECT_SCALE: f32 = 1.02;

static LOGO_TEXTURE: std::sync::OnceLock<egui::TextureHandle> = std::sync::OnceLock::new();

pub fn logo_texture(ctx: &egui::Context) -> egui::TextureHandle {
    LOGO_TEXTURE
        .get_or_init(|| {
            const LOGO_BYTES: &[u8] = include_bytes!("../../../assets/images/icon.png");
            let decoded = image::load_from_memory(LOGO_BYTES)
                .expect("assets/images/icon.png is bundled at compile time and must decode")
                .to_rgba8();
            let size = [decoded.width() as usize, decoded.height() as usize];
            let color_image = egui::ColorImage::from_rgba_unmultiplied(size, decoded.as_raw());
            ctx.load_texture("app-logo", color_image, egui::TextureOptions::LINEAR)
        })
        .clone()
}

pub fn apply_theme(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        super::chrome_icons::ICON_FAMILY.to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../../../assets/fonts/lucide-icons.ttf"))),
    );
    fonts.families.insert(
        egui::FontFamily::Name(super::chrome_icons::ICON_FAMILY.into()),
        vec![super::chrome_icons::ICON_FAMILY.to_owned()],
    );
    add_text_fonts(
        &mut fonts,
        bundled_font("SSTRg.TTF"),
        bundled_font("SSTLight.TTF"),
        bundled_font("NotoSansSC-Regular.ttf"),
    );
    ctx.set_fonts(fonts);
    let mut style = (*ctx.style()).clone();
    style.spacing.scroll.bar_width = 4.0;
    style.spacing.scroll.bar_inner_margin = 0.0;
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.interaction.interact_radius = 8.0;
    // A finger drag must scroll, not highlight text.
    style.interaction.selectable_labels = false;
    style.animation_time = ANIMATION_TIME;
    style.scroll_animation = egui::style::ScrollAnimation::duration(0.08);
    ctx.set_style(style);
    apply_visuals(ctx);
    APPLIED.store(ACTIVE.load(Ordering::Relaxed), Ordering::Relaxed);
    ctx.options_mut(|opts| {
        opts.input_options.max_click_duration = 5.0;
        opts.input_options.max_click_dist = 32.0;
    });
    ctx.tessellation_options_mut(|opts| {
        opts.feathering = false;
    });
}

fn apply_visuals(ctx: &egui::Context) {
    let p = pal();
    let mut visuals = if active_theme().is_light() {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    visuals.panel_fill = p.bg_deep;
    visuals.window_fill = p.bg_deep;
    visuals.selection.bg_fill = p.accent.gamma_multiply(0.35);
    visuals.selection.stroke = egui::Stroke::new(1.5_f32, p.accent);
    visuals.hyperlink_color = p.accent_soft;
    let control_radius = egui::CornerRadius::same(RADIUS_MD as u8);
    visuals.widgets.noninteractive.corner_radius = control_radius;
    visuals.widgets.inactive.corner_radius = control_radius;
    visuals.widgets.hovered.corner_radius = control_radius;
    visuals.widgets.active.corner_radius = control_radius;
    visuals.widgets.open.corner_radius = control_radius;
    visuals.window_corner_radius = egui::CornerRadius::same(CARD_RADIUS as u8);
    visuals.menu_corner_radius = egui::CornerRadius::same(RADIUS_LG as u8);
    ctx.set_visuals(visuals);
}

pub fn paint_background(painter: &egui::Painter, rect: egui::Rect) {
    let p = pal();
    painter.rect_filled(rect, 0.0, p.bg_deep);
    if p.bg_deep == egui::Color32::BLACK {
        return;
    }
    let band = egui::Rect::from_min_max(
        rect.left_top(),
        egui::pos2(rect.right(), rect.top() + rect.height() * 0.46),
    );
    let top_left = p.bg_header.lerp_to_gamma(p.accent, 0.08);
    let top_right = p.bg_header.lerp_to_gamma(p.bg_card, 0.25);
    let mut wash = egui::Mesh::default();
    wash.colored_vertex(band.left_top(), top_left);
    wash.colored_vertex(band.right_top(), top_right);
    wash.colored_vertex(band.right_bottom(), p.bg_deep);
    wash.colored_vertex(band.left_bottom(), p.bg_deep);
    wash.add_triangle(0, 1, 2);
    wash.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(wash));
}


pub fn backdrop_url(entry: &crate::data::AppEntry) -> Option<&str> {
    entry
        .background_url
        .as_deref()
        .or_else(|| entry.screenshot_urls.first().map(String::as_str))
        .or(entry.cover_url.as_deref())
}

const FROST_SIDE: u32 = 24;
const FROST_KEY: &str = "frost_backdrop";

#[derive(Clone, Copy)]
struct Frost {
    texture: egui::TextureId,
    band: egui::Rect,
    uv: egui::Rect,
    frame: u64,
}

/// Frosted-glass panel over the current game art; a plain dark panel when there is none.
pub fn paint_frosted(painter: &egui::Painter, rect: egui::Rect, radius: f32, shade: u8) {
    let ctx = painter.ctx();
    let frost = ctx.data(|d| d.get_temp::<Frost>(egui::Id::new(FROST_KEY)));
    // Only art painted this frame or the last one counts: other screens have no backdrop.
    // Nor does anything outside the art (the footer): there it would smear the art's edge over the bar.
    if let Some(f) = frost.filter(|f| ctx.cumulative_pass_nr() <= f.frame + 1 && f.band.intersects(rect.shrink(1.0))) {
        let map = |p: egui::Pos2| {
            let t = (p - f.band.min) / f.band.size();
            f.uv.min + t * f.uv.size()
        };
        let uv = egui::Rect::from_min_max(map(rect.min), map(rect.max));
        painter.add(egui::epaint::RectShape::filled(rect, radius, egui::Color32::WHITE).with_texture(f.texture, uv));
    }
    let scrim = if active_theme().is_light() {
        pal().bg_card.gamma_multiply(f32::from(shade) / 255.0)
    } else {
        egui::Color32::from_black_alpha(shade)
    };
    painter.rect_filled(rect, radius, scrim);
}

/// `scroll`: how far the page is scrolled; the art drifts up at a third of that speed and darkens (PS5 depth).
pub fn paint_hero(ui: &egui::Ui, icons: &IconCache, entry: &crate::data::AppEntry, scroll: f32) -> bool {
    // Detail content must never paint over the navigation or footer panels.
    let screen = ui.clip_rect();
    paint_background(ui.painter(), screen);
    let Some(url) = backdrop_url(entry) else {
        return false;
    };
    let Some(texture) = icons.get_hero(ui.ctx(), url) else {
        return icons.is_loading(url, crate::app::icons::HERO_SIDE);
    };
    // PS5: the art fills the screen and a scrim keeps the text side readable.
    let drift = if reduce_motion() { 0.0 } else { (scroll * 0.33).clamp(0.0, 80.0) };
    let band = screen.translate(egui::vec2(0.0, -drift));
    let size = texture.size_vec2();
    let scale = (band.width() / size.x).max(band.height() / size.y);
    let uv_size = egui::vec2(band.width() / scale / size.x, band.height() / scale / size.y);
    let uv = egui::Rect::from_min_size(((egui::Vec2::splat(1.0) - uv_size) / 2.0).to_pos2(), uv_size);
    let mut mesh = egui::Mesh::with_texture(texture.id());
    mesh.add_rect_with_uv(band, uv, egui::Color32::WHITE);
    ui.painter().add(egui::Shape::mesh(mesh));
    // Same art at a tiny size: stretched with linear filtering it reads as frosted glass, no blur pass.
    if let Some(small) = icons.get_sized(ui.ctx(), url, FROST_SIDE) {
        let frame = ui.ctx().cumulative_pass_nr();
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(FROST_KEY), Frost { texture: small.id(), band, uv, frame }));
    }
    let shade = |alpha: f32| pal().bg_deep.gamma_multiply(alpha);
    let gradient = |rect: egui::Rect, [tl, tr, br, bl]: [egui::Color32; 4]| {
        let mut m = egui::Mesh::default();
        for (pos, color) in [(rect.left_top(), tl), (rect.right_top(), tr), (rect.right_bottom(), br), (rect.left_bottom(), bl)] {
            m.colored_vertex(pos, color);
        }
        m.add_triangle(0, 1, 2);
        m.add_triangle(0, 2, 3);
        ui.painter().add(egui::Shape::mesh(m));
    };
    gradient(band, [shade(0.88), shade(0.25), shade(0.25), shade(0.88)]);
    let bottom = egui::Rect::from_min_max(egui::pos2(band.left(), band.center().y), band.right_bottom());
    gradient(bottom, [egui::Color32::TRANSPARENT, egui::Color32::TRANSPARENT, shade(0.95), shade(0.95)]);
    // the lower edge the drift uncovers, and a deeper dim the further the page is read
    ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(screen.left(), band.bottom()), screen.right_bottom()), 0.0, shade(0.95));
    ui.painter().rect_filled(screen, 0.0, shade((scroll / 400.0).clamp(0.0, 0.5)));
    false
}

/// So few pixels that only colors survive: no logo shape can be made out.
const GLOW_SIDE: u32 = 3;

/// A faint wash of the selected cover's own colors behind the page, fading out downwards.
pub fn selection_glow(ui: &egui::Ui, icons: &IconCache, entry: &crate::data::AppEntry) {
    let Some(url) = crate::app::tile_art_url(entry) else {
        return;
    };
    // Crossfade only after scrolling settles (150ms): painting two fullscreen
    // alpha quads per frame while moving saturates the Vita's fill rate.
    let id = egui::Id::new("selection_glow");
    let now = ui.input(|i| i.time);
    let stored = ui.ctx().data(|d| d.get_temp::<(String, Option<String>, f64)>(id));
    if icons.is_scrolling() {
        if let Some((shown, ..)) = stored
            && let Some(texture) = icons.get_sized(ui.ctx(), &shown, GLOW_SIDE)
        {
            paint_glow(ui, texture.id(), 0.50);
        }
        return;
    }
    let (prev, since) = match stored {
        Some((shown, prev, since)) if shown == url => (prev, since),
        Some((shown, ..)) => (Some(shown), now),
        None => (None, now),
    };
    ui.ctx().data_mut(|d| d.insert_temp(id, (url.to_owned(), prev.clone(), since)));
    let fade = ((now - since) / 0.5).min(1.0) as f32;
    if fade < 1.0
        && let Some(old) = prev.as_deref().and_then(|p| icons.get_sized(ui.ctx(), p, GLOW_SIDE))
    {
        paint_glow(ui, old.id(), 0.50 * (1.0 - fade));
    }
    if let Some(texture) = icons.get_sized(ui.ctx(), url, GLOW_SIDE) {
        paint_glow(ui, texture.id(), 0.50 * fade);
    }
}

fn paint_glow(ui: &egui::Ui, texture: egui::TextureId, alpha: f32) {
    let tint = egui::Color32::WHITE.gamma_multiply(alpha);
    let screen = ui.clip_rect();
    let low = screen.top() + screen.height() * 0.85;
    let mut mesh = egui::Mesh::with_texture(texture);
    for (pos, uv, color) in [
        (screen.left_top(), egui::pos2(1.0 / 6.0, 1.0 / 6.0), tint),
        (screen.right_top(), egui::pos2(5.0 / 6.0, 1.0 / 6.0), tint),
        (egui::pos2(screen.right(), low), egui::pos2(5.0 / 6.0, 5.0 / 6.0), egui::Color32::TRANSPARENT),
        (egui::pos2(screen.left(), low), egui::pos2(1.0 / 6.0, 5.0 / 6.0), egui::Color32::TRANSPARENT),
    ] {
        mesh.vertices.push(egui::epaint::Vertex { pos, uv, color });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

pub fn category_color(category: Category) -> egui::Color32 {
    match category {
        Category::Emulator => egui::Color32::from_rgb(0xd9, 0x8e, 0x24),
        Category::Original => egui::Color32::from_rgb(0x3b, 0x7c, 0xbf),
        Category::PsGames | Category::PsVitaGame => egui::Color32::from_rgb(0xc4, 0x5c, 0x7a),
        Category::Ps1Game => egui::Color32::from_rgb(0xc9, 0xa2, 0x27),
        Category::PspGame => egui::Color32::from_rgb(0x4a, 0x7c, 0x59),
        Category::Utility => egui::Color32::from_rgb(0x2f, 0x9e, 0x7a),
        Category::Port => egui::Color32::from_rgb(0x5b, 0x8d, 0xef),
        Category::Tool => egui::Color32::from_rgb(0x3a, 0xa8, 0xb5),
        Category::Plugin => egui::Color32::from_rgb(0x2a, 0x9a, 0xa8),
        Category::Theme => egui::Color32::from_rgb(0x9b, 0x6b, 0xd6),
        Category::Other => egui::Color32::from_rgb(0x6b, 0x73, 0x80),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: egui::Color32) -> f32 {
        let lin = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    fn contrast(a: egui::Color32, b: egui::Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn sst_fonts_are_optional_and_checked() {
        assert!(is_truetype(&[0, 1, 0, 0, 9]));
        assert!(!is_truetype(b"PK\x03\x04"));
        assert!(!is_truetype(&[]));
        let mut fonts = egui::FontDefinitions::default();
        add_text_fonts(&mut fonts, None, None, None);
        let display = egui::FontFamily::Name(DISPLAY_FAMILY.into());
        assert_eq!(fonts.families[&display], fonts.families[&egui::FontFamily::Proportional]);
        add_text_fonts(&mut fonts, Some(vec![0]), Some(vec![0]), Some(vec![0]));
        assert_eq!(fonts.families[&display][..2], ["sst-light", "sst-regular"]);
        assert_eq!(fonts.families[&egui::FontFamily::Proportional].last().map(String::as_str), Some("noto-sans-sc"));
        assert_eq!(fonts.families[&display].last().map(String::as_str), Some("noto-sans-sc"));
    }

    #[test]
    fn bundled_cjk_font_is_valid_truetype_and_loads_in_egui() {
        let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/static/fonts/NotoSansSC-Regular.ttf"))
            .expect("bundled NotoSansSC-Regular.ttf missing");
        assert!(is_truetype(&bytes));
        let mut fonts = egui::FontDefinitions::default();
        add_text_fonts(&mut fonts, None, None, Some(bytes));
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts);
        let mut size = egui::Vec2::ZERO;
        let _ = ctx.run(Default::default(), |ctx| {
            // Layout a Simplified Chinese sample through egui to verify the font parses and rasterizes.
            let galley = ctx.fonts(|f| f.layout_no_wrap("简体中文 · 下载管理".to_owned(), font(FONT_BODY), egui::Color32::WHITE));
            size = galley.size();
        });
        assert!(size.x > 0.0 && size.y > 0.0);
    }

    /// WCAG AA: body text 4.5:1, faint text and the focus ring 3:1.
    #[test]
    fn palettes_meet_contrast() {
        for theme in ThemeId::ALL {
            let p = theme.palette();
            for bg in [p.bg_deep, p.bg_card, p.bg_card_hover] {
                assert!(contrast(p.text, bg) >= 4.5, "{theme:?} text");
                assert!(contrast(p.text_dim, bg) >= 4.5, "{theme:?} text_dim");
                assert!(contrast(p.text_faint, bg) >= 3.0, "{theme:?} text_faint");
                assert!(contrast(p.focus, bg) >= 3.0, "{theme:?} focus");
            }
            // Midnight keeps the original brand blue (4.4:1) on purpose.
            assert!(contrast(egui::Color32::WHITE, p.primary) >= 4.3, "{theme:?} primary");
        }
    }
}
