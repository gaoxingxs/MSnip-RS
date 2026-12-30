//! Interactive Desktop Pin annotation session (`"编辑贴图"`).
//!
//! At most one pin is in annotation-edit mode at a time. While active, its pin
//! window expands below the unchanged image box to host the screenshot dual
//! toolbar, and the pin canvas renders live WYSIWYG annotations on top of the
//! unmodified base image. Committing bakes annotations into the pin image and
//! closes the editor; cancelling discards them without touching the pin.

use std::sync::{OnceLock, RwLock};

use crate::capture_session::{CaptureSessionStore, ToolbarUiState};
use crate::pin_pool::PinPoolStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActivePinEdit {
    slot: usize,
    pin_id: u64,
}

pub struct PinEditStore {
    pub session: CaptureSessionStore,
    active: RwLock<Option<ActivePinEdit>>,
}

impl PinEditStore {
    pub fn new() -> Self {
        Self {
            session: CaptureSessionStore::new_idle(),
            active: RwLock::new(None),
        }
    }

    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<PinEditStore> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    pub fn ui_snapshot(&self) -> ToolbarUiState {
        self.session.ui_snapshot()
    }

    pub fn is_editing(&self) -> bool {
        self.active
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub fn editing_slot(&self) -> Option<usize> {
        self.active
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|a| a.slot)
    }

    /// Checks whether `pin_id` is the pin currently being edited without
    /// touching `PinPoolStore` locks or cloning a `PinItem`. Safe to call while
    /// holding a pool lock guard.
    pub fn is_editing_pin(&self, pin_id: u64) -> bool {
        self.active
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|a| a.pin_id == pin_id)
    }

    /// Checks edit state against a specific pool by unique pin id so slot
    /// indices from different `PinPoolStore` instances never alias each other.
    /// Never call while holding a `pool` lock guard.
    pub fn is_editing_slot_in(&self, pool: &PinPoolStore, slot: usize) -> bool {
        let active = {
            let guard = self.active.read().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(a) if a.slot == slot => *a,
                _ => return false,
            }
        };
        pool.slot_item(slot)
            .is_some_and(|item| item.id == active.pin_id)
    }

    pub fn is_editing_slot(&self, slot: usize) -> bool {
        self.is_editing_slot_in(PinPoolStore::global(), slot)
    }

    /// Clears `active` and releases session pixels ONLY when `active` still
    /// matches `(slot, pin_id)`. Returns `true` when it cleared. Never holds
    /// `active` while touching the session lock.
    fn clear_matching(&self, slot: usize, pin_id: u64) -> bool {
        let cleared = {
            let mut guard = self.active.write().unwrap_or_else(|e| e.into_inner());
            if guard.is_some_and(|a| a.slot == slot && a.pin_id == pin_id) {
                *guard = None;
                true
            } else {
                false
            }
        };
        if cleared {
            self.session.release_pin_edit();
        }
        cleared
    }

    /// Starts annotation editing on `slot` in `pool`. If another pin is being
    /// edited, its uncommitted draft is discarded first.
    pub fn start_on(&self, pool: &PinPoolStore, slot: usize) -> Option<ToolbarUiState> {
        let item = pool.slot_item(slot)?;
        if item.ghost_mode {
            return None;
        }
        let already_editing = self
            .active
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|a| a.slot == slot && a.pin_id == item.id);
        if already_editing {
            return Some(self.session.ui_snapshot());
        }
        self.active
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .replace(ActivePinEdit {
                slot,
                pin_id: item.id,
            });
        let snap = self.session.reset_for_pin_edit(&item.image);
        Some(snap)
    }

    pub fn start(&self, slot: usize) -> Option<ToolbarUiState> {
        self.start_on(PinPoolStore::global(), slot)
    }

    /// Applies the current annotations onto the pinned image in `pool` and exits edit mode.
    /// A bake failure keeps the edit session (and user annotations) alive so the
    /// user can retry; once the target pin is gone, the session is cleaned up.
    pub fn commit_on(&self, pool: &PinPoolStore) -> Result<(u64, String), String> {
        let active = self
            .active
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .copied();
        let Some(active) = active else {
            return Err("当前没有正在编辑的贴图".to_owned());
        };
        // Bake before touching `active` so rendering errors never discard edits.
        let baked = self
            .session
            .bake_pin_edit_image()
            .ok_or_else(|| "贴图标注渲染失败，请重试".to_owned())?;
        let (w, h) = (baked.width, baked.height);
        let rev = pool.replace_slot_image(active.slot, baked, active.pin_id);
        msnip_render::purge_text_caches();
        self.clear_matching(active.slot, active.pin_id);
        if rev == 0 {
            return Err("贴图已关闭，标注未应用".to_owned());
        }
        Ok((rev, format!("已更新贴图标注 {w}×{h} px")))
    }

    pub fn commit(&self) -> Result<(u64, String), String> {
        self.commit_on(PinPoolStore::global())
    }

    /// Discards uncommitted annotations and exits edit mode. Returns `true` if
    /// an edit session was actually active.
    pub fn cancel(&self) -> bool {
        let had = self
            .active
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .is_some();
        // Always release session pixels/document; also cleans any orphaned draft.
        self.session.release_pin_edit();
        had
    }

    pub fn cancel_for_slot_in(&self, pool: &PinPoolStore, slot: usize) {
        let pin_id = self
            .active
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|a| a.slot == slot)
            .map(|a| a.pin_id);
        let Some(pin_id) = pin_id else {
            return;
        };
        if pool.slot_item(slot).is_some_and(|item| item.id == pin_id) {
            self.clear_matching(slot, pin_id);
        }
    }

    pub fn cancel_for_slot(&self, slot: usize) {
        self.cancel_for_slot_in(PinPoolStore::global(), slot);
    }

    /// Copies the live annotated pin to the clipboard without leaving edit mode.
    pub fn copy_annotated(&self) -> Result<String, String> {
        let image = self
            .session
            .bake_pin_edit_image()
            .ok_or_else(|| "贴图标注渲染失败".to_owned())?;
        let png =
            msnip_render::encode_png_bytes(&image).ok_or_else(|| "PNG 编码失败".to_owned())?;
        msnip_platform::write_image_smart(png, None, true, false)?;
        Ok(format!("已复制标注贴图 {}×{}", image.width, image.height))
    }
}

