use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_ERROR_STATUS;
use webview2_com::{
    DocumentTitleChangedEventHandler, FocusChangedEventHandler, HistoryChangedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, SourceChangedEventHandler, ZoomFactorChangedEventHandler,
    take_pwstr,
};
use windows_core::{BOOL, PWSTR};
use wry::WebViewExtWindows as _;

use crate::host::{SharedNavState, web_error_status_label};

/// Tracks native `ICoreWebView2` event registration tokens so every COM callback
/// is cleanly unregistered before disposing a web tab or closing the window.
#[derive(Default)]
pub struct NativeEventSubscriptions {
    navigation_starting: Option<i64>,
    navigation_completed: Option<i64>,
    source_changed: Option<i64>,
    history_changed: Option<i64>,
    document_title_changed: Option<i64>,
    new_window_requested: Option<i64>,
    zoom_factor_changed: Option<i64>,
    got_focus: Option<i64>,
}

impl NativeEventSubscriptions {
    /// Attaches `NavigationStarting`, `NavigationCompleted`, `SourceChanged`,
    /// `HistoryChanged`, `DocumentTitleChanged`, and `NewWindowRequested` directly
    /// to `ICoreWebView2`.
    ///
    /// None of these COM callbacks touch GPUI `App` or `Window`: they only mutate
    /// `SharedNavState` (`parking_lot::Mutex` + `AtomicBool`), which the workbench
    /// drains on its 16ms UI tick.
    pub fn attach(raw_webview: &wry::WebView, nav: SharedNavState) -> Self {
        let wv = raw_webview.webview();
        let controller = raw_webview.controller();
        let mut subs = Self::default();

        // Keep DevTools and native Ctrl+wheel/hotkey zoom enabled even in Release builds.
        if let Ok(settings) = unsafe { wv.Settings() } {
            let _ = unsafe { settings.SetAreDevToolsEnabled(true) };
            let _ = unsafe { settings.SetIsZoomControlEnabled(true) };
        }

        // Ensure every newly created tab starts at its own desired zoom factor (1.0 / 100%)
        // instead of inheriting another tab's host zoom from the shared WebView2 profile.
        let _ = unsafe { controller.SetZoomFactor(nav.desired_zoom_factor()) };

        let nav_focus = nav.clone();
        let focus_handler = FocusChangedEventHandler::create(Box::new(move |_, _| {
            nav_focus.on_native_focus();
            Ok(())
        }));
        let mut token = 0;
        if unsafe { controller.add_GotFocus(&focus_handler, &mut token) }.is_ok() {
            subs.got_focus = Some(token);
        }

        // Sync initial URL / history / title right away.
        sync_initial_state(&wv, &nav);

        let nav_start = nav.clone();
        let mut token: i64 = 0;
        let start_handler = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            let nav_id = args.and_then(|a| {
                let mut id: u64 = 0;
                unsafe { a.NavigationId(&mut id) }.ok().map(|()| id)
            });
            nav_start.on_navigation_starting_with_id(nav_id);
            Ok(())
        }));
        if unsafe { wv.add_NavigationStarting(&start_handler, &mut token) }.is_ok() {
            subs.navigation_starting = Some(token);
        }

        let nav_done = nav.clone();
        let ctrl_done = controller.clone();
        let mut token: i64 = 0;
        let done_handler =
            NavigationCompletedEventHandler::create(Box::new(move |webview, args| {
                let mut nav_id = None;
                let mut succeeded = true;
                let mut err_label = None;
                if let Some(a) = args {
                    let mut id: u64 = 0;
                    if unsafe { a.NavigationId(&mut id) }.is_ok() {
                        nav_id = Some(id);
                    }
                    let mut is_ok = BOOL(1);
                    if unsafe { a.IsSuccess(&mut is_ok) }.is_ok() && !is_ok.as_bool() {
                        succeeded = false;
                        let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                        if unsafe { a.WebErrorStatus(&mut status) }.is_ok() {
                            err_label = web_error_status_label(status.0);
                        } else {
                            err_label = Some("Load failed");
                        }
                    }
                }
                let final_url = webview.as_ref().and_then(read_source);
                let doc_title = webview.as_ref().and_then(read_title);
                let applied = nav_done.on_navigation_completed_with_url(
                    nav_id, succeeded, err_label, final_url, doc_title,
                );
                if applied {
                    reapply_tab_zoom_if_drifted(&ctrl_done, &nav_done);
                    if let Some(wv) = webview {
                        sync_history(&wv, &nav_done);
                    }
                }
                Ok(())
            }));
        if unsafe { wv.add_NavigationCompleted(&done_handler, &mut token) }.is_ok() {
            subs.navigation_completed = Some(token);
        }

        let nav_src = nav.clone();
        let ctrl_src = controller.clone();
        let mut token: i64 = 0;
        let src_handler = SourceChangedEventHandler::create(Box::new(move |webview, args| {
            reapply_tab_zoom_if_drifted(&ctrl_src, &nav_src);
            let mut is_new_document = true;
            if let Some(a) = args {
                let mut flag = BOOL(1);
                if unsafe { a.IsNewDocument(&mut flag) }.is_ok() {
                    is_new_document = flag.as_bool();
                }
            }
            if let Some(wv) = webview
                && let Some(url) = read_source(&wv)
            {
                nav_src.on_source_changed_with_kind(url, is_new_document);
            }
            Ok(())
        }));
        if unsafe { wv.add_SourceChanged(&src_handler, &mut token) }.is_ok() {
            subs.source_changed = Some(token);
        }

        let nav_hist = nav.clone();
        let mut token: i64 = 0;
        let hist_handler = HistoryChangedEventHandler::create(Box::new(move |webview, _| {
            if let Some(wv) = webview {
                sync_history(&wv, &nav_hist);
            }
            Ok(())
        }));
        if unsafe { wv.add_HistoryChanged(&hist_handler, &mut token) }.is_ok() {
            subs.history_changed = Some(token);
        }

        let nav_title = nav.clone();
        let mut token: i64 = 0;
        let title_handler =
            DocumentTitleChangedEventHandler::create(Box::new(move |webview, _| {
                if let Some(wv) = webview {
                    sync_title(&wv, &nav_title);
                }
                Ok(())
            }));
        if unsafe { wv.add_DocumentTitleChanged(&title_handler, &mut token) }.is_ok() {
            subs.document_title_changed = Some(token);
        }

        let nav_new_win = nav.clone();
        let mut token: i64 = 0;
        let new_win_handler = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
            if let Some(a) = args {
                let mut pwstr = PWSTR::null();
                if unsafe { a.Uri(&mut pwstr) }.is_ok() {
                    let uri = take_pwstr(pwstr);
                    if !uri.is_empty() && uri != "about:blank" {
                        let _ = unsafe { a.SetHandled(true) };
                        nav_new_win.push_new_window(uri);
                    }
                }
            }
            Ok(())
        }));
        if unsafe { wv.add_NewWindowRequested(&new_win_handler, &mut token) }.is_ok() {
            subs.new_window_requested = Some(token);
        }

        let nav_zoom = nav;
        let mut token: i64 = 0;
        let zoom_handler = ZoomFactorChangedEventHandler::create(Box::new(move |ctrl, _| {
            if let Some(c) = ctrl {
                sync_zoom_factor(&c, &nav_zoom);
            }
            Ok(())
        }));
        if unsafe { controller.add_ZoomFactorChanged(&zoom_handler, &mut token) }.is_ok() {
            subs.zoom_factor_changed = Some(token);
        }

        subs
    }

    /// Unregisters all `ICoreWebView2` / `ICoreWebView2Controller` COM callbacks prior to closing/dropping the WebView2.
    pub fn detach(&mut self, raw_webview: &wry::WebView) {
        let wv = raw_webview.webview();
        let controller = raw_webview.controller();
        if let Some(tok) = self.navigation_starting.take() {
            let _ = unsafe { wv.remove_NavigationStarting(tok) };
        }
        if let Some(tok) = self.navigation_completed.take() {
            let _ = unsafe { wv.remove_NavigationCompleted(tok) };
        }
        if let Some(tok) = self.source_changed.take() {
            let _ = unsafe { wv.remove_SourceChanged(tok) };
        }
        if let Some(tok) = self.history_changed.take() {
            let _ = unsafe { wv.remove_HistoryChanged(tok) };
        }
        if let Some(tok) = self.document_title_changed.take() {
            let _ = unsafe { wv.remove_DocumentTitleChanged(tok) };
        }
        if let Some(tok) = self.new_window_requested.take() {
            let _ = unsafe { wv.remove_NewWindowRequested(tok) };
        }
        if let Some(tok) = self.zoom_factor_changed.take() {
            let _ = unsafe { controller.remove_ZoomFactorChanged(tok) };
        }
        if let Some(tok) = self.got_focus.take() {
            let _ = unsafe { controller.remove_GotFocus(tok) };
        }
    }
}

