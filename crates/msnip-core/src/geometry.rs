//! Core 2D geometry, 8-way resize handles, HUD pill avoidance, 4-way pixel
//! caliper, RGBA pixel sampler, and multi-display window placement math.
//!
//! All coordinates use a top-left origin (`x` right, `y` down).

use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    #[inline]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    #[inline]
    pub fn distance_to(self, other: Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub const ZERO: Self = Self {
        width: 0.0,
        height: 0.0,
    };

    #[inline]
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };

    #[inline]
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[inline]
    pub const fn from_origin_size(origin: Point, size: Size) -> Self {
        Self {
            x: origin.x,
            y: origin.y,
            width: size.width,
            height: size.height,
        }
    }

    #[inline]
    pub const fn origin(self) -> Point {
        Point::new(self.x, self.y)
    }

    #[inline]
    pub const fn size(self) -> Size {
        Size::new(self.width, self.height)
    }

    #[inline]
    pub fn min_x(self) -> f64 {
        self.x
    }

    #[inline]
    pub fn min_y(self) -> f64 {
        self.y
    }

    #[inline]
    pub fn max_x(self) -> f64 {
        self.x + self.width
    }

    #[inline]
    pub fn max_y(self) -> f64 {
        self.y + self.height
    }

    #[inline]
    pub fn mid_x(self) -> f64 {
        self.x + self.width * 0.5
    }

    #[inline]
    pub fn mid_y(self) -> f64 {
        self.y + self.height * 0.5
    }

    #[inline]
    pub fn area(self) -> f64 {
        self.width * self.height
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    #[inline]
    pub fn contains_point(self, p: Point) -> bool {
        !self.is_empty()
            && p.x >= self.min_x()
            && p.x < self.max_x()
            && p.y >= self.min_y()
            && p.y < self.max_y()
    }

    #[inline]
    pub fn contains_rect(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && other.min_x() >= self.min_x()
            && other.min_y() >= self.min_y()
            && other.max_x() <= self.max_x()
            && other.max_y() <= self.max_y()
    }

    #[inline]
    pub fn inset_by(self, dx: f64, dy: f64) -> Self {
        Self::new(
            self.x + dx,
            self.y + dy,
            self.width - 2.0 * dx,
            self.height - 2.0 * dy,
        )
    }

    #[inline]
    pub fn offset_by(self, dx: f64, dy: f64) -> Self {
        Self::new(self.x + dx, self.y + dy, self.width, self.height)
    }

    #[inline]
    pub fn intersection(self, other: Self) -> Option<Self> {
        let x0 = self.min_x().max(other.min_x());
        let y0 = self.min_y().max(other.min_y());
        let x1 = self.max_x().min(other.max_x());
        let y1 = self.max_y().min(other.max_y());
        if x1 >= x0 && y1 >= y0 {
            Some(Self::new(x0, y0, x1 - x0, y1 - y0))
        } else {
            None
        }
    }

    #[inline]
    pub fn intersects(self, other: Self) -> bool {
        self.intersection(other)
            .is_some_and(|i| i.width > 0.0 && i.height > 0.0)
    }

    #[inline]
    pub fn integral(self) -> Self {
        let x0 = self.min_x().floor();
        let y0 = self.min_y().floor();
        let x1 = self.max_x().ceil();
        let y1 = self.max_y().ceil();
        Self::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }
}

