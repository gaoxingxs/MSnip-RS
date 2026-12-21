//! Shared thread-safe capture session state bridging the NSH UI toolbar and
//! the 120Hz `NativeComponent` (`msnip.surface`) with zero image copying.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use msnip_core::{
    ANNOTATION_PRESET_COLORS, Annotation, AnnotationDocument, AnnotationStyle,
    BackdropAspectRatio, BackdropStyle, CaptureExportFormat, CaptureWatermarkConfig,
    ColorCopyFormat, PixelSampler, Point, Rect, Rgba, ToolKind, WatermarkStyle,
};
use msnip_platform::CapturedFrame;
use msnip_render::{ExportRequest, bake_and_encode, bake_export_image};

/// Compact reactive snapshot pushed into NSH signals for the dual-layer toolbar.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarUiState {
    pub revision: u64,
    pub frame_gen: u64,
    pub selection_active: bool,
    pub is_dragging_new: bool,
    pub sel_x: i32,
    pub sel_y: i32,
    pub sel_w: i32,
    pub sel_h: i32,
    pub frame_w: f64,
    pub frame_h: f64,
    pub viewport_w: f64,
    pub viewport_h: f64,
    pub active_tool: Option<ToolKind>,
    pub last_shape_tool: ToolKind,
    pub last_brush_tool: ToolKind,
    pub last_redact_tool: ToolKind,
    pub can_undo: bool,
    pub can_redo: bool,
    pub has_annotations: bool,
    pub next_step_number: usize,
    pub color_index: usize,
    pub custom_color: Option<Rgba>,
    pub eyedropper_active: bool,
    pub line_width: f64,
    pub text_capsule: bool,
    pub pending_text: String,
    pub caliper_enabled: bool,
    pub auto_snap_enabled: bool,
    pub magnifier_enabled: bool,
    pub corner_radius_pt: f64,
    pub backdrop_style: BackdropStyle,
    pub watermark_style: WatermarkStyle,
    pub color_format: ColorCopyFormat,
    pub cursor_hex: String,
    pub fps: f64,
}

impl Default for ToolbarUiState {
    fn default() -> Self {
        Self {
            revision: 0,
            frame_gen: 0,
            selection_active: false,
            is_dragging_new: false,
            sel_x: 0,
            sel_y: 0,
            sel_w: 0,
            sel_h: 0,
            frame_w: 1440.0,
            frame_h: 900.0,
            viewport_w: 1440.0,
            viewport_h: 900.0,
            active_tool: None,
            last_shape_tool: ToolKind::Rect,
            last_brush_tool: ToolKind::Pen,
            last_redact_tool: ToolKind::Mosaic,
            can_undo: false,
            can_redo: false,
            has_annotations: false,
            next_step_number: 1,
            color_index: 0,
            custom_color: None,
            eyedropper_active: false,
            line_width: 3.0,
            text_capsule: false,
            pending_text: String::from("标注文字"),
            caliper_enabled: false,
            auto_snap_enabled: true,
            magnifier_enabled: true,
            corner_radius_pt: 0.0,
            backdrop_style: BackdropStyle::None,
            watermark_style: WatermarkStyle::None,
            color_format: ColorCopyFormat::Hex,
            cursor_hex: String::from("#000000"),
            fps: 60.0,
        }
    }
}

/// Complete mutable capture & annotation session state.
pub struct CaptureSession {
    pub frame_gen: u64,
    pub revision: u64,
    pub frame: Arc<CapturedFrame>,
    pub sampler: PixelSampler,
    pub selection: Option<Rect>,
    pub is_dragging_new: bool,
    pub viewport_w: f64,
    pub viewport_h: f64,
    pub doc: AnnotationDocument,
    pub draft: Option<Annotation>,
    pub selected_annotation: Option<usize>,
    pub active_tool: Option<ToolKind>,
    pub last_shape_tool: ToolKind,
    pub last_brush_tool: ToolKind,
    pub last_redact_tool: ToolKind,
    pub style: AnnotationStyle,
    pub color_index: usize,
    pub custom_color: Option<Rgba>,
    pub eyedropper_active: bool,
    pub pending_text: String,
    pub caliper_enabled: bool,
    pub auto_snap_enabled: bool,
    pub magnifier_enabled: bool,
    pub corner_radius_pt: f64,
    pub backdrop_style: BackdropStyle,
    pub watermark_style: WatermarkStyle,
    pub watermark_config: CaptureWatermarkConfig,
    pub color_format: ColorCopyFormat,
    pub frontmost_app_id: Option<String>,
    pub cursor_hex: String,
    pub fps: f64,
}

