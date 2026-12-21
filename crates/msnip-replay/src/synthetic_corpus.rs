//! Deterministic 126-case synthetic longshot corpus generator.
//!
//! Mirrors MSnip's 126-case evaluation matrix:
//! **21 distinct realistic page archetypes × 3 scroll trajectories (`gentle`, `fast`, `updown`)
//! × 2 selection modes (`full`, `short`) = 126 cases**,
//! plus optional edge-selection modes (`short-top`, `short-bottom`) and `auto` / `tail` trajectories.

use serde::{Deserialize, Serialize};

use crate::case::ReplayCase;
use crate::geometry::ReplayCrop;
use crate::input::{Meta, MetaFrame, MetaRegion, MetaViewport, Raster, ReplayError};

/// The 21 realistic web/desktop page challenge classes modeled after MSnip's longshot corpus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PageArchetype {
    TechDocsStickyHeader,
    DocsDualSidebars,
    FrostedGlassNav,
    DarkCodeBlog,
    RepeatingCardFeed,
    ChatFloatingFab,
    ModalLoginDismiss,
    AnimatedHeroBanner,
    CarouselDemoVideo,
    EqualSpacingTable,
    PeriodicGrid,
    FadeInScrollTitles,
    NarrowTextFaintTexture,
    SparseBlankGap,
    InsetCardPanel,
    HorizontalWideTimeline,
    ChatCursorBlink,
    RubberBandBounce,
    StickyOnScrollSidebar,
    MultiColumnSplitPane,
    TallHighDensityArticle,
}

impl PageArchetype {
    /// Canonical list of all 21 archetypes (21 × 3 × 2 = 126 cases).
    pub const ALL: [Self; 21] = [
        Self::TechDocsStickyHeader,
        Self::DocsDualSidebars,
        Self::FrostedGlassNav,
        Self::DarkCodeBlog,
        Self::RepeatingCardFeed,
        Self::ChatFloatingFab,
        Self::ModalLoginDismiss,
        Self::AnimatedHeroBanner,
        Self::CarouselDemoVideo,
        Self::EqualSpacingTable,
        Self::PeriodicGrid,
        Self::FadeInScrollTitles,
        Self::NarrowTextFaintTexture,
        Self::SparseBlankGap,
        Self::InsetCardPanel,
        Self::HorizontalWideTimeline,
        Self::ChatCursorBlink,
        Self::RubberBandBounce,
        Self::StickyOnScrollSidebar,
        Self::MultiColumnSplitPane,
        Self::TallHighDensityArticle,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::TechDocsStickyHeader => "tech-docs-sticky-header",
            Self::DocsDualSidebars => "docs-dual-sidebars",
            Self::FrostedGlassNav => "frosted-glass-nav",
            Self::DarkCodeBlog => "dark-code-blog",
            Self::RepeatingCardFeed => "repeating-card-feed",
            Self::ChatFloatingFab => "chat-floating-fab",
            Self::ModalLoginDismiss => "modal-login-dismiss",
            Self::AnimatedHeroBanner => "animated-hero-banner",
            Self::CarouselDemoVideo => "carousel-demo-video",
            Self::EqualSpacingTable => "equal-spacing-table",
            Self::PeriodicGrid => "periodic-grid",
            Self::FadeInScrollTitles => "fade-in-scroll-titles",
            Self::NarrowTextFaintTexture => "narrow-text-faint-texture",
            Self::SparseBlankGap => "sparse-blank-gap",
            Self::InsetCardPanel => "inset-card-panel",
            Self::HorizontalWideTimeline => "horizontal-wide-timeline",
            Self::ChatCursorBlink => "chat-cursor-blink",
            Self::RubberBandBounce => "rubber-band-bounce",
            Self::StickyOnScrollSidebar => "sticky-on-scroll-sidebar",
            Self::MultiColumnSplitPane => "multi-column-split-pane",
            Self::TallHighDensityArticle => "tall-high-density-article",
        }
    }

    pub const fn is_horizontal(self) -> bool {
        matches!(self, Self::HorizontalWideTimeline)
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.slug() == s)
    }
}

/// Default manual trajectories (3 × 21 × 2 = 126 cases).
pub const DEFAULT_TRAJECTORIES: [&str; 3] = ["gentle", "fast", "updown"];
/// Default selection modes (2 × 21 × 3 = 126 cases).
pub const DEFAULT_MODES: [&str; 2] = ["full", "short"];

/// Standard viewport dimensions for synthetic corpus cases.
/// Width 360 is divisible by both 24 (ReplayPixels/ReplayFixedCopies bands) and 8 (ReplaySourceMotion).
/// Height 480 >= 400 triggers context expansion for `short` (120px) and no expansion for `full` (480px).
pub const SYNTHETIC_WIDTH: usize = 360;
pub const SYNTHETIC_HEIGHT: usize = 480;