/// 8-way resize handles (selection & rectangle/ellipse annotations).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResizeHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl ResizeHandle {
    pub const ALL: [Self; 8] = [
        Self::TopLeft,
        Self::Top,
        Self::TopRight,
        Self::Right,
        Self::BottomRight,
        Self::Bottom,
        Self::BottomLeft,
        Self::Left,
    ];

    /// Center point of this handle on `rect`. When `corner_radius > 0`, corner
    /// handles sit cleanly on the 45° rounded-corner arc.
    pub fn point(self, rect: Rect, corner_radius: f64) -> Point {
        let r = if corner_radius > 0.5 {
            corner_radius.min(rect.width.min(rect.height) * 0.5)
        } else {
            0.0
        };
        let inset = if r > 0.5 {
            r * (1.0 - std::f64::consts::FRAC_1_SQRT_2)
        } else {
            0.0
        };
        match self {
            Self::TopLeft => Point::new(rect.min_x() + inset, rect.min_y() + inset),
            Self::Top => Point::new(rect.mid_x(), rect.min_y()),
            Self::TopRight => Point::new(rect.max_x() - inset, rect.min_y() + inset),
            Self::Right => Point::new(rect.max_x(), rect.mid_y()),
            Self::BottomRight => Point::new(rect.max_x() - inset, rect.max_y() - inset),
            Self::Bottom => Point::new(rect.mid_x(), rect.max_y()),
            Self::BottomLeft => Point::new(rect.min_x() + inset, rect.max_y() - inset),
            Self::Left => Point::new(rect.min_x(), rect.mid_y()),
        }
    }

    /// Resize `initial` by `delta`, handling flip-over, minimum size, and
    /// optional Shift aspect-ratio lock.
    pub fn resized_rect(
        self,
        initial: Rect,
        delta: Point,
        min_size: f64,
        preserve_aspect: bool,
    ) -> Rect {
        if preserve_aspect && initial.width >= 1.0 && initial.height >= 1.0 {
            let ratio = initial.width / initial.height;
            if matches!(
                self,
                Self::TopLeft | Self::TopRight | Self::BottomRight | Self::BottomLeft
            ) {
                let is_left = matches!(self, Self::TopLeft | Self::BottomLeft);
                let is_top = matches!(self, Self::TopLeft | Self::TopRight);
                let anchor_x = if is_left {
                    initial.max_x()
                } else {
                    initial.min_x()
                };
                let anchor_y = if is_top {
                    initial.max_y()
                } else {
                    initial.min_y()
                };
                let dir_x = if is_left { -1.0 } else { 1.0 };
                let dir_y = if is_top { -1.0 } else { 1.0 };
                let raw_w = (initial.width + delta.x * dir_x).max(min_size);
                let raw_h = (initial.height + delta.y * dir_y).max(min_size);
                let scale = (raw_w / initial.width).max(raw_h / initial.height);
                let w = (initial.width * scale).max(min_size);
                let h = (w / ratio).max(min_size);
                let x = if dir_x < 0.0 { anchor_x - w } else { anchor_x };
                let y = if dir_y < 0.0 { anchor_y - h } else { anchor_y };
                return Rect::new(x, y, w, h);
            }
        }

        let mut left = initial.min_x();
        let mut right = initial.max_x();
        let mut top = initial.min_y();
        let mut bottom = initial.max_y();

        match self {
            Self::TopLeft => {
                left += delta.x;
                top += delta.y;
            }
            Self::Top => top += delta.y,
            Self::TopRight => {
                right += delta.x;
                top += delta.y;
            }
            Self::Right => right += delta.x,
            Self::BottomRight => {
                right += delta.x;
                bottom += delta.y;
            }
            Self::Bottom => bottom += delta.y,
            Self::BottomLeft => {
                left += delta.x;
                bottom += delta.y;
            }
            Self::Left => left += delta.x,
        }

        let x0 = left.min(right);
        let x1 = left.max(right);
        let y0 = top.min(bottom);
        let y1 = top.max(bottom);
        Rect::new(x0, y0, (x1 - x0).max(min_size), (y1 - y0).max(min_size))
    }
}

/// Pure geometry helpers (1:1 port of `MSnipCore.Geometry`).
pub struct Geometry;

impl Geometry {
    pub fn normalized_rect(a: Point, b: Point) -> Rect {
        Rect::new(
            a.x.min(b.x),
            a.y.min(b.y),
            (b.x - a.x).abs(),
            (b.y - a.y).abs(),
        )
    }

    pub fn square_constrained_end(start: Point, current: Point) -> Point {
        let dx = current.x - start.x;
        let dy = current.y - start.y;
        let side = dx.abs().max(dy.abs());
        let sx = if dx >= 0.0 { 1.0 } else { -1.0 };
        let sy = if dy >= 0.0 { 1.0 } else { -1.0 };
        Point::new(start.x + sx * side, start.y + sy * side)
    }

