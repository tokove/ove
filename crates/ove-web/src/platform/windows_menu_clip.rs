use std::cell::Cell;

use gpui_kit::{Bounds, Pixels};
use windows::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{
        CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn,
    },
};
use wry::WebViewExtWindows as _;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Clip {
    visible: [i32; 4],
    menu: [i32; 4],
    corner_diameter: i32,
}

#[derive(Default)]
pub(crate) struct MenuClip(Cell<Option<Clip>>);

impl MenuClip {
    pub(crate) fn apply(
        &self,
        view: &wry::WebView,
        document: Bounds<Pixels>,
        mask: Bounds<Pixels>,
        menu: Option<Bounds<Pixels>>,
        scale: f32,
    ) {
        let visible = document.intersect(&mask);
        let device = |p: Pixels| (f32::from(p) * scale).round() as i32;
        let local_rect = |bounds: Bounds<Pixels>| {
            [
                device(bounds.left()) - device(document.left()),
                device(bounds.top()) - device(document.top()),
                device(bounds.right()) - device(document.left()),
                device(bounds.bottom()) - device(document.top()),
            ]
        };
        let mut rect = local_rect(visible);
        let full = [
            0,
            0,
            device(document.size.width),
            device(document.size.height),
        ];
        if visible.right() >= document.right() {
            rect[2] = full[2];
        }
        if visible.bottom() >= document.bottom() {
            rect[3] = full[3];
        }
        let clip = menu
            .filter(|menu| !visible.intersect(menu).is_empty())
            .map(|menu| Clip {
                visible: rect,
                menu: local_rect(menu),
                corner_diameter: (12.0 * scale).round() as i32,
            });

        if self.0.get() == clip {
            return;
        }

        let mut hwnd = HWND::default();
        // SAFETY: The controller and its Wry-owned child window are on the GUI thread.
        if unsafe { view.controller().ParentWindow(&mut hwnd) }.is_err() || hwnd.0.is_null() {
            return;
        }

        let updated = match clip {
            Some(clip) => Self::set_region(hwnd, clip.visible, Some(clip)),
            None if rect != full => Self::set_region(hwnd, rect, None),
            // Restore the unmasked child when the menu is closed or no longer overlaps.
            None => (unsafe { SetWindowRgn(hwnd, None, true) }) != 0,
        };
        if updated {
            self.0.set(clip);
        }
    }

    fn set_region(hwnd: HWND, [left, top, right, bottom]: [i32; 4], clip: Option<Clip>) -> bool {
        // SAFETY: Regions use coordinates local to the verified Wry window. Windows takes
        // ownership of the final region only when SetWindowRgn succeeds.
        unsafe {
            let visible = CreateRectRgn(left, top, right, bottom);
            if visible.is_invalid() {
                return false;
            }
            if let Some(clip) = clip {
                let [left, top, right, bottom] = clip.menu;
                let hole = CreateRoundRectRgn(
                    left,
                    top,
                    right,
                    bottom,
                    clip.corner_diameter,
                    clip.corner_diameter,
                );
                let combined = !hole.is_invalid()
                    && CombineRgn(Some(visible), Some(visible), Some(hole), RGN_DIFF).0 != 0;
                if !hole.is_invalid() {
                    let _ = DeleteObject(hole.into());
                }
                if !combined {
                    let _ = DeleteObject(visible.into());
                    return false;
                }
            }
            if SetWindowRgn(hwnd, Some(visible), true) == 0 {
                let _ = DeleteObject(visible.into());
                return false;
            }
            true
        }
    }
}
