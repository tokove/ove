use webview2_com::{
    DocumentTitleChangedEventHandler, HistoryChangedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler, SourceChangedEventHandler,
    take_pwstr,
};
use windows_core::{BOOL, PWSTR};
use wry::WebViewExtWindows as _;

use crate::host::SharedNavState;

/// Tracks native `ICoreWebView2` event registration tokens so every COM callback
/// is cleanly unregistered before disposing a web tab or closing the window.
#[derive(Default)]
pub struct NativeEventSubscriptions {
    navigation_starting: Option<i64>,
    navigation_completed: Option<i64>,
    source_changed: Option<i64>,
    history_changed: Option<i64>,
    document_title_changed: Option<i64>,
}

impl NativeEventSubscriptions {
    /// Attaches `NavigationStarting`, `NavigationCompleted`, `SourceChanged`,
    /// `HistoryChanged`, and `DocumentTitleChanged` directly to `ICoreWebView2`.
    ///
    /// None of these COM callbacks touch GPUI `App` or `Window`: they only mutate
    /// `SharedNavState` (`parking_lot::Mutex` + `AtomicBool`), which the workbench
    /// drains on its 16ms UI tick.
    pub fn attach(raw_webview: &wry::WebView, nav: SharedNavState) -> Self {
        let wv = raw_webview.webview();
        let mut subs = Self::default();

        // Sync initial URL / history / title right away.
        sync_initial_state(&wv, &nav);

        let nav_start = nav.clone();
        let mut token: i64 = 0;
        let start_handler = NavigationStartingEventHandler::create(Box::new(move |_, _| {
            nav_start.on_navigation_starting();
            Ok(())
        }));
        if unsafe { wv.add_NavigationStarting(&start_handler, &mut token) }.is_ok() {
            subs.navigation_starting = Some(token);
        }

        let nav_done = nav.clone();
        let mut token: i64 = 0;
        let done_handler = NavigationCompletedEventHandler::create(Box::new(move |webview, _| {
            nav_done.on_navigation_completed();
            if let Some(wv) = webview {
                sync_source(&wv, &nav_done);
                sync_history(&wv, &nav_done);
            }
            Ok(())
        }));
        if unsafe { wv.add_NavigationCompleted(&done_handler, &mut token) }.is_ok() {
            subs.navigation_completed = Some(token);
        }

        let nav_src = nav.clone();
        let mut token: i64 = 0;
        let src_handler = SourceChangedEventHandler::create(Box::new(move |webview, _| {
            if let Some(wv) = webview {
                sync_source(&wv, &nav_src);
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

        let nav_title = nav;
        let mut token: i64 = 0;
        let title_handler = DocumentTitleChangedEventHandler::create(Box::new(move |webview, _| {
            if let Some(wv) = webview {
                sync_title(&wv, &nav_title);
            }
            Ok(())
        }));
        if unsafe { wv.add_DocumentTitleChanged(&title_handler, &mut token) }.is_ok() {
            subs.document_title_changed = Some(token);
        }

        subs
    }

    /// Unregisters all `ICoreWebView2` COM callbacks prior to closing/dropping the WebView2.
    pub fn detach(&mut self, raw_webview: &wry::WebView) {
        let wv = raw_webview.webview();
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
    }
}

pub fn stop(raw_webview: &wry::WebView) {
    let wv = raw_webview.webview();
    let _ = unsafe { wv.Stop() };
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
    sync_source(wv, nav);
    sync_history(wv, nav);
    sync_title(wv, nav);
}

fn sync_source(
    wv: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    nav: &SharedNavState,
) {
    let mut pwstr = PWSTR::null();
    if unsafe { wv.Source(&mut pwstr) }.is_ok() {
        let url = take_pwstr(pwstr);
        if !url.is_empty() && url != "about:blank" {
            nav.on_source_changed(url);
        }
    }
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
    let mut pwstr = PWSTR::null();
    if unsafe { wv.DocumentTitle(&mut pwstr) }.is_ok() {
        let title = take_pwstr(pwstr);
        nav.on_title_changed(title);
    }
}
