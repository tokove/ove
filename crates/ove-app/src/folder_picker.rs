use std::{rc::Rc, time::Duration};

use gpui_kit::{App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GW_ENABLEDPOPUP, GetClassNameW, GetWindow, IsWindowVisible, IsZoomed, SW_RESTORE,
        ShowWindowAsync,
    },
};

pub(crate) fn restore_default_size(window: &mut Window, cx: &App) -> Option<Rc<()>> {
    let RawWindowHandle::Win32(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    let owner = handle.hwnd.get();
    let guard = Rc::new(());
    let waiting = Rc::downgrade(&guard);
    window
        .spawn(cx, async move |cx| {
            // GPUI creates the modal asynchronously on a separate Windows thread.
            while waiting.strong_count() != 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                if waiting.strong_count() == 0 || restore_visible_dialog(owner) {
                    break;
                }
            }
        })
        .detach();
    Some(guard)
}

fn restore_visible_dialog(owner: isize) -> bool {
    let owner = owner as HWND;
    // SAFETY: Win32 returns the enabled popup owned by the live workbench, if it has one.
    let popup = unsafe { GetWindow(owner, GW_ENABLEDPOPUP) };
    if popup.is_null() || popup == owner {
        return false;
    }

    let mut class = [0u16; 16];
    const DIALOG_CLASS: [u16; 6] = [
        b'#' as u16,
        b'3' as u16,
        b'2' as u16,
        b'7' as u16,
        b'7' as u16,
        b'0' as u16,
    ];
    // SAFETY: The buffer is writable for its reported length; these APIs accept a stale HWND.
    unsafe {
        if IsWindowVisible(popup) == 0 {
            return false;
        }
        let length = GetClassNameW(popup, class.as_mut_ptr(), class.len() as i32);
        if length != DIALOG_CLASS.len() as i32 || class[..DIALOG_CLASS.len()] != DIALOG_CLASS {
            return false;
        }
        // Restore the user's normal size once. Further manual resizing belongs to the user.
        IsZoomed(popup) == 0 || ShowWindowAsync(popup, SW_RESTORE) != 0
    }
}