/// One fully materialized synthetic replay case with frames, metadata, schedule, and ground truth.
#[derive(Debug, Clone)]
pub struct SyntheticCase {
    pub spec: ReplayCase,
    pub archetype: PageArchetype,
    pub meta: Meta,
    pub frames: Vec<Raster>,
    /// Ground-truth expected stitched output for the selected mode (in display orientation).
    pub expected_output: Raster,
}

/// Lists all synthetic case descriptors for the requested trajectories, modes, and optional filter.
pub fn enumerate_synthetic_cases(
    trajectories: &[String],
    modes: &[String],
    filter: Option<&str>,
) -> Vec<(PageArchetype, ReplayCase)> {
    let mut out = Vec::new();
    for archetype in PageArchetype::ALL {
        for traj in trajectories {
            for mode in modes {
                let spec = ReplayCase::new(archetype.slug(), traj, mode);
                if let Some(f) = filter
                    && !spec.key().contains(f)
                {
                    continue;
                }
                out.push((archetype, spec));
            }
        }
    }
    out
}

/// Deterministic 2px-stroke synthetic glyph renderer (ported from `effectTextLine` in
/// `ScrollPageEffectsTests.swift` so a 1px misalignment fails immediately).
fn draw_text_line(
    r: &mut Raster,
    x: isize,
    y: isize,
    chars: usize,
    seed: u32,
    rgb: [u8; 3],
) {
    let mut s = seed.wrapping_mul(2_654_435_761).wrapping_add(12_345);
    for c in 0..chars {
        s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let gx = x + (c as isize) * 9;
        let vx = gx + ((s >> 28) % 6) as isize;
        let hy = y + ((s >> 20) & 7) as isize;
        r.fill_rect(vx, y, 2, 10, rgb[0], rgb[1], rgb[2]);
        r.fill_rect(gx, hy, 7, 2, rgb[0], rgb[1], rgb[2]);
    }
}

/// Generates a rich synthetic article page raster of size `SYNTHETIC_WIDTH × height`.
fn build_article_page(height: usize, seed_base: u32, dark: bool) -> Raster {
    let bg = if dark {
        [28, 30, 36, 255]
    } else {
        [252, 252, 254, 255]
    };
    let head_fg = if dark { [238, 240, 246] } else { [18, 22, 30] };
    let body_fg = if dark { [194, 200, 214] } else { [46, 52, 64] };
    let card_bg = if dark { [40, 46, 58] } else { [236, 242, 252] };
    let card_fg = if dark { [130, 180, 255] } else { [28, 56, 132] };

    let mut page = Raster::solid(SYNTHETIC_WIDTH, height, bg);
    let mut y = 18isize;
    let mut i = 0u32;
    while (y as usize) + 32 < height {
        if i.is_multiple_of(9) {
            draw_text_line(&mut page, 16, y + 4, 12 + (i as usize % 8), seed_base + 9000 + i, head_fg);
            page.fill_rect(16, y + 20, 328, 1, card_bg[0], card_bg[1], card_bg[2]);
            y += 30;
        } else if i % 13 == 5 {
            page.fill_rect(14, y, 332, 54, card_bg[0], card_bg[1], card_bg[2]);
            draw_text_line(&mut page, 24, y + 10, 24, seed_base + 5000 + i, card_fg);
            draw_text_line(&mut page, 24, y + 30, 18 + (i as usize % 6), seed_base + 6000 + i, card_fg);
            y += 66;
        } else {
            let chars = 14 + ((i as usize * 7) % 20);
            draw_text_line(&mut page, 16, y, chars, seed_base + i, body_fg);
            y += 19;
        }
        i += 1;
    }
    page
}