    pub fn angle_snapped_end(start: Point, current: Point) -> Point {
        let dx = current.x - start.x;
        let dy = current.y - start.y;
        let len = dx.hypot(dy);
        if len <= 0.001 {
            return current;
        }
        let step = std::f64::consts::FRAC_PI_4;
        let snapped = (dy.atan2(dx) / step).round() * step;
        Point::new(start.x + snapped.cos() * len, start.y + snapped.sin() * len)
    }

    pub fn clamp_rect(rect: Rect, bounds: Rect) -> Rect {
        let width = rect.width.min(bounds.width);
        let height = rect.height.min(bounds.height);
        let x = rect.x.clamp(bounds.min_x(), bounds.max_x() - width);
        let y = rect.y.clamp(bounds.min_y(), bounds.max_y() - height);
        Rect::new(x, y, width, height)
    }

    pub fn aspect_fit_unit_rect(content: Size, container: Size, allow_upscale: bool) -> Rect {
        let full = Rect::new(0.0, 0.0, 1.0, 1.0);
        if content.width <= 0.0
            || content.height <= 0.0
            || container.width <= 0.0
            || container.height <= 0.0
        {
            return full;
        }
        let mut scale = (container.width / content.width).min(container.height / content.height);
        if !allow_upscale {
            scale = scale.min(1.0);
        }
        let w = (content.width * scale / container.width).min(1.0);
        let h = (content.height * scale / container.height).min(1.0);
        Rect::new((1.0 - w) * 0.5, (1.0 - h) * 0.5, w, h)
    }

    pub fn hit_handle(
        p: Point,
        rect: Rect,
        tolerance: f64,
        corner_radius: f64,
    ) -> Option<ResizeHandle> {
        ResizeHandle::ALL
            .into_iter()
            .find(|&handle| p.distance_to(handle.point(rect, corner_radius)) <= tolerance)
    }

    pub fn distance_to_segment(p: Point, a: Point, b: Point) -> f64 {
        let vx = b.x - a.x;
        let vy = b.y - a.y;
        let len_sq = vx * vx + vy * vy;
        if len_sq <= 1e-6 {
            return p.distance_to(a);
        }
        let t = (((p.x - a.x) * vx + (p.y - a.y) * vy) / len_sq).clamp(0.0, 1.0);
        let proj = Point::new(a.x + t * vx, a.y + t * vy);
        p.distance_to(proj)
    }

    pub fn distance_to_polyline(p: Point, points: &[Point]) -> f64 {
        match points {
            [] => f64::INFINITY,
            [only] => p.distance_to(*only),
            many => many
                .windows(2)
                .map(|w| Self::distance_to_segment(p, w[0], w[1]))
                .fold(f64::INFINITY, f64::min),
        }
    }

    pub fn hit_ellipse(p: Point, rect: Rect, filled: bool, tolerance: f64) -> bool {
        let rx = rect.width * 0.5;
        let ry = rect.height * 0.5;
        if rx <= 1.0 || ry <= 1.0 {
            return false;
        }
        let dx = p.x - rect.mid_x();
        let dy = p.y - rect.mid_y();
        if filled {
            let ox = rx + tolerance;
            let oy = ry + tolerance;
            return (dx * dx) / (ox * ox) + (dy * dy) / (oy * oy) <= 1.0;
        }
        let outer_rx = rx + tolerance;
        let outer_ry = ry + tolerance;
        let inner_rx = (rx - tolerance).max(0.1);
        let inner_ry = (ry - tolerance).max(0.1);
        let outer_val = (dx * dx) / (outer_rx * outer_rx) + (dy * dy) / (outer_ry * outer_ry);
        let inner_val = (dx * dx) / (inner_rx * inner_rx) + (dy * dy) / (inner_ry * inner_ry);
        outer_val <= 1.0 && inner_val >= 1.0
    }

