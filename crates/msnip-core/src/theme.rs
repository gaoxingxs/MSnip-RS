//! Exact MSnip visual design tokens: Carbon Dark / Daylight Porcelain palettes
//! across Classic, Frosted Acrylic, and Liquid Glass surface styles, plus the
//! 12 annotation tools and preset colors.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Rgba(pub u32);

impl Rgba {
    #[inline]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32))
    }

    #[inline]
    pub const fn r(self) -> u8 {
        ((self.0 >> 24) & 0xFF) as u8
    }

    #[inline]
    pub const fn g(self) -> u8 {
        ((self.0 >> 16) & 0xFF) as u8
    }

    #[inline]
    pub const fn b(self) -> u8 {
        ((self.0 >> 8) & 0xFF) as u8
    }

    #[inline]
    pub const fn a(self) -> u8 {
        (self.0 & 0xFF) as u8
    }

    #[inline]
    pub const fn to_rgba_f32(self) -> [f32; 4] {
        [
            self.r() as f32 / 255.0,
            self.g() as f32 / 255.0,
            self.b() as f32 / 255.0,
            self.a() as f32 / 255.0,
        ]
    }
}

/// 6 high-contrast annotation preset colors (exact match with `RGBAColor.presets`).
pub const ANNOTATION_PRESET_COLORS: [Rgba; 6] = [
    Rgba::new(255, 59, 48, 255),  // System Red
    Rgba::new(255, 149, 0, 255),  // Vibrant Orange
    Rgba::new(255, 204, 0, 255),  // Bright Yellow
    Rgba::new(52, 199, 89, 255),  // Emerald Green
    Rgba::new(0, 122, 255, 255),  // Tech Blue
    Rgba::new(255, 255, 255, 255), // Pure White
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum AppearanceMode {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum SurfaceStyle {
    #[default]
    Classic,
    Frosted,
    LiquidGlass,
}

/// 12 annotation tools (exact parity with `MSnipCore.ToolKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolKind {
    Rect,
    Ellipse,
    Arrow,
    Line,
    Pen,
    Highlighter,
    Step,
    Mosaic,
    GaussianBlur,
    Text,
    Eraser,
    Spotlight,
}

/// 25-token Geek settings/window palette resolved for `(dark, surface_style)`.
/// Exact RGBA hex values ported verbatim from `GeekSettingsTheme.swift`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeekPalette {
    pub window_bg: Rgba,
    pub bar_bg: Rgba,
    pub card_bg: Rgba,
    pub control_bg: Rgba,
    pub control_hover: Rgba,
    pub seg_track_bg: Rgba,
    pub seg_active_bg: Rgba,
    pub switch_off_bg: Rgba,
    pub input_bg: Rgba,
    pub hover_soft: Rgba,
    pub pill_subtle: Rgba,
    pub inactive_dot: Rgba,
    pub border: Rgba,
    pub border_strong: Rgba,
    pub divider: Rgba,
    pub soft_shadow: Rgba,
    pub ink_primary: Rgba,
    pub ink_secondary: Rgba,
    pub ink_muted: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub emerald: Rgba,
    pub emerald_soft: Rgba,
    pub amber: Rgba,
    pub danger: Rgba,
    // surface / effects roles (kept in the palette so presentation code never
    // embeds raw color literals)
    pub card_border: Rgba,
    pub surface_fill: Rgba,
    pub card_grad_from: Rgba,
    pub card_grad_via: Rgba,
    pub card_grad_to: Rgba,
    pub card_shadow_rim: Rgba,
    pub card_shadow_accent_rim: Rgba,
    pub card_shadow_drop: Rgba,
    pub card_sheen_top: Rgba,
    pub card_sheen_bottom: Rgba,
    pub window_grad_from: Rgba,
    pub window_grad_via: Rgba,
    pub window_grad_to: Rgba,
    pub window_dot: Rgba,
    pub window_close_hover: Rgba,
    pub clear: Rgba,
    pub on_accent: Rgba,
    pub swatch_border: Rgba,
    // capture overlay / native surface roles
    pub overlay_dim: Rgba,
    pub selection_border: Rgba,
    pub selection_dash: Rgba,
    pub handle_fill: Rgba,
    pub hud_bg: Rgba,
    pub hud_fg: Rgba,
    pub overlay_dim_strong: Rgba,
    pub caliper: Rgba,
    pub loupe_bg: Rgba,
    pub loupe_fg: Rgba,
    pub pin_glow_inner: Rgba,
    pub pin_glow_outer: Rgba,
    pub pin_rim: Rgba,
}