/// Generates the full underlying base page raster (in vertical-normalized space: `360 × page_h`).
fn build_archetype_page(archetype: PageArchetype) -> Raster {
    match archetype {
        PageArchetype::TechDocsStickyHeader => build_article_page(1440, 100, false),
        PageArchetype::DocsDualSidebars => {
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1440, [252, 252, 254, 255]);
            // Content column strictly in x = 80..280 (leaving left 75px and right 75px for sidebars).
            let mut y = 18isize;
            let mut i = 0u32;
            while (y as usize) + 26 < 1440 {
                let fg = if i.is_multiple_of(7) { [20, 28, 44] } else { [50, 56, 68] };
                draw_text_line(&mut page, 84, y, 10 + (i as usize * 5 % 11), 200 + i, fg);
                y += if i.is_multiple_of(7) { 26 } else { 19 };
                i += 1;
            }
            page
        }
        PageArchetype::FrostedGlassNav => build_article_page(1440, 300, false),
        PageArchetype::DarkCodeBlog => {
            let mut page = build_article_page(1440, 400, true);
            // Insert colorful syntax-highlighted code blocks every ~240px.
            for block in 0..5usize {
                let top = (80 + block * 260) as isize;
                page.fill_rect(18, top, 324, 96, 20, 22, 28);
                page.fill_rect(18, top, 4, 96, 86, 156, 214);
                for line in 0..4usize {
                    let ly = top + 10 + (line as isize) * 20;
                    draw_text_line(&mut page, 30, ly, 5, 4100 + (block * 16 + line) as u32, [198, 120, 221]);
                    draw_text_line(&mut page, 82, ly, 9 + (line % 4), 4200 + (block * 16 + line) as u32, [152, 195, 121]);
                    draw_text_line(&mut page, 196, ly, 8, 4300 + (block * 16 + line) as u32, [224, 108, 117]);
                }
            }
            page
        }
        PageArchetype::RepeatingCardFeed => {
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1440, [238, 240, 244, 255]);
            let card_h = 112isize;
            for idx in 0..12usize {
                let top = 12 + (idx as isize) * (card_h + 6);
                page.fill_rect(10, top, 340, card_h, 255, 255, 255);
                // Shared template header + subtle per-card unique badge & text.
                draw_text_line(&mut page, 22, top + 12, 14, 500 + (idx % 3) as u32, [34, 38, 46]);
                let badge = [
                    40 + ((idx * 37) % 180) as u8,
                    90 + ((idx * 53) % 140) as u8,
                    190 - ((idx * 29) % 120) as u8,
                ];
                page.fill_rect(260, top + 10, 74, 18, badge[0], badge[1], badge[2]);
                draw_text_line(&mut page, 266, top + 14, 6, 5100 + idx as u32, [255, 255, 255]);
                draw_text_line(&mut page, 22, top + 40, 26, 5200 + idx as u32, [68, 74, 86]);
                draw_text_line(&mut page, 22, top + 66, 20 + (idx % 7), 5300 + idx as u32, [92, 98, 110]);
            }
            page
        }
        PageArchetype::ChatFloatingFab | PageArchetype::ChatCursorBlink => {
            let dark = matches!(archetype, PageArchetype::ChatCursorBlink);
            let bg = if dark { [32, 34, 38, 255] } else { [246, 247, 250, 255] };
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1440, bg);
            let mut y = 16isize;
            let mut i = 0u32;
            while (y as usize) + 48 < 1440 {
                let mine = i % 2 == 1;
                let chars = 6 + ((i as usize * 7) % 18);
                let bw = (chars * 9 + 20) as isize;
                let bx = if mine { 344 - bw } else { 16 };
                let bubble = if mine {
                    [28, 122, 240]
                } else if dark {
                    [54, 58, 66]
                } else {
                    [255, 255, 255]
                };
                let fg = if mine || dark { [244, 246, 252] } else { [32, 36, 44] };
                page.fill_rect(bx, y, bw, 32, bubble[0], bubble[1], bubble[2]);
                draw_text_line(&mut page, bx + 10, y + 11, chars, 6000 + i, fg);
                y += 42 + ((i as isize * 11) % 18);
                i += 1;
            }
            page
        }
        PageArchetype::ModalLoginDismiss => build_article_page(1440, 700, false),
        PageArchetype::AnimatedHeroBanner => {
            let mut page = build_article_page(1440, 800, false);
            // Hero base area y = 0..150.
            page.fill_rect(0, 0, SYNTHETIC_WIDTH as isize, 150, 24, 38, 72);
            draw_text_line(&mut page, 24, 48, 22, 8100, [245, 248, 255]);
            draw_text_line(&mut page, 24, 82, 18, 8101, [170, 205, 255]);
            page
        }
        PageArchetype::CarouselDemoVideo => build_article_page(1440, 900, false),
        PageArchetype::EqualSpacingTable => {
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1440, [255, 255, 255, 255]);
            let row_h = 30isize;
            for r in 0..(1440 / row_h as usize) {
                let y = (r as isize) * row_h;
                if r % 2 == 1 {
                    page.fill_rect(8, y, 344, row_h, 246, 248, 252);
                }
                page.fill_rect(8, y + row_h - 1, 344, 1, 212, 218, 228);
                // Vertical column rules.
                for cx in [8isize, 108, 228, 351] {
                    page.fill_rect(cx, y, 1, row_h, 212, 218, 228);
                }
                draw_text_line(&mut page, 16, y + 9, 8, 10_000 + r as u32, [30, 34, 44]);
                draw_text_line(&mut page, 116, y + 9, 10, 10_300 + r as u32, [44, 52, 68]);
                draw_text_line(&mut page, 236, y + 9, 10, 10_600 + r as u32, [28, 96, 164]);
            }
            page
        }
        PageArchetype::PeriodicGrid => {
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1440, [242, 244, 248, 255]);
            let cell_w = 112isize;
            let cell_h = 90isize;
            for row in 0..15usize {
                for col in 0..3usize {
                    let x0 = 8 + (col as isize) * (cell_w + 4);
                    let y0 = 8 + (row as isize) * (cell_h + 6);
                    page.fill_rect(x0, y0, cell_w, cell_h, 255, 255, 255);
                    let id = (row * 3 + col) as u32;
                    let accent = [
                        50 + ((id * 43) % 170) as u8,
                        80 + ((id * 67) % 150) as u8,
                        210 - ((id * 29) % 140) as u8,
                    ];
                    page.fill_rect(x0 + 8, y0 + 8, cell_w - 16, 24, accent[0], accent[1], accent[2]);
                    draw_text_line(&mut page, x0 + 12, y0 + 42, 9, 11_000 + id, [36, 40, 48]);
                    draw_text_line(&mut page, x0 + 12, y0 + 62, 7, 11_500 + id, [96, 102, 114]);
                }
            }
            page
        }
        PageArchetype::FadeInScrollTitles => {
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1440, [255, 255, 255, 255]);
            for sec in 0..7usize {
                let top = (24 + sec * 196) as isize;
                // Section title + generous whitespace + crisp paragraph + colored accent rule.
                draw_text_line(&mut page, 24, top, 18, 12_000 + sec as u32, [16, 20, 28]);
                page.fill_rect(24, top + 18, 120, 3, 46, 116, 224);
                for ln in 0..4usize {
                    draw_text_line(
                        &mut page,
                        24,
                        top + 38 + (ln as isize) * 22,
                        28 - (ln * 2),
                        12_100 + (sec * 10 + ln) as u32,
                        [56, 62, 74],
                    );
                }
            }
            page
        }
        PageArchetype::NarrowTextFaintTexture => {
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1440, [250, 249, 245, 255]);
            // Subtle scrolling paper/dot texture across margins.
            for y in (0..1440usize).step_by(6) {
                for x in (0..SYNTHETIC_WIDTH).step_by(10) {
                    let hash = ((y * 73 + x * 41) % 19) as u8;
                    if hash < 5 {
                        let c = 232u8.saturating_add(hash * 2);
                        page.fill_rect(x as isize, y as isize, 2, 2, c, c.saturating_sub(2), c.saturating_sub(6));
                    }
                }
            }
            // Narrow centered text column (x = 104..256).
            let mut y = 20isize;
            let mut i = 0u32;
            while (y as usize) + 24 < 1440 {
                draw_text_line(&mut page, 108, y, 10 + (i as usize * 3 % 7), 13_000 + i, [38, 36, 34]);
                y += 20;
                i += 1;
            }
            page
        }
        PageArchetype::SparseBlankGap => {
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1560, [255, 255, 255, 255]);
            // Three rich content islands separated by ~170px blank white gaps (wider than the
            // 120px `short` selection, yet bridgeable by the 400px context band on `fast` steps).
            for &(start, end, seed) in &[(20usize, 420usize, 14_000u32), (590, 990, 14_200), (1150, 1540, 14_400)] {
                let mut y = start as isize;
                let mut i = 0u32;
                while (y as usize) + 22 < end {
                    draw_text_line(&mut page, 20 + ((i as isize * 13) % 40), y, 16 + (i as usize % 12), seed + i, [30, 34, 42]);
                    y += 24;
                    i += 1;
                }
            }
            page
        }
        PageArchetype::InsetCardPanel => {
            let mut page = build_article_page(1440, 1500, false);
            // Clear clean paper around the inset card (y = 176..424) so `ScrollInsetPanel::visible`
            // can trace the card's vertical/horizontal edges, then place outer-page margin landmarks
            // cleanly outside the card borders (matching `ScrollInsetPanelTests.swift`).
            page.fill_rect(0, 176, SYNTHETIC_WIDTH as isize, 248, 252, 252, 254);
            for (idx, my) in (184..416).step_by(32).enumerate() {
                draw_text_line(&mut page, 8, my as isize, 3, 15_200 + idx as u32, [46, 52, 64]);
                draw_text_line(&mut page, 316, my as isize, 3, 15_300 + idx as u32, [46, 52, 64]);
            }
            // Large solid-filled inset card frame at x = 54..306, y = 180..420 (contrast >= 18 vs paper).
            page.fill_rect(54, 180, 252, 240, 226, 232, 242);
            page
        }
        PageArchetype::HorizontalWideTimeline => {
            // Built directly in normalized vertical space (360 × 1440), then rotated CCW90 to 1440 × 360
            // when slicing horizontal viewport frames.
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1440, [249, 250, 252, 255]);
            for lane in 0..4usize {
                let lx = (24 + lane * 82) as isize;
                page.fill_rect(lx, 0, 1, 1440, 224, 228, 236);
            }
            for m in 0..24usize {
                let y = (24 + m * 58) as isize;
                page.fill_rect(12, y, 336, 1, 210, 216, 226);
                let lane = m % 4;
                let lx = (28 + lane * 82) as isize;
                let color = match lane {
                    0 => [48, 128, 236],
                    1 => [52, 168, 114],
                    2 => [232, 146, 44],
                    _ => [164, 92, 226],
                };
                page.fill_rect(lx, y + 6, 72, 34, color[0], color[1], color[2]);
                draw_text_line(&mut page, lx + 6, y + 16, 6, 16_000 + m as u32, [255, 255, 255]);
                draw_text_line(&mut page, 16, y + 44, 18, 16_500 + m as u32, [54, 60, 72]);
            }
            page
        }
        PageArchetype::RubberBandBounce => build_article_page(1440, 1800, false),
        PageArchetype::StickyOnScrollSidebar => {
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1440, [252, 252, 254, 255]);
            // Header banner above y = 120, then main article in x = 96..348.
            page.fill_rect(0, 0, SYNTHETIC_WIDTH as isize, 110, 234, 240, 250);
            draw_text_line(&mut page, 18, 42, 24, 19_000, [24, 34, 56]);
            let mut y = 124isize;
            let mut i = 0u32;
            while (y as usize) + 24 < 1440 {
                draw_text_line(&mut page, 102, y, 14 + (i as usize * 5 % 12), 19_100 + i, [38, 44, 56]);
                y += 20;
                i += 1;
            }
            page
        }
        PageArchetype::MultiColumnSplitPane => {
            let mut page = Raster::solid(SYNTHETIC_WIDTH, 1440, [255, 255, 255, 255]);
            // Right scrolling pane in x = 112..352; left 105px (7 bands) is fixed explorer pane.
            let mut y = 16isize;
            let mut i = 0u32;
            while (y as usize) + 22 < 1440 {
                draw_text_line(&mut page, 118, y, 12 + (i as usize * 7 % 14), 20_000 + i, [34, 38, 46]);
                y += 20;
                i += 1;
            }
            page
        }
        PageArchetype::TallHighDensityArticle => build_article_page(2160, 2100, false),
    }
}