    /// Computes shortened shaft endpoint and 3 arrowhead triangle vertices.
    pub fn arrow_geometry(from: Point, to: Point, line_width: f64) -> Option<(Point, [Point; 3])> {
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        let total_len = dx.hypot(dy);
        if total_len < 1.0 {
            return None;
        }
        let ux = dx / total_len;
        let uy = dy / total_len;
        let head_len = total_len.min((line_width * 4.2).max(12.0));
        let half_wing = head_len * 0.46;

        let base = Point::new(to.x - ux * head_len, to.y - uy * head_len);
        let px = -uy;
        let py = ux;
        let left_wing = Point::new(base.x + px * half_wing, base.y + py * half_wing);
        let right_wing = Point::new(base.x - px * half_wing, base.y - py * half_wing);
        let shaft_depth = (head_len * 0.5).min((line_width * 0.4).max(1.0));
        let shaft_end = Point::new(base.x + ux * shaft_depth, base.y + uy * shaft_depth);
        Some((shaft_end, [to, left_wing, right_wing]))
    }

    /// Computes optimal HUD dimension/tier pill origin outside all 4 edges,
    /// avoiding toolbars/side pills/notches, falling back inside only for
    /// near-fullscreen selections.
    pub fn hud_pill_origin(
        pill_size: Size,
        anchor: Rect,
        container_bounds: Rect,
        avoid_rects: &[Rect],
        top_margin: f64,
        margin: f64,
        gap: f64,
    ) -> Point {
        let w = pill_size.width;
        let h = pill_size.height;
        let min_top = margin.max(top_margin);
        let max_x = margin.max(container_bounds.width - w - margin);
        let max_y = min_top.max(container_bounds.height - h - margin);
        let clamp_x = |v: f64| v.clamp(margin, max_x).round();
        let clamp_y = |v: f64| v.clamp(min_top, max_y).round();

        let mut candidates = Vec::with_capacity(8);
        let top_y = (anchor.min_y() - gap - h).round();
        if top_y >= min_top {
            let lx = clamp_x(anchor.min_x());
            let rx = clamp_x(anchor.max_x() - w);
            candidates.push(Point::new(lx, top_y));
            if (rx - lx).abs() >= 4.0 {
                candidates.push(Point::new(rx, top_y));
            }
        }
        let bot_y = (anchor.max_y() + gap).round();
        if bot_y + h <= container_bounds.height - margin {
            let lx = clamp_x(anchor.min_x());
            let rx = clamp_x(anchor.max_x() - w);
            candidates.push(Point::new(lx, bot_y));
            if (rx - lx).abs() >= 4.0 {
                candidates.push(Point::new(rx, bot_y));
            }
        }
        let right_x = (anchor.max_x() + gap).round();
        if right_x + w <= container_bounds.width - margin {
            let ty = clamp_y(anchor.min_y());
            let by = clamp_y(anchor.max_y() - h);
            candidates.push(Point::new(right_x, ty));
            if (by - ty).abs() >= 4.0 {
                candidates.push(Point::new(right_x, by));
            }
        }
        let left_x = (anchor.min_x() - gap - w).round();
        if left_x >= margin {
            let ty = clamp_y(anchor.min_y());
            let by = clamp_y(anchor.max_y() - h);
            candidates.push(Point::new(left_x, ty));
            if (by - ty).abs() >= 4.0 {
                candidates.push(Point::new(left_x, by));
            }
        }
        if candidates.is_empty() {
            let in_l = clamp_x(anchor.min_x() + margin);
            let in_r = clamp_x(anchor.max_x() - w - margin);
            let in_t = clamp_y(anchor.min_y() + margin);
            let in_b = clamp_y(anchor.max_y() - h - margin);
            candidates.extend([
                Point::new(in_l, in_t),
                Point::new(in_r, in_t),
                Point::new(in_l, in_b),
                Point::new(in_r, in_b),
            ]);
        }

        let mut best = candidates[0];
        let mut best_overlap = f64::MAX;
        for pt in candidates {
            let rect = Rect::from_origin_size(pt, pill_size);
            let mut overlap = 0.0;
            for av in avoid_rects {
                if let Some(inter) = rect.intersection(av.inset_by(-4.0, -4.0)) {
                    overlap += inter.area();
                }
            }
            if overlap == 0.0 {
                return pt;
            }
            if overlap < best_overlap {
                best_overlap = overlap;
                best = pt;
            }
        }
        best
    }
}

