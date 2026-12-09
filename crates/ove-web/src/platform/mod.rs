use std::path::PathBuf;

/// Returns a dedicated, writable WebView2 / browser user-data directory under local app data
/// so embedded browser tabs never fail when `ove` is launched from read-only paths.
pub fn webview_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("ove")
        .join("webview2-profile")
}

#[cfg(target_os = "windows")]
pub mod windows_events;

#[cfg(target_os = "windows")]
pub(crate) mod windows_menu_clip;

#[cfg(target_os = "windows")]
pub mod windows {
    use super::webview_data_dir;
    use wry::{WebContext, WebViewBuilder, WebViewBuilderExtWindows};

    /// Creates the Windows WebView2 `WebContext` with a dedicated profile directory.
    pub fn create_web_context() -> WebContext {
        let dir = webview_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        WebContext::new(Some(dir))
    }

    /// Applies Windows-specific WebView2 defaults (warm-paper `#FAF9F5` background & native Ctrl+wheel zoom).
    pub fn configure_builder<'a>(builder: WebViewBuilder<'a>) -> WebViewBuilder<'a> {
        builder
            .with_background_color((0xFA, 0xF9, 0xF5, 0xFF))
            .with_theme(wry::Theme::Light)
            .with_browser_accelerator_keys(true)
            .with_hotkeys_zoom(true)
    }
}

#[cfg(all(
    not(target_os = "windows"),
    any(target_os = "macos", feature = "linux-x11-webview")
))]
pub mod native {
    use super::webview_data_dir;
    use wry::{WebContext, WebViewBuilder};

    pub fn create_web_context() -> WebContext {
        let dir = webview_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        WebContext::new(Some(dir))
    }

    pub fn configure_builder<'a>(builder: WebViewBuilder<'a>) -> WebViewBuilder<'a> {
        builder
            .with_background_color((0xFA, 0xF9, 0xF5, 0xFF))
            .with_hotkeys_zoom(true)
    }
}