impl CaptureSession {
    fn new() -> Self {
        let frame = Arc::new(msnip_platform::synthetic_demo_frame(1440, 900));
        let sampler = frame.to_sampler();
        let fw = frame.width as f64;
        let fh = frame.height as f64;
        Self {
            frame_gen: 1,
            revision: 1,
            frame,
            sampler,
            selection: None,
            is_dragging_new: false,
            viewport_w: fw,
            viewport_h: fh,
            doc: AnnotationDocument::new(),
            draft: None,
            selected_annotation: None,
            active_tool: None,
            last_shape_tool: ToolKind::Rect,
            last_brush_tool: ToolKind::Pen,
            last_redact_tool: ToolKind::Mosaic,
            style: AnnotationStyle::default(),
            color_index: 0,
            custom_color: None,
            eyedropper_active: false,
            pending_text: String::from("标注文字"),
            caliper_enabled: false,
            auto_snap_enabled: true,
            magnifier_enabled: true,
            corner_radius_pt: 0.0,
            backdrop_style: BackdropStyle::None,
            watermark_style: WatermarkStyle::None,
            watermark_config: CaptureWatermarkConfig::default(),
            color_format: ColorCopyFormat::Hex,
            frontmost_app_id: None,
            cursor_hex: String::from("#000000"),
            fps: 60.0,
        }
    }

    pub fn effective_color(&self) -> Rgba {
        self.custom_color
            .unwrap_or_else(|| ANNOTATION_PRESET_COLORS[self.color_index.min(5)])
    }

    pub fn ui_snapshot(&self) -> ToolbarUiState {
        let sel = self.selection.unwrap_or(Rect::ZERO);
        ToolbarUiState {
            revision: self.revision,
            frame_gen: self.frame_gen,
            selection_active: self.selection.is_some(),
            is_dragging_new: self.is_dragging_new,
            sel_x: sel.x.round() as i32,
            sel_y: sel.y.round() as i32,
            sel_w: sel.width.round() as i32,
            sel_h: sel.height.round() as i32,
            frame_w: self.frame.width.max(1) as f64,
            frame_h: self.frame.height.max(1) as f64,
            viewport_w: self.viewport_w.max(1.0),
            viewport_h: self.viewport_h.max(1.0),
            active_tool: self.active_tool,
            last_shape_tool: self.last_shape_tool,
            last_brush_tool: self.last_brush_tool,
            last_redact_tool: self.last_redact_tool,
            can_undo: self.doc.can_undo(),
            can_redo: self.doc.can_redo(),
            has_annotations: !self.doc.is_empty(),
            next_step_number: self.doc.next_step_number(),
            color_index: self.color_index,
            custom_color: self.custom_color,
            eyedropper_active: self.eyedropper_active,
            line_width: self.style.line_width,
            text_capsule: self.style.text_capsule,
            pending_text: self.pending_text.clone(),
            caliper_enabled: self.caliper_enabled,
            auto_snap_enabled: self.auto_snap_enabled,
            magnifier_enabled: self.magnifier_enabled,
            corner_radius_pt: self.corner_radius_pt,
            backdrop_style: self.backdrop_style,
            watermark_style: self.watermark_style,
            color_format: self.color_format,
            cursor_hex: self.cursor_hex.clone(),
            fps: self.fps,
        }
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn remember_tool(&mut self, tool: Option<ToolKind>) {
        self.active_tool = tool;
        self.eyedropper_active = false;
        if let Some(t) = tool {
            match t {
                ToolKind::Rect | ToolKind::Ellipse | ToolKind::Spotlight => {
                    self.last_shape_tool = t;
                }
                ToolKind::Pen | ToolKind::Highlighter | ToolKind::Line => {
                    self.last_brush_tool = t;
                }
                ToolKind::Mosaic | ToolKind::GaussianBlur => {
                    self.last_redact_tool = t;
                }
                _ => {}
            }
        }
        self.bump();
    }
}

pub struct CaptureSessionStore {
    inner: RwLock<CaptureSession>,
    toolbar_hovered: AtomicBool,
}

impl CaptureSessionStore {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<CaptureSessionStore> = OnceLock::new();
        INSTANCE.get_or_init(|| Self {
            inner: RwLock::new(CaptureSession::new()),
            toolbar_hovered: AtomicBool::new(false),
        })
    }