/// Four-way pixel caliper result (physical pixel coordinates, top-left origin).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelCaliperResult {
    pub origin_x: i32,
    pub origin_y: i32,
    pub left_px: i32,
    pub right_px: i32,
    pub top_px: i32,
    pub bottom_px: i32,
    pub hit_left: bool,
    pub hit_right: bool,
    pub hit_top: bool,
    pub hit_bottom: bool,
}

impl PixelCaliperResult {
    #[inline]
    pub fn width_px(self) -> i32 {
        (self.right_px - self.left_px + 1).max(1)
    }

    #[inline]
    pub fn height_px(self) -> i32 {
        (self.bottom_px - self.top_px + 1).max(1)
    }

    #[inline]
    pub fn pixel_rect(self) -> Rect {
        Rect::new(
            self.left_px as f64,
            self.top_px as f64,
            self.width_px() as f64,
            self.height_px() as f64,
        )
    }
}

/// Coordinate-agnostic RGB sampler used by detection, redaction and export.
///
/// Implementations may be backed by a single image (`PixelSampler`) or a
/// virtual desktop composed of several per-screen frames (`DesktopSampler`).
pub trait RgbSampler: Send + Sync + std::fmt::Debug {
    fn sample_rgb(&self, px: i32, py: i32) -> (i32, i32, i32);
    fn width(&self) -> usize;
    fn height(&self) -> usize;
}

/// Safe, zero-allocation RGBA/BGRA pixel buffer sampler.
#[derive(Debug, Clone)]
pub struct PixelSampler {
    width: usize,
    height: usize,
    bytes_per_row: usize,
    r_idx: usize,
    g_idx: usize,
    b_idx: usize,
    data: Arc<[u8]>,
}

impl PixelSampler {
    /// Create from standard 8-bit tightly-packed or strided RGBA pixels.
    pub fn from_rgba(width: usize, height: usize, bytes_per_row: usize, data: Arc<[u8]>) -> Self {
        Self::new(width, height, bytes_per_row, (0, 1, 2), data)
    }

    /// Create from 8-bit BGRA pixels (common on macOS SCK / Windows DXGI / Wayland shm).
    pub fn from_bgra(width: usize, height: usize, bytes_per_row: usize, data: Arc<[u8]>) -> Self {
        Self::new(width, height, bytes_per_row, (2, 1, 0), data)
    }

    fn new(
        width: usize,
        height: usize,
        bytes_per_row: usize,
        rgb_indices: (usize, usize, usize),
        data: Arc<[u8]>,
    ) -> Self {
        let valid = width > 0
            && height > 0
            && bytes_per_row >= width * 4
            && data.len() >= (height - 1) * bytes_per_row + width * 4;
        if !valid {
            return Self {
                width: 0,
                height: 0,
                bytes_per_row: 0,
                r_idx: 0,
                g_idx: 1,
                b_idx: 2,
                data: Arc::from([]),
            };
        }
        Self {
            width,
            height,
            bytes_per_row,
            r_idx: rgb_indices.0,
            g_idx: rgb_indices.1,
            b_idx: rgb_indices.2,
            data,
        }
    }

    #[inline]
    pub fn width(&self) -> usize {
        self.width
    }

    #[inline]
    pub fn height(&self) -> usize {
        self.height
    }

    #[inline]
    pub fn raw_bytes(&self) -> &[u8] {
        &self.data
    }

    #[inline]
    pub fn bytes_per_row(&self) -> usize {
        self.bytes_per_row
    }

    #[inline]
    pub fn sample_rgb(&self, px: i32, py: i32) -> (i32, i32, i32) {
        if self.width == 0 || self.height == 0 {
            return (128, 128, 128);
        }
        let cx = px.clamp(0, self.width as i32 - 1) as usize;
        let cy = py.clamp(0, self.height as i32 - 1) as usize;
        let offset = cy * self.bytes_per_row + cx * 4;
        if offset + 3 >= self.data.len() {
            return (128, 128, 128);
        }
        (
            self.data[offset + self.r_idx] as i32,
            self.data[offset + self.g_idx] as i32,
            self.data[offset + self.b_idx] as i32,
        )
    }
}