impl GeekPalette {
    const TABLE: [[u32; 6]; 56] = [
        [0x111317FF, 0xF3F5F9FF, 0, 0, 0, 0],                                     //  0 window_bg
        [0x15181EFF, 0xFAFBFDFF, 0xFFFFFF11, 0xFFFFFF70, 0xFFFFFF0A, 0xFFFFFF38], //  1 bar_bg
        [0x1B1F26FF, 0xFFFFFFFF, 0xFFFFFF1A, 0xFFFFFF94, 0xFFFFFF14, 0xFFFFFF70], //  2 card_bg
        [0x252A34FF, 0xFBFCFEFF, 0xFFFFFF21, 0xFFFFFFB2, 0xFFFFFF1C, 0xFFFFFF94], //  3 control_bg
        [0x303744FF, 0xEFF2F8FF, 0xFFFFFF33, 0xFFFFFFDB, 0xFFFFFF2E, 0xFFFFFFC2], //  4 control_hover
        [0x13161BFF, 0xEEF1F6FF, 0x0000003D, 0x00000013, 0x0000002E, 0x0000000F], //  5 seg_track_bg
        [0x313846FF, 0xFFFFFFFF, 0xFFFFFF38, 0xFFFFFFE0, 0xFFFFFF40, 0xFFFFFFEB], //  6 seg_active_bg
        [0x2C323DFF, 0xD8DEE7FF, 0, 0, 0, 0],                                     //  7 switch_off_bg
        [0x13161BFF, 0xF5F7FAFF, 0x0000003D, 0xFFFFFFA8, 0x0000002E, 0xFFFFFF8A], //  8 input_bg
        [0xFFFFFF0B, 0x00000009, 0, 0, 0, 0],                                     //  9 hover_soft
        [0xFFFFFF0E, 0x0000000C, 0, 0, 0, 0],                                     // 10 pill_subtle
        [0xFFFFFF29, 0x0000002E, 0, 0, 0, 0],                                     // 11 inactive_dot
        [0xFFFFFF14, 0x0F1A2E18, 0xFFFFFF28, 0x0F1A2E1D, 0xFFFFFF38, 0x0F1A2E22], // 12 border
        [0xFFFFFF29, 0x0F1A2E2A, 0xFFFFFF3D, 0x0F1A2E2E, 0xFFFFFF4C, 0x0F1A2E32], // 13 border_strong
        [0xFFFFFF0F, 0x0F1A2E11, 0xFFFFFF20, 0x0F1A2E17, 0xFFFFFF24, 0x0F1A2E1A], // 14 divider
        [0x0000004C, 0x0F1A2E17, 0, 0, 0, 0],                                     // 15 soft_shadow
        [0xF2F5FAFF, 0x141923FF, 0xFAFAFAFF, 0x0F141FFF, 0, 0],                   // 16 ink_primary
        [0x9FABBFFF, 0x515B6DFF, 0xCCCCCCF5, 0x293347E6, 0, 0],                   // 17 ink_secondary
        [0x717D91FF, 0x798395FF, 0xA8A8A8EB, 0x47546BD1, 0, 0],                   // 18 ink_muted
        [0x4F90FFFF, 0x0C6EF3FF, 0, 0, 0, 0],                                     // 19 accent
        [0x4F90FF29, 0x0C6EF321, 0, 0, 0, 0],                                     // 20 accent_soft
        [0x34D399FF, 0x0D9468FF, 0, 0, 0, 0],                                     // 21 emerald
        [0x34D39926, 0x0D94681F, 0, 0, 0, 0],                                     // 22 emerald_soft
        [0xF59E0BFF, 0xD87706FF, 0, 0, 0, 0],                                     // 23 amber
        [0xF87171FF, 0xDC2626FF, 0, 0, 0, 0],                                     // 24 danger
        [0xFFFFFF14, 0x0F1A2E18, 0xFFFFFF2A, 0xFFFFFFCC, 0xFFFFFF44, 0xFFFFFFEA], // 25 card_border
        [0x1B1F26FF, 0xFFFFFFFF, 0x1E2430CC, 0xFFFFFFC8, 0x1B2334B2, 0xFFFFFFAC], // 26 surface_fill
        [0x1B1F26FF, 0xFFFFFFFF, 0x283142CC, 0xFFFFFFE2, 0x32415BC2, 0xFFFFFFF0], // 27 card_grad_from
        [0x1B1F26FF, 0xFFFFFFFF, 0x283142CC, 0xFFFFFFE2, 0x19202EC8, 0xF3F7FFD4], // 28 card_grad_via
        [0x1B1F26FF, 0xFFFFFFFF, 0x181D27D9, 0xF1F5FCCC, 0x1A2842D0, 0xE8F0FFCC], // 29 card_grad_to
        [0x00000000, 0x00000000, 0xFFFFFF22, 0xFFFFFFFF, 0xFFFFFF4A, 0xFFFFFFFF], // 30 card_shadow_rim
        [0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x4F90FF26, 0x0C6EF318], // 31 card_shadow_accent_rim
        [0x00000000, 0x0F1A2E0F, 0x00000048, 0x1E2D4A18, 0x0000005C, 0x162A5020], // 32 card_shadow_drop
        [0x00000000, 0x00000000, 0x00000000, 0x00000000, 0xFFFFFF1C, 0xFFFFFFB8], // 33 card_sheen_top
        [0xFFFFFF00, 0xFFFFFF00, 0xFFFFFF00, 0xFFFFFF00, 0xFFFFFF00, 0xFFFFFF00], // 34 card_sheen_bottom
        [0x111317FF, 0xF3F5F9FF, 0x131722FF, 0xE8EEF8FF, 0x101829FF, 0xDCE8FAFF], // 35 window_grad_from
        [0x111317FF, 0xF3F5F9FF, 0x10131AFF, 0xEEF2F9FF, 0x0D121DFF, 0xEAF0FAFF], // 36 window_grad_via
        [0x111317FF, 0xF3F5F9FF, 0x161C29FF, 0xE4ECF7FF, 0x142138FF, 0xDCE6F8FF], // 37 window_grad_to
        [0xFA3D59FF, 0xFA3D59FF, 0xFA3D59FF, 0xFA3D59FF, 0xFA3D59FF, 0xFA3D59FF], // 38 window_dot
        [0xE81123D8, 0xE81123D8, 0xE81123D8, 0xE81123D8, 0xE81123D8, 0xE81123D8], // 39 window_close_hover
        [0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000], // 40 clear
        [0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF], // 41 on_accent
        [0x00000033, 0x00000033, 0x00000033, 0x00000033, 0x00000033, 0x00000033], // 42 swatch_border
        [0x0A0F1A70, 0x0A0F1A70, 0x0A0F1A70, 0x0A0F1A70, 0x0A0F1A70, 0x0A0F1A70], // 43 overlay_dim
        [0x4F90FFF5, 0x4F90FFF5, 0x4F90FFF5, 0x4F90FFF5, 0x4F90FFF5, 0x4F90FFF5], // 44 selection_border
        [0x4F90FFF2, 0x4F90FFF2, 0x4F90FFF2, 0x4F90FFF2, 0x4F90FFF2, 0x4F90FFF2], // 45 selection_dash
        [0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF], // 46 handle_fill
        [0x141A24E0, 0x141A24E0, 0x141A24E0, 0x141A24E0, 0x141A24E0, 0x141A24E0], // 47 hud_bg
        [0xF2F5FCFF, 0xF2F5FCFF, 0xF2F5FCFF, 0xF2F5FCFF, 0xF2F5FCFF, 0xF2F5FCFF], // 48 hud_fg
        [0x0A0F1A40, 0x0A0F1A40, 0x0A0F1A40, 0x0A0F1A40, 0x0A0F1A40, 0x0A0F1A40], // 49 overlay_dim_strong
        [0xF64160F2, 0xF64160F2, 0xF64160F2, 0xF64160F2, 0xF64160F2, 0xF64160F2], // 50 caliper
        [0x141A24F0, 0x141A24F0, 0x141A24F0, 0x141A24F0, 0x141A24F0, 0x141A24F0], // 51 loupe_bg
        [0xF2F5FCFF, 0xF2F5FCFF, 0xF2F5FCFF, 0xF2F5FCFF, 0xF2F5FCFF, 0xF2F5FCFF], // 52 loupe_fg
        [0x4D9EFF85, 0x4D9EFF85, 0x4D9EFF85, 0x4D9EFF85, 0x4D9EFF85, 0x4D9EFF85], // 53 pin_glow_inner
        [0x57ADFFE0, 0x57ADFFE0, 0x57ADFFE0, 0x57ADFFE0, 0x57ADFFE0, 0x57ADFFE0], // 54 pin_glow_outer
        [0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF], // 55 pin_rim
    ];