pub fn stop(raw_webview: &wry::WebView) {
    let wv = raw_webview.webview();
    let _ = unsafe { wv.Stop() };
}

pub fn open_devtools(raw_webview: &wry::WebView) {
    let wv = raw_webview.webview();
    if let Ok(settings) = unsafe { wv.Settings() } {
        let _ = unsafe { settings.SetAreDevToolsEnabled(true) };
    }
    let _ = unsafe { wv.OpenDevToolsWindow() };
}

pub fn go_back(raw_webview: &wry::WebView) -> bool {
    let wv = raw_webview.webview();
    unsafe { wv.GoBack() }.is_ok()
}

pub fn go_forward(raw_webview: &wry::WebView) -> bool {
    let wv = raw_webview.webview();
    unsafe { wv.GoForward() }.is_ok()
}

pub fn reload(raw_webview: &wry::WebView) -> bool {
    let wv = raw_webview.webview();
    unsafe { wv.Reload() }.is_ok()
}

fn sync_initial_state(
    wv: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    nav: &SharedNavState,
) {
    if let Some(url) = read_source(wv) {
        nav.on_source_changed_with_kind(url, true);
    }
    sync_history(wv, nav);
    sync_title(wv, nav);
}

fn reapply_tab_zoom_if_drifted(
    controller: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller,
    nav: &SharedNavState,
) {
    let desired = nav.desired_zoom_factor();
    let mut actual: f64 = 1.0;
    if unsafe { controller.ZoomFactor(&mut actual) }.is_ok() && (actual - desired).abs() > 0.005 {
        let _ = unsafe { controller.SetZoomFactor(desired) };
    }
}