    pub fn set_toolbar_hovered(&self, hovered: bool) {
        self.toolbar_hovered.store(hovered, Ordering::Relaxed);
    }

    /// Returns `true` if logical overlay coordinates `(x, y)` hit the floating toolbar
    /// or its secondary style subbar, so canvas pointer handlers must ignore the event.
    pub fn is_toolbar_hit(&self, logical_x: f64, logical_y: f64) -> bool {
        if self.toolbar_hovered.load(Ordering::Relaxed) {
            return true;
        }
        let state = self.ui_snapshot();
        let (main_r, sub_r) = crate::toolbar::toolbar_hit_rects(&state);
        let pt = Point::new(logical_x, logical_y);
        main_r.is_some_and(|r| r.contains_point(pt)) || sub_r.is_some_and(|r| r.contains_point(pt))
    }

    pub fn read<R>(&self, f: impl FnOnce(&CaptureSession) -> R) -> R {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    pub fn write<R>(&self, f: impl FnOnce(&mut CaptureSession) -> R) -> R {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let r = f(&mut guard);
        guard.bump();
        r
    }

    /// Mutates without bumping revision (e.g., high-frequency hover/fps updates).
    pub fn write_silent<R>(&self, f: impl FnOnce(&mut CaptureSession) -> R) -> R {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    pub fn ui_snapshot(&self) -> ToolbarUiState {
        self.read(|s| s.ui_snapshot())
    }

    pub fn reset_with_frame(&self, frame: CapturedFrame, frontmost_app: Option<String>) -> ToolbarUiState {
        self.toolbar_hovered.store(false, Ordering::Relaxed);
        self.write(|s| {
            let scale = frame.scale_factor.max(1.0);
            s.frame_gen = s.frame_gen.wrapping_add(1);
            s.sampler = frame.to_sampler();
            s.viewport_w = frame.width as f64 / scale;
            s.viewport_h = frame.height as f64 / scale;
            s.frame = Arc::new(frame);
            s.selection = None;
            s.is_dragging_new = false;
            s.doc = AnnotationDocument::new();
            s.draft = None;
            s.selected_annotation = None;
            s.active_tool = None;
            s.eyedropper_active = false;
            s.frontmost_app_id = frontmost_app;
            s.ui_snapshot()
        })
    }

    pub fn set_viewport_size(&self, w: f64, h: f64) -> bool {
        if w <= 1.0 || h <= 1.0 {
            return false;
        }
        self.write_silent(|s| {
            if (s.viewport_w - w).abs() > 0.5 || (s.viewport_h - h).abs() > 0.5 {
                s.viewport_w = w;
                s.viewport_h = h;
                true
            } else {
                false
            }
        })
    }

    pub fn select_tool(&self, tool: Option<ToolKind>) -> ToolbarUiState {
        self.write(|s| {
            s.remember_tool(tool);
            s.ui_snapshot()
        })
    }

    pub fn set_color_index(&self, idx: usize) -> ToolbarUiState {
        self.write(|s| {
            s.color_index = idx.min(5);
            s.custom_color = None;
            s.eyedropper_active = false;
            let c = s.effective_color();
            s.style.color = c;
            if let Some(sel) = s.selected_annotation {
                s.doc.modify_with_history(sel, |ann| ann.style.color = c);
            }
            s.ui_snapshot()
        })
    }

    pub fn set_custom_color(&self, color: Rgba) -> ToolbarUiState {
        self.write(|s| {
            s.custom_color = Some(color);
            s.eyedropper_active = false;
            s.style.color = color;
            if let Some(sel) = s.selected_annotation {
                s.doc.modify_with_history(sel, |ann| ann.style.color = color);
            }
            s.ui_snapshot()
        })
    }

    pub fn set_stroke(&self, width: f64) -> ToolbarUiState {
        self.write(|s| {
            let w = width.clamp(1.0, 18.0);
            s.style.line_width = w;
            s.style.mosaic_block_size = (6.0 + w * 1.4).clamp(6.0, 28.0);
            s.style.font_size = (12.0 + w * 2.0).clamp(12.0, 48.0);
            if let Some(sel) = s.selected_annotation {
                s.doc.modify_with_history(sel, |ann| {
                    ann.style.line_width = w;
                    ann.style.mosaic_block_size = s.style.mosaic_block_size;
                });
            }
            s.ui_snapshot()
        })
    }

    pub fn toggle_text_capsule(&self) -> ToolbarUiState {
        self.write(|s| {
            s.style.text_capsule = !s.style.text_capsule;
            let cap = s.style.text_capsule;
            if let Some(sel) = s.selected_annotation {
                s.doc.modify_with_history(sel, |ann| ann.style.text_capsule = cap);
            }
            s.ui_snapshot()
        })
    }

    pub fn cycle_corner_radius(&self) -> ToolbarUiState {
        self.write(|s| {
            s.corner_radius_pt = match s.corner_radius_pt.round() as i32 {
                0 => 8.0,
                8 => 16.0,
                16 => 24.0,
                _ => 0.0,
            };
            s.ui_snapshot()
        })
    }

    pub fn cycle_backdrop(&self) -> ToolbarUiState {
        self.write(|s| {
            s.backdrop_style = s.backdrop_style.next();
            s.ui_snapshot()
        })
    }

    pub fn cycle_watermark(&self) -> ToolbarUiState {
        self.write(|s| {
            s.watermark_style = match s.watermark_style {
                WatermarkStyle::None => WatermarkStyle::Corner,
                WatermarkStyle::Corner => WatermarkStyle::Tiled,
                WatermarkStyle::Tiled => WatermarkStyle::None,
            };
            s.ui_snapshot()
        })
    }

    pub fn undo(&self) -> ToolbarUiState {
        self.write(|s| {
            if s.doc.undo() {
                s.selected_annotation = None;
            }
            s.ui_snapshot()
        })
    }

    pub fn redo(&self) -> ToolbarUiState {
        self.write(|s| {
            if s.doc.redo() {
                s.selected_annotation = None;
            }
            s.ui_snapshot()
        })
    }

    pub fn clear_annotations(&self) -> ToolbarUiState {
        self.write(|s| {
            s.doc.clear_all();
            s.selected_annotation = None;
            s.ui_snapshot()
        })
    }

    pub fn delete_selected(&self) -> ToolbarUiState {
        self.write(|s| {
            if let Some(sel) = s.selected_annotation.take() {
                s.doc.remove(sel);
            }
            s.ui_snapshot()
        })
    }

    pub fn duplicate_selected(&self) -> ToolbarUiState {
        self.write(|s| {
            if let Some(sel) = s.selected_annotation {
                let clamp = s.selection;
                if let Some(next_idx) = s.doc.duplicate(sel, Point::new(16.0, 16.0), clamp) {
                    s.selected_annotation = Some(next_idx);
                }
            }
            s.ui_snapshot()
        })
    }

    /// Bakes current selection + all annotations + corner radius + watermark + backdrop
    /// and writes to the smart system clipboard (auto-projecting path in terminals).
    pub fn bake_and_copy(&self, force_include_path: bool) -> Result<String, String> {
        let (png_bytes, thumb_bytes, w, h, scale, frontmost) = self.read(|s| {
            let sel = s.selection.unwrap_or_else(|| {
                Rect::new(0.0, 0.0, s.frame.width as f64, s.frame.height as f64)
            });
            let ts = msnip_platform::local_timestamp_parts();
            let wm_text = s.watermark_config.resolved_text(Some((ts.year, ts.month, ts.day)));
            let req = ExportRequest {
                sampler: &s.sampler,
                selection: sel,
                image_scale: s.frame.scale_factor.max(1.0),
                annotations: s.doc.objects(),
                corner_radius_pt: s.corner_radius_pt,
                backdrop_style: s.backdrop_style,
                backdrop_aspect_ratio: BackdropAspectRatio::Auto,
                watermark_style: s.watermark_style,
                watermark_text: &wm_text,
                watermark_opacity: s.watermark_config.opacity,
                watermark_size_scale: s.watermark_config.size_scale,
            };
            let baked = bake_export_image(&req).ok_or_else(|| "选区渲染失败".to_owned())?;
            let png = msnip_render::encode_png_bytes(&baked)
                .ok_or_else(|| "PNG 编码失败".to_owned())?;
            let thumb = msnip_render::make_thumbnail(&baked, 212, 124);
            let thumb_png = msnip_render::encode_png_bytes(&thumb);
            Ok::<_, String>((
                png,
                thumb_png,
                baked.width,
                baked.height,
                baked.scale_factor,
                s.frontmost_app_id.clone(),
            ))
        })?;

        msnip_platform::CaptureHistoryRing::global().record_png(
            png_bytes.clone(),
            thumb_bytes,
            w,
            h,
            scale,
            false,
        );

        let payload = msnip_platform::write_image_smart(
            png_bytes,
            frontmost.as_deref(),
            msnip_platform::ConfigStore::global()
                .snapshot()
                .terminal_paste_adapt_enabled,
            force_include_path,
        )?;
        msnip_render::purge_text_caches();
        let mode_hint = match payload.mode {
            msnip_core::ClipboardProjectionMode::ImageOnly => "图像",
            msnip_core::ClipboardProjectionMode::ImageAndFileUrl => "图像 + 文件",
            msnip_core::ClipboardProjectionMode::TerminalImageAndPath => "图像 + 终端路径",
        };
        Ok(format!("已复制 {w}×{h} px ({mode_hint})"))
    }

    /// Bakes current selection into a floating Desktop Pin window and records into history.
    pub fn bake_and_pin(&self) -> Result<(usize, u64, String), String> {
        let baked = self.read(|s| {
            let sel = s.selection.unwrap_or_else(|| {
                Rect::new(0.0, 0.0, s.frame.width as f64, s.frame.height as f64)
            });
            let ts = msnip_platform::local_timestamp_parts();
            let wm_text = s.watermark_config.resolved_text(Some((ts.year, ts.month, ts.day)));
            let req = ExportRequest {
                sampler: &s.sampler,
                selection: sel,
                image_scale: s.frame.scale_factor.max(1.0),
                annotations: s.doc.objects(),
                corner_radius_pt: s.corner_radius_pt,
                backdrop_style: s.backdrop_style,
                backdrop_aspect_ratio: BackdropAspectRatio::Auto,
                watermark_style: s.watermark_style,
                watermark_text: &wm_text,
                watermark_opacity: s.watermark_config.opacity,
                watermark_size_scale: s.watermark_config.size_scale,
            };
            bake_export_image(&req).ok_or_else(|| "贴图渲染失败".to_owned())
        })?;

        let (w, h, scale) = (baked.width, baked.height, baked.scale_factor);
        if let Some(png) = msnip_render::encode_png_bytes(&baked) {
            let thumb = msnip_render::make_thumbnail(&baked, 212, 124);
            let thumb_png = msnip_render::encode_png_bytes(&thumb);
            msnip_platform::CaptureHistoryRing::global()
                .record_png(png, thumb_png, w, h, scale, false);
        }
        let glow = msnip_platform::ConfigStore::global()
            .snapshot()
            .pin_glow_strength;
        let (slot, rev) =
            crate::pin_pool::PinPoolStore::global().add_pin(baked, format!("贴图 {w}×{h}"), glow);
        msnip_render::purge_text_caches();
        Ok((slot, rev, format!("已贴图 {w}×{h} px")))
    }

    /// Bakes and atomically saves the screenshot into `~/Pictures/MSnip/`.
    pub fn bake_and_quick_save(&self, format: CaptureExportFormat) -> Result<String, String> {
        let (bytes, actual_fmt, w, h) = self.read(|s| {
            let sel = s.selection.unwrap_or_else(|| {
                Rect::new(0.0, 0.0, s.frame.width as f64, s.frame.height as f64)
            });
            let ts = msnip_platform::local_timestamp_parts();
            let wm_text = s.watermark_config.resolved_text(Some((ts.year, ts.month, ts.day)));
            let req = ExportRequest {
                sampler: &s.sampler,
                selection: sel,
                image_scale: s.frame.scale_factor.max(1.0),
                annotations: s.doc.objects(),
                corner_radius_pt: s.corner_radius_pt,
                backdrop_style: s.backdrop_style,
                backdrop_aspect_ratio: BackdropAspectRatio::Auto,
                watermark_style: s.watermark_style,
                watermark_text: &wm_text,
                watermark_opacity: s.watermark_config.opacity,
                watermark_size_scale: s.watermark_config.size_scale,
            };
            bake_and_encode(&req, format, false).ok_or_else(|| "导出编码失败".to_owned())
        })?;

        let dir = msnip_platform::default_save_directory();
        let path = msnip_platform::quick_save_image(
            &bytes,
            &dir,
            actual_fmt,
            w,
            h,
            msnip_core::SaveFilenameTemplate::DEFAULT_TEMPLATE,
        )?;
        msnip_render::purge_text_caches();
        Ok(format!("已保存 {}", path.display()))
    }
}