impl RgbSampler for PixelSampler {
    #[inline]
    fn sample_rgb(&self, px: i32, py: i32) -> (i32, i32, i32) {
        PixelSampler::sample_rgb(self, px, py)
    }

    #[inline]
    fn width(&self) -> usize {
        PixelSampler::width(self)
    }

    #[inline]
    fn height(&self) -> usize {
        PixelSampler::height(self)
    }
}

/// 4-way raycast pixel caliper (exact 1px edge distance measurement).
pub struct PixelCaliper;

impl PixelCaliper {
    pub fn measure(
        px: i32,
        py: i32,
        sampler: &dyn RgbSampler,
        origin_threshold: i32,
        step_threshold: i32,
    ) -> Option<PixelCaliperResult> {
        let w = sampler.width() as i32;
        let h = sampler.height() as i32;
        if w < 2 || h < 2 {
            return None;
        }
        let cx = px.clamp(0, w - 1);
        let cy = py.clamp(0, h - 1);
        let (r0, g0, b0) = sampler.sample_rgb(cx, cy);

        let cast = |dx: i32, dy: i32| -> (i32, bool) {
            let mut x = cx;
            let mut y = cy;
            let (mut pr, mut pg, mut pb) = (r0, g0, b0);
            loop {
                let nx = x + dx;
                let ny = y + dy;
                if nx < 0 || nx >= w || ny < 0 || ny >= h {
                    return (if dx != 0 { x } else { y }, false);
                }
                let (r, g, b) = sampler.sample_rgb(nx, ny);
                let diff_origin = (r - r0).abs() + (g - g0).abs() + (b - b0).abs();
                let diff_step = (r - pr).abs() + (g - pg).abs() + (b - pb).abs();
                if diff_origin >= origin_threshold || diff_step >= step_threshold {
                    return (if dx != 0 { x } else { y }, true);
                }
                x = nx;
                y = ny;
                pr = r;
                pg = g;
                pb = b;
            }
        };

        let left = cast(-1, 0);
        let right = cast(1, 0);
        let top = cast(0, -1);
        let bottom = cast(0, 1);

        Some(PixelCaliperResult {
            origin_x: cx,
            origin_y: cy,
            left_px: left.0,
            right_px: right.0,
            top_px: top.0,
            bottom_px: bottom.0,
            hit_left: left.1,
            hit_right: right.1,
            hit_top: top.1,
            hit_bottom: bottom.1,
        })
    }
}

/// Multi-display floating window placement geometry.
pub struct WindowPlacementGeometry;

impl WindowPlacementGeometry {
    pub fn resolve_frame(
        saved: Option<Rect>,
        default_size: Size,
        min_size: Size,
        vf: Rect,
    ) -> Rect {
        if let Some(saved) = saved
            && saved.width >= min_size.width
            && saved.height >= min_size.height
        {
            let w = saved.width.min(vf.width);
            let h = saved.height.min(vf.height);
            let on_target = vf.intersection(saved).is_some_and(|inter| {
                inter.width >= 120.0_f64.min(w * 0.5) && inter.height >= 80.0_f64.min(h * 0.5)
            });
            if on_target {
                let x = saved.x.clamp(vf.min_x(), vf.max_x() - w);
                let y = saved.y.clamp(vf.min_y(), vf.max_y() - h);
                return Rect::new(x, y, w, h).integral();
            }
            return Rect::new(
                (vf.mid_x() - w * 0.5).round(),
                (vf.mid_y() - h * 0.5).round(),
                w,
                h,
            )
            .integral();
        }
        let w = default_size.width.min(vf.width);
        let h = default_size.height.min(vf.height);
        Rect::new(
            (vf.mid_x() - w * 0.5).round(),
            (vf.mid_y() - h * 0.5).round(),
            w,
            h,
        )
        .integral()
    }
}