impl Default for PinEditStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Serializes unit tests that share `PinPoolStore::global()` and
/// `PinEditStore::global()`.
#[cfg(test)]
pub(crate) static GLOBAL_EDIT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use msnip_core::{Annotation, AnnotationPayload, Point, Rect, Rgba, ToolKind};

    fn pixel(img: &msnip_render::RgbaImage, x: usize, y: usize) -> [u8; 4] {
        let o = (y * img.width + x) * 4;
        [
            img.rgba[o],
            img.rgba[o + 1],
            img.rgba[o + 2],
            img.rgba[o + 3],
        ]
    }

    fn assert_session_released(editor: &PinEditStore) {
        editor.session.read(|s| {
            assert_eq!(
                (
                    s.desktop.screens[0].frame.width,
                    s.desktop.screens[0].frame.height
                ),
                (1, 1),
                "idle pin editor must release full-size RGBA pixels"
            );
            assert!(s.doc.is_empty(), "idle pin editor must clear annotations");
            assert!(s.draft.is_none(), "idle pin editor must clear draft");
            assert!(s.selection.is_none());
        });
    }

    #[test]
    fn pin_edit_commit_bakes_and_cancel_discards_and_close_cleans() {
        let pool = PinPoolStore::test_pool();
        let editor = PinEditStore::new();
        assert_session_released(&editor);
        let base = msnip_render::RgbaImage {
            width: 240,
            height: 160,
            scale_factor: 1.0,
            rgba: (0..240 * 160).flat_map(|_| [30u8, 60, 120, 255]).collect(),
        };
        let (slot, _) = pool.add_pin(base, "edit-test".into(), 0.4);
        let orig_px = pixel(&pool.slot_item(slot).unwrap().image, 50, 30);
        assert_eq!(orig_px, [30, 60, 120, 255]);

        // Start edit must expand window bounds but keep image canvas box unchanged.
        let snap = editor.start_on(&pool, slot).expect("start edit");
        assert_eq!(snap.active_tool, Some(ToolKind::Rect));
        assert!(snap.selection_active);
        // Local pool slot_summary checks global editor (not active on `editor`), so
        // `is_editing_slot_in` is the source of truth for local store instances.
        assert!(editor.is_editing_slot_in(&pool, slot));

        // Commit a red rect stroke and verify pin image pixels changed on stroke only.
        editor.session.write(|s| {
            s.style.color = Rgba::new(255, 0, 0, 255);
            s.style.line_width = 6.0;
            s.doc.append(Annotation::new(
                AnnotationPayload::Rect(Rect::new(30.0, 30.0, 80.0, 60.0)),
                s.style,
            ));
        });
        let (_rev, msg) = editor.commit_on(&pool).expect("commit");
        assert!(msg.contains("已更新贴图标注"));
        assert!(!editor.is_editing_slot_in(&pool, slot));
        assert_session_released(&editor);
        let committed = pool.slot_item(slot).unwrap().image;
        let edge_px = pixel(&committed, 50, 30);
        let center_px = pixel(&committed, 70, 60);
        assert_ne!(edge_px, orig_px, "stroke border must change pixels");
        assert_eq!(center_px, orig_px, "interior must keep base pixels");

        // Second edit then cancel leaves committed image untouched.
        editor.start_on(&pool, slot).expect("restart edit");
        editor.session.write(|s| {
            s.doc.append(Annotation::new(
                AnnotationPayload::Arrow {
                    from: Point::new(10.0, 120.0),
                    to: Point::new(180.0, 130.0),
                },
                s.style,
            ));
        });
        assert!(editor.cancel());
        assert!(!editor.is_editing());
        assert_session_released(&editor);
        assert_eq!(
            pixel(&pool.slot_item(slot).unwrap().image, 60, 123),
            pixel(&committed, 60, 123)
        );

        // Third edit, then close slot -> pool-level cleanup path (tested via cancel_for_slot_in).
        editor.start_on(&pool, slot).expect("third edit");
        editor.session.write(|s| {
            s.draft = Some(Annotation::new(
                AnnotationPayload::Rect(Rect::new(5.0, 5.0, 40.0, 40.0)),
                s.style,
            ));
        });
        editor.cancel_for_slot_in(&pool, slot);
        assert_eq!(editor.editing_slot(), None);
        assert_session_released(&editor);
    }

    #[test]
    fn stale_pin_id_on_same_slot_does_not_clear_new_session() {
        let pool = PinPoolStore::test_pool();
        let editor = PinEditStore::new();
        let (slot, _) = pool.add_pin(
            msnip_render::RgbaImage {
                width: 120,
                height: 80,
                scale_factor: 1.0,
                rgba: vec![10u8; 120 * 80 * 4],
            },
            "pin-a".into(),
            0.4,
        );
        editor.start_on(&pool, slot).expect("start A");
        let pin_a_id = pool.slot_item(slot).unwrap().id;

        // Reuse the exact same slot for a new pin B and start editing B.
        pool.drop_slot_without_editor_notify(slot);
        pool.add_pin(
            msnip_render::RgbaImage {
                width: 200,
                height: 100,
                scale_factor: 1.0,
                rgba: vec![20u8; 200 * 100 * 4],
            },
            "pin-b".into(),
            0.4,
        );
        editor
            .start_on(&pool, slot)
            .expect("start B on reused slot");
        let pin_b_id = pool.slot_item(slot).unwrap().id;
        assert_ne!(pin_a_id, pin_b_id);
        assert!(editor.is_editing_pin(pin_b_id));

        // A late cancel/commit cleanup from A must not clear B or release B's pixels.
        assert!(!editor.clear_matching(slot, pin_a_id));
        assert!(editor.is_editing_pin(pin_b_id));
        assert_eq!(
            editor.session.read(|s| s.desktop.screens[0].frame.width),
            200,
            "session must remain B's image, not be released to idle"
        );

        // Matching cleanup for B still works and releases session.
        assert!(editor.clear_matching(slot, pin_b_id));
        assert!(!editor.is_editing());
        assert_session_released(&editor);
    }

    #[test]
    fn commit_on_vanished_target_cleans_session_instead_of_leaving_dangling_active() {
        let pool = PinPoolStore::test_pool();
        let editor = PinEditStore::new();
        let (slot, _) = pool.add_pin(
            msnip_render::RgbaImage {
                width: 120,
                height: 80,
                scale_factor: 1.0,
                rgba: vec![200u8; 120 * 80 * 4],
            },
            "vanish-test".into(),
            0.4,
        );
        editor.start_on(&pool, slot).expect("start edit");
        editor.session.write(|s| {
            s.doc.append(Annotation::new(
                AnnotationPayload::Rect(Rect::new(10.0, 10.0, 50.0, 30.0)),
                s.style,
            ));
        });
        pool.drop_slot_without_editor_notify(slot);
        let err = editor.commit_on(&pool).expect_err("commit must fail");
        assert!(err.contains("贴图已关闭"));
        assert!(!editor.is_editing());
        assert_eq!(editor.editing_slot(), None);
        assert_session_released(&editor);
    }

    #[test]
    fn global_pool_edit_expands_window_and_close_slot_cleans_editor() {
        let _serial = super::GLOBAL_EDIT_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let pool = PinPoolStore::global();
        let editor = PinEditStore::global();
        // Ensure clean slate in case a prior test left global editor state.
        editor.cancel();
        let img = msnip_render::RgbaImage {
            width: 200,
            height: 140,
            scale_factor: 1.0,
            rgba: (0..200 * 140).flat_map(|_| [90u8, 100, 110, 255]).collect(),
        };
        let (slot, _) = pool.add_pin(img, "global-edit-test".into(), 0.4);
        let s0 = pool.slot_summary(slot);
        assert!(!s0.editing && s0.toolbar_below);

        editor.start_on(pool, slot).expect("global start");
        assert!(editor.is_editing_slot(slot));
        let s1 = pool.slot_summary(slot);
        assert!(s1.editing);
        assert!(s1.width_pt >= s0.width_pt);
        if s1.toolbar_below {
            assert!(s1.height_pt > s1.canvas_h_pt);
        }

        pool.close_slot(slot);
        assert!(!editor.is_editing_slot(slot));
        assert_eq!(editor.editing_slot(), None);
    }

    #[test]
    fn pin_toolbar_card_size_tracks_subbar_and_undo() {
        let mut st = PinEditStore::new().ui_snapshot();
        st.active_tool = Some(ToolKind::Rect);
        let (w1, h1) = crate::toolbar::pin_toolbar_card_size(&st);
        st.active_tool = None;
        st.can_undo = false;
        let (w2, h2) = crate::toolbar::pin_toolbar_card_size(&st);
        assert!(h1 > h2, "subbar increases card height: {h1} vs {h2}");
        assert!(w1 >= w2);
    }
}