    const fn pick(row: usize, dark: bool, style: SurfaceStyle) -> Rgba {
        let r = Self::TABLE[row];
        let d = r[0];
        let l = r[1];
        let gd = if r[2] != 0 { r[2] } else { d };
        let gl = if r[3] != 0 { r[3] } else { l };
        let ld = if r[4] != 0 { r[4] } else { gd };
        let ll = if r[5] != 0 { r[5] } else { gl };
        let v = match (style, dark) {
            (SurfaceStyle::Classic, true) => d,
            (SurfaceStyle::Classic, false) => l,
            (SurfaceStyle::Frosted, true) => gd,
            (SurfaceStyle::Frosted, false) => gl,
            (SurfaceStyle::LiquidGlass, true) => ld,
            (SurfaceStyle::LiquidGlass, false) => ll,
        };
        Rgba(v)
    }

    pub const fn resolve(dark: bool, style: SurfaceStyle) -> Self {
        Self {
            window_bg: Self::pick(0, dark, style),
            bar_bg: Self::pick(1, dark, style),
            card_bg: Self::pick(2, dark, style),
            control_bg: Self::pick(3, dark, style),
            control_hover: Self::pick(4, dark, style),
            seg_track_bg: Self::pick(5, dark, style),
            seg_active_bg: Self::pick(6, dark, style),
            switch_off_bg: Self::pick(7, dark, style),
            input_bg: Self::pick(8, dark, style),
            hover_soft: Self::pick(9, dark, style),
            pill_subtle: Self::pick(10, dark, style),
            inactive_dot: Self::pick(11, dark, style),
            border: Self::pick(12, dark, style),
            border_strong: Self::pick(13, dark, style),
            divider: Self::pick(14, dark, style),
            soft_shadow: Self::pick(15, dark, style),
            ink_primary: Self::pick(16, dark, style),
            ink_secondary: Self::pick(17, dark, style),
            ink_muted: Self::pick(18, dark, style),
            accent: Self::pick(19, dark, style),
            accent_soft: Self::pick(20, dark, style),
            emerald: Self::pick(21, dark, style),
            emerald_soft: Self::pick(22, dark, style),
            amber: Self::pick(23, dark, style),
            danger: Self::pick(24, dark, style),
            card_border: Self::pick(25, dark, style),
            surface_fill: Self::pick(26, dark, style),
            card_grad_from: Self::pick(27, dark, style),
            card_grad_via: Self::pick(28, dark, style),
            card_grad_to: Self::pick(29, dark, style),
            card_shadow_rim: Self::pick(30, dark, style),
            card_shadow_accent_rim: Self::pick(31, dark, style),
            card_shadow_drop: Self::pick(32, dark, style),
            card_sheen_top: Self::pick(33, dark, style),
            card_sheen_bottom: Self::pick(34, dark, style),
            window_grad_from: Self::pick(35, dark, style),
            window_grad_via: Self::pick(36, dark, style),
            window_grad_to: Self::pick(37, dark, style),
            window_dot: Self::pick(38, dark, style),
            window_close_hover: Self::pick(39, dark, style),
            clear: Self::pick(40, dark, style),
            on_accent: Self::pick(41, dark, style),
            swatch_border: Self::pick(42, dark, style),
            overlay_dim: Self::pick(43, dark, style),
            selection_border: Self::pick(44, dark, style),
            selection_dash: Self::pick(45, dark, style),
            handle_fill: Self::pick(46, dark, style),
            hud_bg: Self::pick(47, dark, style),
            hud_fg: Self::pick(48, dark, style),
            overlay_dim_strong: Self::pick(49, dark, style),
            caliper: Self::pick(50, dark, style),
            loupe_bg: Self::pick(51, dark, style),
            loupe_fg: Self::pick(52, dark, style),
            pin_glow_inner: Self::pick(53, dark, style),
            pin_glow_outer: Self::pick(54, dark, style),
            pin_rim: Self::pick(55, dark, style),
        }
    }
}