/// Arrow-key pixel adjustment mode for snipping area (`↑ ← ↓ →`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrowNudgeMode {
    /// Plain arrows: move the selection area by 1px.
    Move,
    /// Ctrl + arrows: enlarge the selection area by 1px outward on that side.
    Enlarge,
    /// Shift + arrows: shrink the selection area by 1px inward on that side.
    Shrink,
}

/// Pure selection micro-adjustment per Snipaste Key-Bindings.
pub fn arrow_nudge_rect(
    sel: Rect,
    bounds: Rect,
    dx: i32,
    dy: i32,
    mode: ArrowNudgeMode,
) -> Rect {
    if dx == 0 && dy == 0 {
        return sel;
    }
    match mode {
        ArrowNudgeMode::Move => {
            let mut nx = sel.x + dx as f64;
            let mut ny = sel.y + dy as f64;
            nx = nx.clamp(bounds.min_x(), (bounds.max_x() - sel.width).max(bounds.min_x()));
            ny = ny.clamp(bounds.min_y(), (bounds.max_y() - sel.height).max(bounds.min_y()));
            Rect::new(nx, ny, sel.width, sel.height)
        }
        ArrowNudgeMode::Enlarge => {
            let mut r = sel;
            if dx < 0 {
                let nx = (r.x - 1.0).max(bounds.min_x());
                r.width += r.x - nx;
                r.x = nx;
            } else if dx > 0 {
                r.width = (r.width + 1.0).min((bounds.max_x() - r.x).max(1.0));
            }
            if dy < 0 {
                let ny = (r.y - 1.0).max(bounds.min_y());
                r.height += r.y - ny;
                r.y = ny;
            } else if dy > 0 {
                r.height = (r.height + 1.0).min((bounds.max_y() - r.y).max(1.0));
            }
            r
        }
        ArrowNudgeMode::Shrink => {
            let mut r = sel;
            let min_sz = 2.0_f64;
            if dx < 0 && r.width - 1.0 >= min_sz {
                r.x += 1.0;
                r.width -= 1.0;
            } else if dx > 0 && r.width - 1.0 >= min_sz {
                r.width -= 1.0;
            }
            if dy < 0 && r.height - 1.0 >= min_sz {
                r.y += 1.0;
                r.height -= 1.0;
            } else if dy > 0 && r.height - 1.0 >= min_sz {
                r.height -= 1.0;
            }
            r
        }
    }
}

#[cfg(test)]
mod arrow_nudge_tests {
    use super::*;

    #[test]
    fn arrow_move_enlarge_shrink_one_pixel() {
        let bounds = Rect::new(0.0, 0.0, 1000.0, 800.0);
        let s = Rect::new(100.0, 100.0, 200.0, 150.0);
        assert_eq!(
            arrow_nudge_rect(s, bounds, 1, 0, ArrowNudgeMode::Move),
            Rect::new(101.0, 100.0, 200.0, 150.0)
        );
        assert_eq!(
            arrow_nudge_rect(s, bounds, -1, 0, ArrowNudgeMode::Enlarge),
            Rect::new(99.0, 100.0, 201.0, 150.0)
        );
        assert_eq!(
            arrow_nudge_rect(s, bounds, 0, -1, ArrowNudgeMode::Enlarge),
            Rect::new(100.0, 99.0, 200.0, 151.0)
        );
        assert_eq!(
            arrow_nudge_rect(s, bounds, 1, 0, ArrowNudgeMode::Shrink),
            Rect::new(100.0, 100.0, 199.0, 150.0)
        );
        assert_eq!(
            arrow_nudge_rect(s, bounds, -1, 0, ArrowNudgeMode::Shrink),
            Rect::new(101.0, 100.0, 199.0, 150.0)
        );
        let tiny = Rect::new(0.0, 0.0, 2.0, 2.0);
        assert_eq!(
            arrow_nudge_rect(tiny, bounds, 1, 0, ArrowNudgeMode::Shrink),
            tiny
        );
        assert_eq!(
            arrow_nudge_rect(s, bounds, -1, 0, ArrowNudgeMode::Enlarge),
            Rect::new(99.0, 100.0, 201.0, 150.0)
        );
    }
}