/// Builds a crisp opaque fixed header/footer or sidebar raster.
fn build_fixed_bar(height: usize, dark: bool, seed: u32) -> Raster {
    let bg = if dark {
        [36, 38, 44, 255]
    } else {
        [242, 244, 248, 255]
    };
    let fg = if dark { [224, 228, 236] } else { [28, 32, 40] };
    let border = if dark { [62, 66, 76] } else { [204, 210, 220] };
    let mut r = Raster::solid(SYNTHETIC_WIDTH, height, bg);
    draw_text_line(&mut r, 16, (height as isize - 10) / 2, 16, seed, fg);
    r.fill_rect(0, height as isize - 2, SYNTHETIC_WIDTH as isize, 2, border[0], border[1], border[2]);
    r
}

fn build_sidebar_strip(width: usize, height: usize, bg: [u8; 4], seed: u32) -> Raster {
    let mut r = Raster::solid(width, height, bg);
    let mut y = 18isize;
    let mut i = 0u32;
    while (y as usize) + 20 < height {
        let chars = ((width.saturating_sub(16)) / 9).clamp(2, 6);
        draw_text_line(&mut r, 8, y, chars, seed + i, [58, 66, 82]);
        y += 24;
        i += 1;
    }
    r
}

/// Computes the deterministic scroll offset + timestamp schedule for `(archetype, traj, max_offset)`.
fn build_schedule(
    archetype: PageArchetype,
    traj: &str,
    max_offset: usize,
) -> Vec<(usize, f64, f64)> {
    let mut offsets: Vec<usize> = Vec::new();
    match traj {
        "gentle" => {
            offsets.push(0);
            offsets.push(0);
            let mut pos = 0usize;
            let steps = [58usize, 64, 52, 68, 60, 72];
            let mut k = 0usize;
            while pos < max_offset {
                pos = (pos + steps[k % steps.len()]).min(max_offset);
                offsets.push(pos);
                k += 1;
            }
            offsets.push(max_offset);
        }
        "fast" => {
            offsets.push(0);
            offsets.push(0);
            let mut pos = 0usize;
            let steps = [178usize, 194, 168, 186];
            let mut k = 0usize;
            while pos < max_offset {
                pos = (pos + steps[k % steps.len()]).min(max_offset);
                offsets.push(pos);
                k += 1;
            }
            offsets.push(max_offset);
        }
        "updown" => {
            let start = (max_offset / 3).min(320);
            offsets.push(start);
            offsets.push(start);
            // Scroll up to 0.
            let mut pos = start;
            while pos > 0 {
                pos = pos.saturating_sub(112);
                offsets.push(pos);
            }
            offsets.push(0);
            // Scroll down past start all the way to max_offset.
            while pos < max_offset {
                pos = (pos + 164).min(max_offset);
                offsets.push(pos);
            }
            offsets.push(max_offset);
        }
        "auto" => {
            offsets.push(0);
            let mut pos = 0usize;
            while pos < max_offset {
                pos = (pos + 180).min(max_offset);
                offsets.push(pos);
            }
            offsets.push(max_offset);
        }
        "tail" => {
            offsets.push(0);
            let mut pos = 0usize;
            while pos < max_offset {
                pos = (pos + 170).min(max_offset);
                offsets.push(pos);
            }
            // Hold 3 extra frames at max_offset to simulate pushing past page end.
            offsets.push(max_offset);
            offsets.push(max_offset);
            offsets.push(max_offset);
        }
        _ => {
            offsets.push(0);
            offsets.push(max_offset.min(120));
        }
    }

    // For ModalLoginDismiss, inject a 6-frame (> 1.0s) idle window right after frame 1
    // while the modal pops up and dismisses.
    // For InsetCardPanel, insert one settled frame at the starting offset right after frame 1's
    // independent card motion (matching `ScrollInsetPanelTests.swift`), before scrolling begins.
    let mut schedule = Vec::with_capacity(offsets.len() + 6);
    let mut t = 0.0_f64;
    let mut last_input = 0.0_f64;
    for (i, &off) in offsets.iter().enumerate() {
        if i > 0 && off != offsets[i - 1] {
            last_input = t;
        }
        schedule.push((off, t, last_input));
        if archetype == PageArchetype::InsetCardPanel && i == 1 && traj != "auto" && traj != "tail" {
            t += 0.20;
            schedule.push((off, t, last_input));
        }
        if archetype == PageArchetype::ModalLoginDismiss && i == 1 && traj != "auto" && traj != "tail" {
            for _ in 0..6 {
                t += 0.25;
                schedule.push((off, t, last_input));
            }
        }
        t += 0.20;
    }

    // For RubberBandBounce, insert an overscroll bounce frame right before the final settled frame.
    if archetype == PageArchetype::RubberBandBounce && schedule.len() >= 3 {
        let last_off = schedule.last().unwrap().0;
        let last_t = schedule.last().unwrap().1;
        let last_in = schedule.last().unwrap().2;
        schedule.push((last_off, last_t + 0.20, last_in));
    }
    schedule
}