fn sync_zoom_factor(
    controller: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller,
    nav: &SharedNavState,
) {
    let mut factor: f64 = 1.0;
    if unsafe { controller.ZoomFactor(&mut factor) }.is_ok()
        && let Some(restore) = nav.on_zoom_factor_changed(factor)
    {
        let _ = unsafe { controller.SetZoomFactor(restore) };
    }
}

fn read_source(
    wv: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
) -> Option<String> {
    let mut pwstr = PWSTR::null();
    if unsafe { wv.Source(&mut pwstr) }.is_ok() {
        let url = take_pwstr(pwstr);
        if !url.is_empty() && url != "about:blank" {
            return Some(url);
        }
    }
    None
}

fn read_title(wv: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2) -> Option<String> {
    let mut pwstr = PWSTR::null();
    if unsafe { wv.DocumentTitle(&mut pwstr) }.is_ok() {
        let title = take_pwstr(pwstr);
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn sync_history(
    wv: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    nav: &SharedNavState,
) {
    let mut can_back = BOOL(0);
    let mut can_fwd = BOOL(0);
    let _ = unsafe { wv.CanGoBack(&mut can_back) };
    let _ = unsafe { wv.CanGoForward(&mut can_fwd) };
    nav.on_history_changed(can_back.as_bool(), can_fwd.as_bool());
}

fn sync_title(
    wv: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    nav: &SharedNavState,
) {
    if let Some(title) = read_title(wv) {
        nav.on_title_changed(title);
    }
}