/// 22-token MSnipUITheme porcelain/floating-bar palette (`MSnipUITheme.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiPalette {
    pub canvas_bg: Rgba,
    pub sidebar_bg: Rgba,
    pub card_bg: Rgba,
    pub card_solid: Rgba,
    pub subtle_fill: Rgba,
    pub hover_fill: Rgba,
    pub active_soft_fill: Rgba,
    pub border_hairline: Rgba,
    pub border_strong: Rgba,
    pub porcelain_top: Rgba,
    pub porcelain_bottom: Rgba,
    pub porcelain_specular: Rgba,
    pub input_well_bg: Rgba,
    pub ink_primary: Rgba,
    pub ink_secondary: Rgba,
    pub ink_muted: Rgba,
    pub result_text: Rgba,
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub danger: Rgba,
    pub cta_top: Rgba,
    pub cta_bottom: Rgba,
}

impl UiPalette {
    pub const fn resolve(dark: bool) -> Self {
        if dark {
            Self {
                canvas_bg: Rgba(0x111317FF),
                sidebar_bg: Rgba(0x272D37FF),
                card_bg: Rgba(0x1B1F26F5),
                card_solid: Rgba(0x1B1F27FF),
                subtle_fill: Rgba(0x272C36FF),
                hover_fill: Rgba(0xFFFFFF17),
                active_soft_fill: Rgba(0x4790FF33),
                border_hairline: Rgba(0xFFFFFF1A),
                border_strong: Rgba(0xFFFFFF29),
                porcelain_top: Rgba(0x252932FF),
                porcelain_bottom: Rgba(0x1A1D25FF),
                porcelain_specular: Rgba(0xFFFFFF24),
                input_well_bg: Rgba(0x11141AFF),
                ink_primary: Rgba(0xF2F5FAFF),
                ink_secondary: Rgba(0xA3AFC2FF),
                ink_muted: Rgba(0x7A8699FF),
                result_text: Rgba(0xEDF2F9FF),
                accent: Rgba(0x4A96FFFF),
                accent_hover: Rgba(0x3882F2FF),
                success: Rgba(0x34D399FF),
                warning: Rgba(0xF59E0BFF),
                danger: Rgba(0xF65D61FF),
                cta_top: Rgba(0x367AF1FF),
                cta_bottom: Rgba(0x2664DAFF),
            }
        } else {
            Self {
                canvas_bg: Rgba(0xF5F6F9FF),
                sidebar_bg: Rgba(0xEDEFF4FF),
                card_bg: Rgba(0xFDFDFFF7),
                card_solid: Rgba(0xFFFFFFFF),
                subtle_fill: Rgba(0xF1F4F8FF),
                hover_fill: Rgba(0x0F1C3811),
                active_soft_fill: Rgba(0x0C6EF321),
                border_hairline: Rgba(0x141F331C),
                border_strong: Rgba(0x141F3829),
                porcelain_top: Rgba(0xFFFFFFFF),
                porcelain_bottom: Rgba(0xF4F7FAFF),
                porcelain_specular: Rgba(0xFFFFFFF2),
                input_well_bg: Rgba(0xFFFFFFFF),
                ink_primary: Rgba(0x141923FF),
                ink_secondary: Rgba(0x515B6DFF),
                ink_muted: Rgba(0x798395FF),
                result_text: Rgba(0x172133FF),
                accent: Rgba(0x0C6EF3FF),
                accent_hover: Rgba(0x095DD5FF),
                success: Rgba(0x0D9468FF),
                warning: Rgba(0xD87706FF),
                danger: Rgba(0xDC2626FF),
                cta_top: Rgba(0x256FEFFF),
                cta_bottom: Rgba(0x185AD7FF),
            }
        }
    }
}