/// Renders frame `frame_idx` at vertical-normalized scroll `offset` for `archetype`.
fn render_vertical_frame(
    archetype: PageArchetype,
    page: &Raster,
    frame_idx: usize,
    total_frames: usize,
    offset: usize,
) -> Raster {
    let mut frame = page
        .crop_rows(offset..(offset + SYNTHETIC_HEIGHT))
        .expect("offset within page bounds");

    match archetype {
        PageArchetype::TechDocsStickyHeader => {
            let bar = build_fixed_bar(36, false, 9001);
            let bytes = bar.h * bar.pitch();
            frame.px[..bytes].copy_from_slice(&bar.px);
        }
        PageArchetype::DocsDualSidebars => {
            let left = build_sidebar_strip(75, SYNTHETIC_HEIGHT, [242, 244, 248, 255], 9101);
            let right = build_sidebar_strip(75, SYNTHETIC_HEIGHT, [242, 244, 248, 255], 9102);
            for y in 0..SYNTHETIC_HEIGHT {
                let l_dst = y * frame.pitch();
                let l_src = y * left.pitch();
                frame.px[l_dst..l_dst + left.pitch()]
                    .copy_from_slice(&left.px[l_src..l_src + left.pitch()]);
                let r_dst = y * frame.pitch() + (SYNTHETIC_WIDTH - right.w) * 4;
                let r_src = y * right.pitch();
                frame.px[r_dst..r_dst + right.pitch()]
                    .copy_from_slice(&right.px[r_src..r_src + right.pitch()]);
            }
        }
        PageArchetype::FrostedGlassNav => {
            let bar_h = 36usize;
            let clean = frame.clone();
            for y in 0..bar_h {
                for x in 0..SYNTHETIC_WIDTH {
                    let (mut r_acc, mut g_acc, mut b_acc, mut n) = (0usize, 0usize, 0usize, 0usize);
                    for dy in -1isize..=1 {
                        for dx in -1isize..=1 {
                            let sx = (x as isize + dx).clamp(0, (SYNTHETIC_WIDTH - 1) as isize) as usize;
                            let sy = (y as isize + dy).clamp(0, (SYNTHETIC_HEIGHT - 1) as isize) as usize;
                            let k = clean.pixel_offset(sx, sy);
                            r_acc += clean.px[k] as usize;
                            g_acc += clean.px[k + 1] as usize;
                            b_acc += clean.px[k + 2] as usize;
                            n += 1;
                        }
                    }
                    let r = ((r_acc / n) * 30 + 245 * 70) / 100;
                    let g = ((g_acc / n) * 30 + 245 * 70) / 100;
                    let b = ((b_acc / n) * 30 + 245 * 70) / 100;
                    frame.set_rgb(x as isize, y as isize, r as u8, g as u8, b as u8);
                }
            }
            draw_text_line(&mut frame, 16, 12, 12, 9201, [24, 28, 36]);
            frame.fill_rect(0, bar_h as isize - 1, SYNTHETIC_WIDTH as isize, 1, 200, 204, 212);
        }
        PageArchetype::DarkCodeBlog => {
            let bar = build_fixed_bar(32, true, 9301);
            let bytes = bar.h * bar.pitch();
            frame.px[..bytes].copy_from_slice(&bar.px);
        }
        PageArchetype::ChatFloatingFab => {
            // Fixed bottom-right 36x36 blue FAB with white '+' icon.
            let fx = 304isize;
            let fy = 412isize;
            frame.fill_rect(fx, fy, 36, 36, 30, 120, 230);
            frame.fill_rect(fx + 8, fy + 16, 20, 4, 255, 255, 255);
            frame.fill_rect(fx + 16, fy + 8, 4, 20, 255, 255, 255);
        }
        PageArchetype::ModalLoginDismiss => {
            // During idle frames 3..=6, draw a centered modal login overlay.
            if (3..=6).contains(&frame_idx) {
                frame.fill_rect(60, 140, 240, 180, 255, 255, 255);
                frame.fill_rect(60, 140, 240, 28, 44, 96, 210);
                draw_text_line(&mut frame, 76, 148, 12, 9401, [255, 255, 255]);
                draw_text_line(&mut frame, 76, 194, 18, 9402, [40, 44, 52]);
                frame.fill_rect(76, 232, 208, 28, 236, 240, 248);
                frame.fill_rect(128, 276, 104, 26, 44, 118, 236);
            }
        }
        PageArchetype::AnimatedHeroBanner => {
            // Shimmer bar moving inside page hero y = 0..150.
            let shimmer_x = ((frame_idx * 37) % 280) as isize;
            let hero_bottom = 150isize - offset as isize;
            if hero_bottom > 0 {
                let h = hero_bottom.min(18);
                let y = (118isize - offset as isize).max(0);
                if y < hero_bottom {
                    frame.fill_rect(shimmer_x, y, 56, h.min(hero_bottom - y), 88, 144, 248);
                }
            }
        }
        PageArchetype::CarouselDemoVideo => {
            // Live video box at page y = 460..572, x = 48..248.
            let mut seed = (frame_idx as u64)
                .wrapping_mul(2_862_933_555_777_941_757)
                .wrapping_add(3_037_000_493);
            for py in (460..572).step_by(8) {
                let vy = py as isize - offset as isize;
                if vy + 8 <= 0 || vy >= SYNTHETIC_HEIGHT as isize {
                    continue;
                }
                for px in (48..248).step_by(8) {
                    seed = seed
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    let g = (seed >> 56) as u8;
                    frame.fill_rect(px as isize, vy, 8, 8, g, g / 2, 255 - g);
                }
            }
        }
        PageArchetype::FadeInScrollTitles => {
            // Titles near the bottom 80px of viewport fade in subtly as they scroll upward.
            for sec in 0..7usize {
                let py = 24 + sec * 196;
                let vy = py as isize - offset as isize;
                if vy >= (SYNTHETIC_HEIGHT as isize - 72) && vy < SYNTHETIC_HEIGHT as isize {
                    let shade = 148u8;
                    draw_text_line(&mut frame, 24, vy, 18, 12_000 + sec as u32, [shade, shade, shade]);
                }
            }
        }
        PageArchetype::SparseBlankGap => {
            let top_bar = build_fixed_bar(28, false, 9501);
            let bytes = top_bar.h * top_bar.pitch();
            frame.px[..bytes].copy_from_slice(&top_bar.px);
        }
        PageArchetype::InsetCardPanel => {
            // Inside the inset card (page y = 184..416, x = 58..302), shift the card independently
            // on frame 1 (while the outer page is stationary) to verify `ScrollInsetPanel` blocks
            // card-only motion, then return to resting offset before the page scrolls.
            let card_shift = if frame_idx == 1 { 14 } else { 0 };
            for line in 0..8usize {
                let py = 196 + line * 24 + card_shift;
                if py + 12 < 414 {
                    let vy = py as isize - offset as isize;
                    if vy >= 0 && vy + 12 < SYNTHETIC_HEIGHT as isize {
                        draw_text_line(&mut frame, 68, vy, 22, 15_500 + line as u32, [34, 52, 92]);
                    }
                }
            }
        }
        PageArchetype::ChatCursorBlink => {
            let top_bar = build_fixed_bar(32, true, 9601);
            let bot_bar = build_fixed_bar(32, true, 9602);
            let tb = top_bar.h * top_bar.pitch();
            frame.px[..tb].copy_from_slice(&top_bar.px);
            let bb = bot_bar.h * bot_bar.pitch();
            let dst_bot = frame.px.len() - bb;
            frame.px[dst_bot..].copy_from_slice(&bot_bar.px);
            // Blinking input cursor in bottom bar on odd frames.
            if frame_idx % 2 == 1 {
                frame.fill_rect(170, SYNTHETIC_HEIGHT as isize - 22, 2, 14, 96, 178, 255);
            }
        }
        PageArchetype::RubberBandBounce => {
            // Penultimate frame simulates a 20px trackpad rubber-band overscroll at bottom
            // before snapping back on the final frame.
            if total_frames >= 3 && frame_idx == total_frames - 2 {
                let bounce = 20usize;
                let pitch = frame.pitch();
                let mut bounced = vec![255u8; frame.px.len()];
                bounced[..(SYNTHETIC_HEIGHT - bounce) * pitch]
                    .copy_from_slice(&frame.px[bounce * pitch..]);
                frame.px = bounced;
            }
        }
        PageArchetype::StickyOnScrollSidebar => {
            // Left 90px sidebar (6 bands) scrolls with page until offset == 120, then pins.
            let sidebar_full = build_sidebar_strip(90, 1440, [240, 243, 248, 255], 9701);
            let pin_y = offset.min(120);
            let start_row = 112usize.saturating_sub(offset);
            for vy in start_row..SYNTHETIC_HEIGHT {
                let sy = (pin_y + vy).min(sidebar_full.h - 1);
                let dst = vy * frame.pitch();
                let src = sy * sidebar_full.pitch();
                frame.px[dst..dst + sidebar_full.pitch()]
                    .copy_from_slice(&sidebar_full.px[src..src + sidebar_full.pitch()]);
            }
        }
        PageArchetype::MultiColumnSplitPane => {
            // Left 105px (7 bands) fixed split pane + 2px splitter.
            let pane = build_sidebar_strip(105, SYNTHETIC_HEIGHT, [238, 240, 244, 255], 9801);
            for y in 0..SYNTHETIC_HEIGHT {
                let dst = y * frame.pitch();
                let src = y * pane.pitch();
                frame.px[dst..dst + pane.pitch()]
                    .copy_from_slice(&pane.px[src..src + pane.pitch()]);
                frame.set_rgb(105, y as isize, 188, 192, 202);
                frame.set_rgb(106, y as isize, 188, 192, 202);
            }
        }
        PageArchetype::RepeatingCardFeed
        | PageArchetype::EqualSpacingTable
        | PageArchetype::PeriodicGrid
        | PageArchetype::NarrowTextFaintTexture
        | PageArchetype::HorizontalWideTimeline
        | PageArchetype::TallHighDensityArticle => {}
    }

    frame
}

/// Generates one complete `SyntheticCase` with raw frames, `Meta`, timestamps, and expected output.
pub fn generate_synthetic_case(
    archetype: PageArchetype,
    traj: &str,
    mode: &str,
) -> Result<SyntheticCase, ReplayError> {
    let page = build_archetype_page(archetype);
    let max_offset = page.h - SYNTHETIC_HEIGHT;
    let schedule = build_schedule(archetype, traj, max_offset);

    let horizontal = archetype.is_horizontal();
    let (vw, vh) = if horizontal {
        (SYNTHETIC_HEIGHT, SYNTHETIC_WIDTH)
    } else {
        (SYNTHETIC_WIDTH, SYNTHETIC_HEIGHT)
    };

    let meta_frames: Vec<MetaFrame> = schedule
        .iter()
        .enumerate()
        .map(|(i, &(off, ts, last_in))| MetaFrame {
            file: format!("f{i:03}.png"),
            scroll_y: off as f64,
            offset_px: off,
            timestamp_sec: Some(ts),
            last_input_sec: Some(last_in),
        })
        .collect();

    let meta = Meta {
        name: archetype.slug().to_string(),
        url: format!("https://synthetic.msnip.test/{}", archetype.slug()),
        traj: traj.to_string(),
        dpr: 1,
        viewport: MetaViewport { w: vw, h: vh },
        region: MetaRegion {
            top_px: 0,
            height_px: SYNTHETIC_HEIGHT,
        },
        frames: meta_frames,
        max_scroll_y: Some(max_offset as f64),
        axis: if horizontal {
            Some("horizontal".to_string())
        } else {
            None
        },
    };
    meta.validate(archetype.slug(), traj)?;
    let crop = ReplayCrop::new(&meta, mode)?;

    let mut frames = Vec::with_capacity(schedule.len());
    for (i, &(off, _, _)) in schedule.iter().enumerate() {
        let v_frame = render_vertical_frame(archetype, &page, i, schedule.len(), off);
        let raw_frame = if horizontal {
            v_frame.rotate_ccw90()
        } else {
            v_frame
        };
        frames.push(raw_frame);
    }

    // Build ground-truth expected stitched output for the selected slice across [min_off..max_off].
    let min_off = schedule.iter().map(|s| s.0).min().unwrap_or(0);
    let max_off = schedule.iter().map(|s| s.0).max().unwrap_or(0);
    let sel_start = crop.selection.start;
    let sel_len = crop.selection.len();
    let out_start = min_off + sel_start;
    let out_len = (max_off - min_off) + sel_len;
    let expected_vertical = page.crop_rows(out_start..(out_start + out_len))?;
    let expected_output = if horizontal {
        expected_vertical.rotate_ccw90()
    } else {
        expected_vertical
    };

    Ok(SyntheticCase {
        spec: ReplayCase::new(archetype.slug(), traj, mode),
        archetype,
        meta,
        frames,
        expected_output,
    })
}
