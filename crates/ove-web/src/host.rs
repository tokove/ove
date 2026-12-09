use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::*;
use parking_lot::Mutex;

#[cfg(any(
    target_os = "windows",
    target_os = "macos",
    feature = "linux-x11-webview"
))]
use gpui_webview::WebView;

#[cfg(target_os = "windows")]
use crate::lifecycle::InitResolution;
use crate::lifecycle::WebLifecycleCoordinator;

/// A committed web navigation emitted once per completed load (after any HTTP redirects)
/// or same-document SPA route transition, carrying the final full URL and current title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedNavigation {
    pub url: String,
    pub title: Option<String>,
}

/// Latest navigation metadata synchronized from the embedded browser engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebNavSnapshot {
    pub current_url: String,
    pub document_title: Option<String>,
    pub initialized: bool,
    pub is_loading: bool,
    pub init_error: Option<String>,
    pub last_nav_error: Option<String>,
    pub zoom_percent: u16,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

const ZOOM_MIN_PERCENT: u16 = 25;
const ZOOM_MAX_PERCENT: u16 = 500;
const ZOOM_STEPS: &[u16] = &[
    25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
];

/// Converts a raw WebView2 `ZoomFactor` (`1.0` == `100%`) into a rounded, clamped percentage.
pub fn zoom_factor_to_percent(factor: f64) -> Option<u16> {
    if !factor.is_finite() || factor <= 0.0 {
        return None;
    }
    let pct = (factor * 100.0).round();
    Some((pct as u16).clamp(ZOOM_MIN_PERCENT, ZOOM_MAX_PERCENT))
}

/// Computes the next Chromium-style zoom stop (`delta > 0` zooms in, `delta < 0` zooms out).
pub fn next_zoom_percent(current: u16, delta: i8) -> u16 {
    if delta > 0 {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|&step| step > current)
            .unwrap_or(*ZOOM_STEPS.last().unwrap_or(&ZOOM_MAX_PERCENT))
    } else if delta < 0 {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&step| step < current)
            .unwrap_or(*ZOOM_STEPS.first().unwrap_or(&ZOOM_MIN_PERCENT))
    } else {
        current.clamp(ZOOM_MIN_PERCENT, ZOOM_MAX_PERCENT)
    }
}

/// Maps Windows `COREWEBVIEW2_WEB_ERROR_STATUS` raw integer codes to a concise user-facing label.
/// Returns `None` for `OPERATION_CANCELED` (14) so user-initiated stops or redirects never flash an error.
pub fn web_error_status_label(code: i32) -> Option<&'static str> {
    match code {
        14 => None,
        1..=5 => Some("Certificate error"),
        6 => Some("Server unreachable"),
        7 => Some("Timed out"),
        8 => Some("Invalid response"),
        9 => Some("Connection aborted"),
        10 => Some("Connection reset"),
        11 => Some("Offline"),
        12 => Some("Cannot connect"),
        13 => Some("Host not found"),
        15 => Some("Redirect failed"),
        17 | 18 => Some("Auth required"),
        _ => Some("Load failed"),
    }
}

struct SharedNavInner {
    snapshot: WebNavSnapshot,
    active_navigation_id: Option<u64>,
    superseded_up_to: Option<u64>,
    tab_zoom_factor: f64,
    preserve_zoom_during_nav: bool,
}

/// Thread-safe, dirty-flagged navigation state updated directly by native browser
/// callbacks without ever borrowing GPUI `App` or `Window`.
#[derive(Clone)]
pub(crate) struct SharedNavState {
    inner: Arc<Mutex<SharedNavInner>>,
    pending_new_windows: Arc<Mutex<Vec<String>>>,
    pending_completed_navs: Arc<Mutex<Vec<CompletedNavigation>>>,
    dirty: Arc<AtomicBool>,
    #[cfg(target_os = "windows")]
    native_focus: Arc<AtomicBool>,
}

#[cfg_attr(
    not(any(
        target_os = "windows",
        target_os = "macos",
        feature = "linux-x11-webview"
    )),
    allow(dead_code)
)]
impl SharedNavState {
    pub fn new(initial_url: String) -> Self {
        Self {
            inner: Arc::new(Mutex::new(SharedNavInner {
                snapshot: WebNavSnapshot {
                    current_url: initial_url,
                    document_title: None,
                    initialized: false,
                    is_loading: false,
                    init_error: None,
                    last_nav_error: None,
                    zoom_percent: 100,
                    can_go_back: false,
                    can_go_forward: false,
                },
                active_navigation_id: None,
                superseded_up_to: None,
                tab_zoom_factor: 1.0,
                preserve_zoom_during_nav: false,
            })),
            pending_new_windows: Arc::new(Mutex::new(Vec::new())),
            pending_completed_navs: Arc::new(Mutex::new(Vec::new())),
            dirty: Arc::new(AtomicBool::new(false)),
            #[cfg(target_os = "windows")]
            native_focus: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn take_completed_navigations(&self) -> Vec<CompletedNavigation> {
        let mut guard = self.pending_completed_navs.lock();
        std::mem::take(&mut *guard)
    }

    #[cfg(not(target_os = "windows"))]
    pub fn record_completed_navigation(&self, url: String, title: Option<String>) {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        self.pending_completed_navs
            .lock()
            .push(CompletedNavigation { url, title });
        self.mark_dirty();
    }

    pub fn snapshot(&self) -> WebNavSnapshot {
        self.inner.lock().snapshot.clone()
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn on_native_focus(&self) {
        self.native_focus.store(true, Ordering::Release);
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    pub fn set_current_url(&self, url: String) {
        let mut guard = self.inner.lock();
        if guard.snapshot.current_url != url {
            guard.snapshot.current_url = url;
            drop(guard);
            self.mark_dirty();
        }
    }

    /// Marks an explicit navigation/reload request before WebView2 assigns the new `NavigationId`,
    /// superseding any previous in-flight `NavigationId` so its canceled completion cannot
    /// prematurely clear the new page's loading indicator.
    pub fn on_navigation_requested(&self) {
        let mut guard = self.inner.lock();
        if let Some(prev) = guard.active_navigation_id.take() {
            guard.superseded_up_to = Some(
                guard
                    .superseded_up_to
                    .map_or(prev, |existing| existing.max(prev)),
            );
        }
        guard.preserve_zoom_during_nav = true;
        guard.snapshot.is_loading = true;
        guard.snapshot.init_error = None;
        guard.snapshot.last_nav_error = None;
        drop(guard);
        self.mark_dirty();
    }

    /// Records the native `NavigationStarting` callback and binds its `NavigationId` as active.
    pub fn on_navigation_starting_with_id(&self, nav_id: Option<u64>) {
        let mut guard = self.inner.lock();
        if let Some(id) = nav_id {
            if let Some(prev) = guard.active_navigation_id
                && prev != id
            {
                guard.superseded_up_to = Some(
                    guard
                        .superseded_up_to
                        .map_or(prev, |existing| existing.max(prev)),
                );
            }
            guard.active_navigation_id = Some(id);
            if guard.superseded_up_to.is_some_and(|old| id > old) {
                guard.superseded_up_to = None;
            }
        }
        guard.preserve_zoom_during_nav = true;
        guard.snapshot.is_loading = true;
        guard.snapshot.init_error = None;
        guard.snapshot.last_nav_error = None;
        drop(guard);
        self.mark_dirty();
    }

    #[cfg(test)]
    pub fn on_navigation_starting(&self) {
        self.on_navigation_starting_with_id(None);
    }

    #[cfg(test)]
    pub fn on_navigation_completed(&self) {
        let _ = self.on_navigation_completed_with_id(None, true, None);
    }

    #[cfg(test)]
    pub fn on_navigation_completed_with_result(&self, success: bool, error_label: Option<&str>) {
        let _ = self.on_navigation_completed_with_id(None, success, error_label);
    }

    /// Processes `NavigationCompleted`, ignoring stale completions from superseded navigations.
    /// Returns `true` if this completion belonged to the active navigation and updated state.
    #[cfg(test)]
    pub fn on_navigation_completed_with_id(
        &self,
        nav_id: Option<u64>,
        success: bool,
        error_label: Option<&str>,
    ) -> bool {
        self.on_navigation_completed_with_url(nav_id, success, error_label, None, None)
    }

    /// Processes `NavigationCompleted` together with the post-redirect final URL and document
    /// title, emitting exactly one [`CompletedNavigation`] per committed load so redirects within
    /// the same navigation never produce duplicate history entries.
    pub fn on_navigation_completed_with_url(
        &self,
        nav_id: Option<u64>,
        success: bool,
        error_label: Option<&str>,
        final_url: Option<String>,
        document_title: Option<String>,
    ) -> bool {
        let mut guard = self.inner.lock();
        if let Some(finished_id) = nav_id {
            if let Some(active_id) = guard.active_navigation_id {
                if finished_id != active_id {
                    return false;
                }
            } else if let Some(max_old) = guard.superseded_up_to
                && finished_id <= max_old
            {
                return false;
            }
        }

        guard.active_navigation_id = None;
        guard.superseded_up_to = None;
        guard.preserve_zoom_during_nav = false;

        let mut url_changed = false;
        if let Some(url) = final_url
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty() && u != "about:blank")
            && guard.snapshot.current_url != url
        {
            guard.snapshot.current_url = url;
            url_changed = true;
        }
        let clean_title = document_title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        let mut title_changed = false;
        if let Some(t) = clean_title {
            if guard.snapshot.document_title.as_deref() != Some(t.as_str()) {
                guard.snapshot.document_title = Some(t);
                title_changed = true;
            }
        } else if url_changed && guard.snapshot.document_title.is_some() {
            guard.snapshot.document_title = None;
            title_changed = true;
        }

        let next_error = if success {
            None
        } else {
            error_label.map(ToString::to_string)
        };
        let changed = guard.snapshot.is_loading
            || guard.snapshot.last_nav_error != next_error
            || url_changed
            || title_changed;
        guard.snapshot.is_loading = false;
        if success || error_label.is_some() {
            guard.snapshot.last_nav_error = next_error;
        }
        let completed = if success {
            let url = guard.snapshot.current_url.clone();
            if url.starts_with("http://") || url.starts_with("https://") {
                Some(CompletedNavigation {
                    url,
                    title: guard.snapshot.document_title.clone(),
                })
            } else {
                None
            }
        } else {
            None
        };
        drop(guard);
        if let Some(nav) = completed {
            self.pending_completed_navs.lock().push(nav);
            self.mark_dirty();
        } else if changed {
            self.mark_dirty();
        }
        true
    }

    pub fn on_navigation_stopped(&self) {
        let mut guard = self.inner.lock();
        if let Some(prev) = guard.active_navigation_id.take() {
            guard.superseded_up_to = Some(
                guard
                    .superseded_up_to
                    .map_or(prev, |existing| existing.max(prev)),
            );
        }
        let changed = guard.snapshot.is_loading || guard.snapshot.last_nav_error.is_some();
        guard.snapshot.is_loading = false;
        guard.snapshot.last_nav_error = None;
        drop(guard);
        if changed {
            self.mark_dirty();
        }
    }

    #[allow(dead_code)]
    pub fn desired_zoom_factor(&self) -> f64 {
        self.inner.lock().tab_zoom_factor
    }

    pub fn set_zoom_percent(&self, percent: u16) {
        let clamped = percent.clamp(ZOOM_MIN_PERCENT, ZOOM_MAX_PERCENT);
        let factor = f64::from(clamped) / 100.0;
        let mut guard = self.inner.lock();
        guard.tab_zoom_factor = factor;
        if guard.snapshot.zoom_percent != clamped {
            guard.snapshot.zoom_percent = clamped;
            drop(guard);
            self.mark_dirty();
        }
    }

    /// Handles native WebView2 `ZoomFactorChanged`.
    ///
    /// If Chromium auto-resets `ZoomFactor` back to `1.0` during a cross-origin navigation on an
    /// already-zoomed tab, preserves the tab's zoom factor and returns `Some(desired_factor)` so the
    /// native controller can re-apply it. Otherwise updates `SharedNavState` and returns `None`.
    pub fn on_zoom_factor_changed(&self, factor: f64) -> Option<f64> {
        let percent = zoom_factor_to_percent(factor)?;
        let mut guard = self.inner.lock();
        if guard.preserve_zoom_during_nav
            && (guard.tab_zoom_factor - 1.0).abs() > 0.005
            && (factor - 1.0).abs() <= 0.005
        {
            return Some(guard.tab_zoom_factor);
        }
        guard.tab_zoom_factor = factor.clamp(
            f64::from(ZOOM_MIN_PERCENT) / 100.0,
            f64::from(ZOOM_MAX_PERCENT) / 100.0,
        );
        if guard.snapshot.zoom_percent != percent {
            guard.snapshot.zoom_percent = percent;
            drop(guard);
            self.mark_dirty();
        }
        None
    }

    pub fn push_new_window(&self, url: String) {
        let trimmed = url.trim();
        if trimmed.is_empty() || trimmed == "about:blank" {
            return;
        }
        self.pending_new_windows.lock().push(trimmed.to_string());
        self.mark_dirty();
    }

    pub fn take_new_windows(&self) -> Vec<String> {
        let mut guard = self.pending_new_windows.lock();
        std::mem::take(&mut *guard)
    }

    #[cfg(test)]
    pub fn on_source_changed(&self, url: String) {
        self.on_source_changed_with_kind(url, false);
    }

    /// Updates the live address bar URL on native `SourceChanged`.
    /// Only same-document SPA transitions (`!is_new_document` while not loading a full document)
    /// emit a [`CompletedNavigation`] directly; full document loads and HTTP redirects wait for
    /// `NavigationCompleted` so pre-redirect URLs are never recorded as duplicate Recent items.
    pub fn on_source_changed_with_kind(&self, url: String, is_new_document: bool) {
        let mut guard = self.inner.lock();
        if guard.snapshot.current_url != url {
            guard.snapshot.current_url = url.clone();
            let spa_completed = if !is_new_document
                && !guard.snapshot.is_loading
                && (url.starts_with("http://") || url.starts_with("https://"))
            {
                Some(CompletedNavigation {
                    url,
                    title: guard.snapshot.document_title.clone(),
                })
            } else {
                None
            };
            drop(guard);
            if let Some(nav) = spa_completed {
                self.pending_completed_navs.lock().push(nav);
            }
            self.mark_dirty();
        }
    }

    pub fn on_history_changed(&self, can_back: bool, can_fwd: bool) {
        let mut guard = self.inner.lock();
        if guard.snapshot.can_go_back != can_back || guard.snapshot.can_go_forward != can_fwd {
            guard.snapshot.can_go_back = can_back;
            guard.snapshot.can_go_forward = can_fwd;
            drop(guard);
            self.mark_dirty();
        }
    }

    pub fn on_title_changed(&self, title: String) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut guard = self.inner.lock();
        if guard.snapshot.document_title.as_deref() != Some(trimmed) {
            guard.snapshot.document_title = Some(trimmed.to_string());
            drop(guard);
            self.mark_dirty();
        }
    }

    pub fn on_init_ready(&self) {
        let mut guard = self.inner.lock();
        guard.snapshot.initialized = true;
        guard.snapshot.init_error = None;
        drop(guard);
        self.mark_dirty();
    }

    pub fn on_init_failed(&self, message: String) {
        let mut guard = self.inner.lock();
        guard.snapshot.initialized = false;
        guard.snapshot.is_loading = false;
        guard.snapshot.init_error = Some(message);
        drop(guard);
        self.mark_dirty();
    }
}

#[cfg(any(
    target_os = "windows",
    target_os = "macos",
    feature = "linux-x11-webview"
))]
enum NativeBackend {
    Pending {
        initial_url: String,
        scheduled: bool,
    },
    Ready {
        webview: Entity<WebView>,
        _web_context: Box<wry::WebContext>,
        #[cfg(target_os = "windows")]
        events: crate::platform::windows_events::NativeEventSubscriptions,
    },
    Failed(String),
    Disposed,
}

/// Lazy-initialized embedded WebView host for a single web tab.
///
/// Design invariants:
/// - Never created at application startup: only instantiated when the user opens a Web tab.
/// - Holds NO async `Task` handle; in-flight WebView2 initialization tasks are owned by the
///   workbench's `Entity<WebLifecycleCoordinator>` so closing a tab mid-init never cancels
///   `build_as_child_async` prematurely before `InnerWebView` can be cleanly disposed.
/// - On Windows, WebView2 initializes asynchronously via `window.spawn` + `build_as_child_async`
///   (never `wait_with_pump`), and native `ICoreWebView2` events update `SharedNavState` without
///   borrowing GPUI `App` or `Window`.
/// - Switching away from a Web tab hides the native child HWND (`set_visible(false)`) and
///   returns keyboard focus (`focus_parent()`), preserving DOM form inputs and scroll position.
pub struct WebSurfaceHost {
    host_id: u64,
    visible: bool,
    nav: SharedNavState,
    #[cfg(target_os = "windows")]
    menu_clip: std::rc::Rc<crate::platform::windows_menu_clip::MenuClip>,
    #[cfg(not(target_os = "windows"))]
    history: Vec<String>,
    #[cfg(not(target_os = "windows"))]
    history_index: usize,
    #[cfg(any(
        target_os = "windows",
        target_os = "macos",
        feature = "linux-x11-webview"
    ))]
    backend: NativeBackend,
}

impl WebSurfaceHost {
    pub fn new(host_id: u64, initial_url: String) -> Self {
        let nav = SharedNavState::new(initial_url.clone());
        #[cfg(not(target_os = "windows"))]
        nav.record_completed_navigation(initial_url.clone(), None);

        Self {
            host_id,
            visible: true,
            nav,
            #[cfg(target_os = "windows")]
            menu_clip: Default::default(),
            #[cfg(not(target_os = "windows"))]
            history: vec![initial_url.clone()],
            #[cfg(not(target_os = "windows"))]
            history_index: 0,
            #[cfg(any(
                target_os = "windows",
                target_os = "macos",
                feature = "linux-x11-webview"
            ))]
            backend: NativeBackend::Pending {
                initial_url,
                scheduled: false,
            },
        }
    }

    pub fn host_id(&self) -> u64 {
        self.host_id
    }

    /// Consumes and clears the dirty flag set by native navigation/loading/title callbacks.
    pub fn take_nav_dirty(&self) -> bool {
        self.nav.take_dirty()
    }

    /// Drains any `target="_blank"` / `window.open` URLs intercepted by native callbacks
    /// so the workbench can open them as new shared tabs.
    pub fn take_new_window_requests(&self) -> Vec<String> {
        self.nav.take_new_windows()
    }

    /// Drains completed full navigations (post-redirect final URLs) and committed SPA route
    /// changes so Recent history keys entries strictly by navigation-completed full URLs.
    pub fn take_completed_navigations(&self) -> Vec<CompletedNavigation> {
        self.nav.take_completed_navigations()
    }

    pub fn snapshot(&self) -> WebNavSnapshot {
        #[cfg(target_os = "windows")]
        {
            self.nav.snapshot()
        }
        #[cfg(not(target_os = "windows"))]
        {
            let mut snap = self.nav.snapshot();
            snap.can_go_back = self.history_index > 0;
            snap.can_go_forward = self.history_index + 1 < self.history.len();
            snap
        }
    }

    /// Starts lazy native browser initialization, handing the in-flight task handle to
    /// `coordinator` so it outlives tab closure for deterministic teardown.
    pub fn start_init(
        &mut self,
        coordinator: Entity<WebLifecycleCoordinator>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "windows")]
        {
            self.start_windows_init(coordinator, window, cx);
        }
        #[cfg(all(
            not(target_os = "windows"),
            any(target_os = "macos", feature = "linux-x11-webview")
        ))]
        {
            self.start_non_windows_init(coordinator, window, cx);
        }
        #[cfg(not(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        )))]
        {
            let _ = (coordinator, window, cx);
        }
    }

    /// Retries initialization if a previous attempt failed (e.g. when clicking Reload on an Error tab).
    pub fn retry_if_failed(
        &mut self,
        coordinator: Entity<WebLifecycleCoordinator>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        ))]
        if matches!(self.backend, NativeBackend::Failed(_)) {
            let url = self.nav.snapshot().current_url;
            self.backend = NativeBackend::Pending {
                initial_url: url,
                scheduled: false,
            };
            self.start_init(coordinator, window, cx);
            cx.notify();
            return;
        }
        let _ = (coordinator, window, cx);
    }

    /// Shows or hides the native child webview surface (must be hidden on Code/Diff tabs).
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        ))]
        if let NativeBackend::Ready { webview, .. } = &self.backend {
            webview.update(cx, |view, _| {
                if visible {
                    view.show();
                } else {
                    view.hide();
                }
            });
        }
        cx.notify();
    }

    /// Lets the workbench draw its context menu over a windowed browser surface.
    pub fn menu_clip(&self, menu: Option<Bounds<Pixels>>) -> AnyElement {
        #[cfg(target_os = "windows")]
        if let NativeBackend::Ready { webview, .. } = &self.backend {
            let webview = webview.clone();
            let menu_clip = self.menu_clip.clone();
            return canvas(
                |_, window, _| window.content_mask().bounds,
                move |_, mask, window, cx| {
                    let view = webview.read(cx);
                    let document = view.bounds();
                    if !document.is_empty() {
                        menu_clip.apply(view.raw(), document, mask, menu, window.scale_factor());
                    }
                },
            )
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .into_any_element();
        }
        let _ = menu;
        Empty.into_any_element()
    }

    /// Reports a native browser focus transition since the previous poll.
    pub fn take_native_focus(&self) -> bool {
        #[cfg(target_os = "windows")]
        return self.nav.native_focus.swap(false, Ordering::AcqRel);
        #[cfg(not(target_os = "windows"))]
        false
    }

    /// Explicitly returns native focus from WebView2 back to the parent GPUI window.
    pub fn release_native_focus(&self, cx: &App) {
        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        ))]
        if let NativeBackend::Ready { webview, .. } = &self.backend {
            let _ = webview.read(cx).raw().focus_parent();
        }
        #[cfg(not(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        )))]
        let _ = cx;
    }

    /// Explicitly detaches native callbacks, stops active loading, returns parent focus,
    /// hides, and drops the underlying WebView + WebContext.
    ///
    /// Returns `true` if a `Ready` native backend was disposed; `false` otherwise.
    /// Idempotent if called multiple times.
    pub fn dispose(&mut self, cx: &mut Context<Self>) -> bool {
        self.visible = false;
        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        ))]
        {
            let prev = std::mem::replace(&mut self.backend, NativeBackend::Disposed);
            match prev {
                NativeBackend::Ready {
                    webview,
                    _web_context,
                    #[cfg(target_os = "windows")]
                    mut events,
                } => {
                    webview.update(cx, |view, _| {
                        #[cfg(target_os = "windows")]
                        {
                            events.detach(view.raw());
                            crate::platform::windows_events::stop(view.raw());
                        }
                        let _ = view.raw().focus_parent();
                        view.hide();
                    });
                    drop(webview);
                    drop(_web_context);
                    return true;
                }
                NativeBackend::Pending { .. } | NativeBackend::Failed(_) | NativeBackend::Disposed => {
                    return false;
                }
            }
        }
        #[cfg(not(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        )))]
        {
            let _ = cx;
            false
        }
    }

    pub fn navigate(&mut self, url: String, cx: &mut Context<Self>) {
        #[cfg(not(target_os = "windows"))]
        if self.history.get(self.history_index).map(String::as_str) != Some(url.as_str()) {
            self.history.truncate(self.history_index + 1);
            self.history.push(url.clone());
            self.history_index = self.history.len() - 1;
        }
        self.nav.set_current_url(url.clone());
        #[cfg(not(target_os = "windows"))]
        self.nav.record_completed_navigation(url.clone(), None);

        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        ))]
        match &mut self.backend {
            NativeBackend::Pending { initial_url, .. } => {
                *initial_url = url;
            }
            NativeBackend::Ready { webview, .. } => {
                self.nav.on_navigation_requested();
                webview.update(cx, |view, _| view.load_url(&url));
            }
            NativeBackend::Failed(_) | NativeBackend::Disposed => {}
        }

        cx.notify();
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        {
            if let NativeBackend::Ready { webview, .. } = &self.backend {
                webview.update(cx, |view, _| {
                    crate::platform::windows_events::go_back(view.raw());
                });
            }
            cx.notify();
        }
        #[cfg(not(target_os = "windows"))]
        {
            if self.history_index > 0 {
                self.history_index -= 1;
                let target = self.history[self.history_index].clone();
                self.nav.set_current_url(target.clone());
                #[cfg(any(target_os = "macos", feature = "linux-x11-webview"))]
                if let NativeBackend::Ready { webview, .. } = &self.backend {
                    webview.update(cx, |view, _| {
                        if view.back().is_err() {
                            view.load_url(&target);
                        }
                    });
                }
                cx.notify();
            } else {
                #[cfg(any(target_os = "macos", feature = "linux-x11-webview"))]
                if let NativeBackend::Ready { webview, .. } = &self.backend {
                    webview.update(cx, |view, _| {
                        let _ = view.back();
                    });
                }
            }
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        {
            if let NativeBackend::Ready { webview, .. } = &self.backend {
                webview.update(cx, |view, _| {
                    crate::platform::windows_events::go_forward(view.raw());
                });
            }
            cx.notify();
        }
        #[cfg(not(target_os = "windows"))]
        {
            if self.history_index + 1 < self.history.len() {
                self.history_index += 1;
                let target = self.history[self.history_index].clone();
                self.nav.set_current_url(target.clone());
                #[cfg(any(target_os = "macos", feature = "linux-x11-webview"))]
                if let NativeBackend::Ready { webview, .. } = &self.backend {
                    webview.update(cx, |view, _| {
                        if view.forward().is_err() {
                            view.load_url(&target);
                        }
                    });
                }
                cx.notify();
            } else {
                #[cfg(any(target_os = "macos", feature = "linux-x11-webview"))]
                if let NativeBackend::Ready { webview, .. } = &self.backend {
                    webview.update(cx, |view, _| {
                        let _ = view.forward();
                    });
                }
            }
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        if let NativeBackend::Ready { webview, .. } = &self.backend {
            self.nav.on_navigation_requested();
            webview.update(cx, |view, _| {
                crate::platform::windows_events::reload(view.raw());
            });
        }
        #[cfg(all(
            not(target_os = "windows"),
            any(target_os = "macos", feature = "linux-x11-webview")
        ))]
        if let NativeBackend::Ready { webview, .. } = &self.backend {
            webview.update(cx, |view, _| {
                let _ = view.raw().reload();
            });
        }
        cx.notify();
    }

    pub fn stop_loading(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        if let NativeBackend::Ready { webview, .. } = &self.backend {
            webview.update(cx, |view, _| {
                crate::platform::windows_events::stop(view.raw());
            });
        }
        self.nav.on_navigation_stopped();
        cx.notify();
    }

    pub fn set_zoom_percent(&mut self, percent: u16, cx: &mut Context<Self>) {
        let clamped = percent.clamp(ZOOM_MIN_PERCENT, ZOOM_MAX_PERCENT);
        self.nav.set_zoom_percent(clamped);
        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        ))]
        if let NativeBackend::Ready { webview, .. } = &self.backend {
            let factor = f64::from(clamped) / 100.0;
            webview.update(cx, |view, _| {
                let _ = view.set_zoom(factor);
            });
        }
        cx.notify();
    }

    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        let next = next_zoom_percent(self.nav.snapshot().zoom_percent, 1);
        self.set_zoom_percent(next, cx);
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        let next = next_zoom_percent(self.nav.snapshot().zoom_percent, -1);
        self.set_zoom_percent(next, cx);
    }

    pub fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        self.set_zoom_percent(100, cx);
    }

    pub fn open_devtools(&self, cx: &App) {
        #[cfg(target_os = "windows")]
        if let NativeBackend::Ready { webview, .. } = &self.backend {
            crate::platform::windows_events::open_devtools(webview.read(cx).raw());
        }
        #[cfg(all(
            not(target_os = "windows"),
            any(target_os = "macos", feature = "linux-x11-webview"),
            debug_assertions
        ))]
        if let NativeBackend::Ready { webview, .. } = &self.backend {
            webview.read(cx).raw().open_devtools();
        }
        #[cfg(not(any(
            target_os = "windows",
            all(
                any(target_os = "macos", feature = "linux-x11-webview"),
                debug_assertions
            )
        )))]
        let _ = cx;
    }

    #[cfg(target_os = "windows")]
    fn start_windows_init(
        &mut self,
        coordinator: Entity<WebLifecycleCoordinator>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &mut self.backend {
            NativeBackend::Pending { scheduled, .. } if !*scheduled => {
                *scheduled = true;
            }
            _ => return,
        }

        let raw_window_handle = match wry::raw_window_handle::HasWindowHandle::window_handle(window)
        {
            Ok(handle) => handle.as_raw(),
            Err(err) => {
                let message = format!("failed to obtain native window handle: {err}");
                log::error!("{message}");
                self.nav.on_init_failed(message.clone());
                self.backend = NativeBackend::Failed(message);
                cx.notify();
                return;
            }
        };

        let host_id = self.host_id;
        let host_entity = cx.entity().downgrade();
        let nav_state = self.nav.clone();
        nav_state.on_navigation_requested();

        let (retired_flag, closing_app) = coordinator.update(cx, |coord, _| {
            (coord.prepare_in_flight(host_id), coord.closing_app_flag())
        });
        let coordinator_weak = coordinator.downgrade();

        // Build WebView2 asynchronously on the UI foreground task so COM callbacks resolve
        // through GPUI's normal Win32 message loop without invoking `wait_with_pump`.
        // The task handle is stored in `WebLifecycleCoordinator` (not on `WebSurfaceHost`)
        // so closing a tab mid-init never cancels `build_as_child_async` prematurely.
        // We intentionally omit `.with_url(...)` here and navigate only AFTER attaching native
        // `ICoreWebView2` event handlers so fast local loads never miss `NavigationCompleted`
        // and retired tabs never kick off unnecessary network fetches.
        let task = window.spawn(cx, async move |cx| {
            struct OwnedWindowHandle(wry::raw_window_handle::RawWindowHandle);
            impl wry::raw_window_handle::HasWindowHandle for OwnedWindowHandle {
                fn window_handle(
                    &self,
                ) -> std::result::Result<
                    wry::raw_window_handle::WindowHandle<'_>,
                    wry::raw_window_handle::HandleError,
                > {
                    // SAFETY: Task is owned by `WebLifecycleCoordinator` and dropped on app
                    // shutdown before parent window destruction.
                    Ok(unsafe { wry::raw_window_handle::WindowHandle::borrow_raw(self.0) })
                }
            }

            let parent_handle = OwnedWindowHandle(raw_window_handle);
            let mut web_context = Box::new(crate::platform::windows::create_web_context());

            let built = {
                let base = wry::WebViewBuilder::new_with_web_context(&mut web_context)
                    .with_focused(false)
                    .with_visible(false);
                let builder = crate::platform::windows::configure_builder(base);
                builder.build_as_child_async(&parent_handle).await
            };

            // If the application is shutting down, dispose synchronously without touching UI.
            if closing_app.load(Ordering::Acquire) {
                if let Ok(raw_webview) = built {
                    crate::platform::windows_events::stop(&raw_webview);
                    drop(raw_webview);
                }
                drop(web_context);
                return;
            }

            let succeeded = built.is_ok();
            let _ = cx.update(|window, cx| {
                let resolution = coordinator_weak
                    .update(cx, |coord, _| coord.resolve_init(host_id, succeeded))
                    .unwrap_or(InitResolution::IgnoreClosing);

                let should_dispose = matches!(
                    resolution,
                    InitResolution::DisposeRetired | InitResolution::IgnoreClosing
                ) || retired_flag.load(Ordering::Acquire);

                if should_dispose {
                    match built {
                        Ok(raw_webview) => {
                            crate::platform::windows_events::stop(&raw_webview);
                            drop(raw_webview);
                        }
                        Err(err) => {
                            log::warn!(
                                "retired WebView2 host #{host_id} failed during late init: {err}"
                            );
                        }
                    }
                    drop(web_context);
                    return;
                }

                match built {
                    Ok(raw_webview) => {
                        let events = crate::platform::windows_events::NativeEventSubscriptions::attach(
                            &raw_webview,
                            nav_state.clone(),
                        );
                        let view = WebView::new(raw_webview, window, cx);
                        let _ = view.set_theme(wry::Theme::Light);
                        let mut events_slot = Some(events);
                        let mut view_slot = Some(view);
                        let mut ctx_slot = Some(web_context);

                        let updated = host_entity.update(cx, |host, cx| {
                            if matches!(host.backend, NativeBackend::Disposed) {
                                return;
                            }
                            let mut view = view_slot.take().expect("view taken once");
                            let events = events_slot.take().expect("events taken once");
                            let web_context = ctx_slot.take().expect("web_context taken once");
                            if host.visible {
                                view.show();
                            } else {
                                view.hide();
                            }
                            let snap = host.nav.snapshot();
                            // Always enforce the tab's own zoom factor (1.0 / 100% for every fresh tab)
                            // so WebView2's shared profile never leaks another tab's host zoom.
                            let _ = view.set_zoom(f64::from(snap.zoom_percent) / 100.0);
                            if !snap.current_url.is_empty() {
                                view.load_url(&snap.current_url);
                            }
                            let webview_entity = cx.new(|_| view);
                            host.nav.on_init_ready();
                            host.backend = NativeBackend::Ready {
                                webview: webview_entity,
                                _web_context: web_context,
                                events,
                            };
                            cx.notify();
                        });

                        // If host entity was already dropped or marked Disposed, tear down immediately.
                        if updated.is_err() || view_slot.is_some() {
                            if let Some(mut view) = view_slot.take() {
                                if let Some(mut events) = events_slot.take() {
                                    events.detach(view.raw());
                                }
                                crate::platform::windows_events::stop(view.raw());
                                view.hide();
                                drop(view);
                            }
                            drop(ctx_slot.take());
                        }
                    }
                    Err(err) => {
                        let message = format!("{err}");
                        log::error!("WebView2 initialization failed: {message}");
                        nav_state.on_init_failed(message.clone());
                        let _ = host_entity.update(cx, |host, cx| {
                            if !matches!(host.backend, NativeBackend::Disposed) {
                                host.backend = NativeBackend::Failed(message);
                                cx.notify();
                            }
                        });
                        drop(web_context);
                    }
                }
            });
        });

        coordinator.update(cx, |coord, _| {
            coord.attach_in_flight_task(host_id, task);
        });
    }

    #[cfg(all(
        not(target_os = "windows"),
        any(target_os = "macos", feature = "linux-x11-webview")
    ))]
    fn start_non_windows_init(
        &mut self,
        coordinator: Entity<WebLifecycleCoordinator>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial_url = match &mut self.backend {
            NativeBackend::Pending {
                initial_url,
                scheduled,
            } if !*scheduled => {
                *scheduled = true;
                initial_url.clone()
            }
            _ => return,
        };

        let host_id = self.host_id;
        let host_entity = cx.entity().downgrade();
        let nav_state = self.nav.clone();
        let coordinator_weak = coordinator.downgrade();
        let _retired = coordinator.update(cx, |c, _| c.prepare_in_flight(host_id));

        window.defer(cx, move |window, cx| {
            let mut web_context = Box::new(crate::platform::native::create_web_context());

            let nav_for_url = nav_state.clone();
            let nav_for_title = nav_state.clone();

            let builder = {
                let base = wry::WebViewBuilder::new_with_web_context(&mut web_context)
                    .with_url(&initial_url)
                    .with_navigation_handler(move |next_url| {
                        nav_for_url.on_source_changed(next_url);
                        true
                    })
                    .with_document_title_changed_handler(move |title| {
                        nav_for_title.on_title_changed(title);
                    });
                crate::platform::native::configure_builder(base)
            };

            let built = WebView::build(builder, window, cx);
            let _ = coordinator_weak.update(cx, |c, _| c.resolve_init(host_id, built.is_ok()));
            let _ = host_entity.update(cx, |host, cx| match built {
                Ok(mut view) => {
                    if matches!(host.backend, NativeBackend::Disposed) {
                        view.hide();
                        return;
                    }
                    let _ = view.set_theme(wry::Theme::Light);
                    if !host.visible {
                        view.hide();
                    }
                    let webview_entity = cx.new(|_| view);
                    host.nav.on_init_ready();
                    host.backend = NativeBackend::Ready {
                        webview: webview_entity,
                        _web_context: web_context,
                    };
                    cx.notify();
                }
                Err(err) => {
                    let message = format!("{err}");
                    log::error!("WebView initialization failed: {message}");
                    host.nav.on_init_failed(message.clone());
                    host.backend = NativeBackend::Failed(message);
                    cx.notify();
                }
            });
        });
    }
}

impl Render for WebSurfaceHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        ))]
        {
            let _ = (window, cx);
            match &self.backend {
                NativeBackend::Ready { webview, .. } => div()
                    .size_full()
                    .bg(rgb(0xFFFEFB))
                    .child(webview.clone())
                    .into_any_element(),
                NativeBackend::Pending { .. } => {
                    div().size_full().bg(rgb(0xFFFEFB)).into_any_element()
                }
                NativeBackend::Failed(err) => div()
                    .size_full()
                    .bg(rgb(0xFFFEFB))
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xB9493A))
                            .child("Could not open the webpage"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x857F72))
                            .child(err.clone()),
                    )
                    .into_any_element(),
                NativeBackend::Disposed => div().size_full().bg(rgb(0xFFFEFB)).into_any_element(),
            }
        }

        #[cfg(not(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        )))]
        {
            let _ = (window, cx);
            let snap = self.snapshot();
            div()
                .size_full()
                .bg(rgb(0xFFFEFB))
                .p_8()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .rounded_full()
                        .bg(rgb(0xFBF0EA))
                        .border_1()
                        .border_color(rgb(0xF1DDD2))
                        .text_xs()
                        .text_color(rgb(0xB4583A))
                        .child("WebView2 · Windows Native Target"),
                )
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(0x25211B))
                        .child(snap.current_url),
                )
                .child(
                    div()
                        .max_w(px(460.))
                        .text_xs()
                        .text_color(rgb(0x6F685B))
                        .child("Embedded Wry/WebView2 child HWND activates automatically in Windows builds. On Linux builds, enable `--features linux-x11-webview` under X11/XWayland."),
                )
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SharedNavState, next_zoom_percent, web_error_status_label, zoom_factor_to_percent};

    #[::core::prelude::v1::test]
    fn nav_state_tracks_spa_source_history_loading_and_dirty_flag() {
        let state = SharedNavState::new("http://localhost:3000/".to_string());
        assert!(!state.take_dirty());

        state.on_navigation_starting();
        assert!(state.take_dirty());
        assert!(state.snapshot().is_loading);

        // Full load completes, then SPA pushState fires SourceChanged + HistoryChanged + Title without reload.
        state.on_navigation_completed();
        assert!(!state.snapshot().is_loading);

        state.on_source_changed("http://localhost:3000/spa/step-2".to_string());
        state.on_history_changed(true, false);
        state.on_title_changed("Step 2".to_string());

        assert!(state.take_dirty());
        assert!(!state.take_dirty());
        let snap = state.snapshot();
        assert_eq!(snap.current_url, "http://localhost:3000/spa/step-2");
        assert_eq!(snap.document_title.as_deref(), Some("Step 2"));
        assert!(snap.can_go_back);
        assert!(!snap.can_go_forward);
        assert!(!snap.is_loading);
    }

    #[::core::prelude::v1::test]
    fn nav_state_marks_ready_and_failure_cleanly() {
        let state = SharedNavState::new("http://localhost:3000/".to_string());
        state.on_init_failed("WebView2 runtime unavailable".to_string());
        assert!(state.take_dirty());
        let failed = state.snapshot();
        assert!(!failed.initialized);
        assert!(!failed.is_loading);
        assert_eq!(
            failed.init_error.as_deref(),
            Some("WebView2 runtime unavailable")
        );

        state.on_init_ready();
        assert!(state.take_dirty());
        let ready = state.snapshot();
        assert!(ready.initialized);
        assert!(ready.init_error.is_none());
    }

    #[::core::prelude::v1::test]
    fn nav_state_records_navigation_error_ignores_canceled_and_clears_on_next_load() {
        let state = SharedNavState::new("http://localhost:3000/".to_string());
        state.on_navigation_starting();
        assert!(state.take_dirty());

        // Canceled load (e.g. user pressed Stop or redirected) does not surface a false error.
        state.on_navigation_completed_with_result(false, web_error_status_label(14));
        assert!(state.take_dirty());
        assert!(!state.snapshot().is_loading);
        assert!(state.snapshot().last_nav_error.is_none());

        // Real connection error surfaces concise status label.
        state.on_navigation_starting();
        let _ = state.take_dirty();
        state.on_navigation_completed_with_result(false, web_error_status_label(12));
        assert!(state.take_dirty());
        assert_eq!(
            state.snapshot().last_nav_error.as_deref(),
            Some("Cannot connect")
        );

        // Next navigation starting clears previous error.
        state.on_navigation_starting();
        assert!(state.snapshot().last_nav_error.is_none());
    }

    #[::core::prelude::v1::test]
    fn nav_state_queues_and_drains_new_window_requests() {
        let state = SharedNavState::new("https://example.com".to_string());
        state.push_new_window("about:blank".to_string());
        state.push_new_window("   ".to_string());
        assert!(!state.take_dirty());
        assert!(state.take_new_windows().is_empty());

        state.push_new_window("https://docs.rs/gpui".to_string());
        assert!(state.take_dirty());
        assert_eq!(
            state.take_new_windows(),
            vec!["https://docs.rs/gpui".to_string()]
        );
        assert!(state.take_new_windows().is_empty());
    }

    #[::core::prelude::v1::test]
    fn zoom_stops_step_and_clamp_cleanly() {
        assert_eq!(next_zoom_percent(100, 1), 110);
        assert_eq!(next_zoom_percent(110, 1), 125);
        assert_eq!(next_zoom_percent(500, 1), 500);
        assert_eq!(next_zoom_percent(100, -1), 90);
        assert_eq!(next_zoom_percent(25, -1), 25);
    }

    #[::core::prelude::v1::test]
    fn zoom_factor_changed_syncs_live_percent_and_marks_dirty() {
        assert_eq!(zoom_factor_to_percent(1.1000001), Some(110));
        assert_eq!(zoom_factor_to_percent(1.0), Some(100));
        assert_eq!(zoom_factor_to_percent(0.25), Some(25));
        assert_eq!(zoom_factor_to_percent(6.0), Some(500));
        assert_eq!(zoom_factor_to_percent(0.0), None);
        assert_eq!(zoom_factor_to_percent(f64::NAN), None);

        let state = SharedNavState::new("http://localhost:3000/".to_string());
        assert!(!state.take_dirty());

        // Native Ctrl+wheel zoom updates SharedNavState and flags UI refresh.
        assert_eq!(state.on_zoom_factor_changed(1.25), None);
        assert!(state.take_dirty());
        assert_eq!(state.snapshot().zoom_percent, 125);
        assert!((state.desired_zoom_factor() - 1.25).abs() < 0.001);

        // Navigating within the same tab preserves the tab's zoom factor even if Chromium
        // emits a host-zoom reset back to 1.0 during cross-origin navigation.
        state.on_navigation_requested();
        state.on_navigation_starting_with_id(Some(7));
        let restore = state.on_zoom_factor_changed(1.0);
        assert!(restore.is_some_and(|f| (f - 1.25).abs() < 0.001));
        assert_eq!(state.snapshot().zoom_percent, 125);
        assert!(state.on_navigation_completed_with_id(Some(7), true, None));
        assert_eq!(state.snapshot().zoom_percent, 125);

        // Next menu zoom-in steps cleanly from the live gesture zoom (125 -> 150).
        assert_eq!(next_zoom_percent(state.snapshot().zoom_percent, 1), 150);

        // Resetting to 1.0 returns to 100%.
        assert_eq!(state.on_zoom_factor_changed(1.0), None);
        assert!(state.take_dirty());
        assert_eq!(state.snapshot().zoom_percent, 100);

        // A newly created tab always starts at 100% (1.0).
        let fresh_tab = SharedNavState::new("http://localhost:3000/other".to_string());
        assert_eq!(fresh_tab.snapshot().zoom_percent, 100);
        assert!((fresh_tab.desired_zoom_factor() - 1.0).abs() < 0.001);
    }

    #[::core::prelude::v1::test]
    fn stale_navigation_completed_never_clears_newer_navigation_loading_state() {
        let state = SharedNavState::new("http://localhost:3000/slow".to_string());

        // Case 1: Page 1 starts (id=10), Page 2 starts (id=11), then Page 1 finishes canceled.
        state.on_navigation_starting_with_id(Some(10));
        assert!(state.snapshot().is_loading);

        state.on_navigation_starting_with_id(Some(11));
        let _ = state.take_dirty();

        let applied = state.on_navigation_completed_with_id(Some(10), false, None);
        assert!(!applied, "stale NavigationCompleted(10) must be ignored");
        assert!(
            state.snapshot().is_loading,
            "Stop button must remain active while NavigationId 11 is still loading"
        );
        assert!(!state.take_dirty());

        // Page 2 completes -> clears loading state.
        let applied = state.on_navigation_completed_with_id(Some(11), true, None);
        assert!(applied);
        assert!(!state.snapshot().is_loading);

        // Case 2: Page 3 starts (id=20), user requests URL 4 before WebView2 assigns id=21,
        // and Page 3's canceled completion arrives BEFORE NavigationStarting(21).
        state.on_navigation_starting_with_id(Some(20));
        state.on_navigation_requested();
        let _ = state.take_dirty();

        assert!(
            !state.on_navigation_completed_with_id(Some(20), false, None),
            "superseded NavigationCompleted(20) arriving before NavigationStarting(21) must be ignored"
        );
        assert!(state.snapshot().is_loading);

        state.on_navigation_starting_with_id(Some(21));
        assert!(state.snapshot().is_loading);
        assert!(state.on_navigation_completed_with_id(Some(21), true, None));
        assert!(!state.snapshot().is_loading);
    }

    #[::core::prelude::v1::test]
    fn redirect_chain_emits_only_final_completed_url_while_spa_route_emits_when_idle() {
        let state = SharedNavState::new("https://www.google.com/search?q=rust".to_string());

        // Single navigation starts, redirects mid-load (SourceChanged with is_new_document=true),
        // then finishes at the final URL with extra params.
        state.on_navigation_starting_with_id(Some(101));
        state.on_source_changed_with_kind(
            "https://www.google.com/search?q=rust&sca_esv=abc&sei=xyz".to_string(),
            true,
        );
        assert!(
            state.take_completed_navigations().is_empty(),
            "in-flight redirect must not emit a premature Recent entry"
        );

        assert!(state.on_navigation_completed_with_url(
            Some(101),
            true,
            None,
            Some("https://www.google.com/search?q=rust&sca_esv=abc&sei=xyz".to_string()),
            Some("rust - Google Search".to_string()),
        ));
        let done = state.take_completed_navigations();
        assert_eq!(done.len(), 1);
        assert_eq!(
            done[0].url,
            "https://www.google.com/search?q=rust&sca_esv=abc&sei=xyz"
        );
        assert_eq!(done[0].title.as_deref(), Some("rust - Google Search"));

        // Failed / canceled navigations must not emit CompletedNavigation.
        state.on_navigation_starting_with_id(Some(102));
        assert!(state.on_navigation_completed_with_url(
            Some(102),
            false,
            web_error_status_label(14),
            Some("https://www.google.com/search?q=rust&start=10".to_string()),
            None,
        ));
        assert!(state.take_completed_navigations().is_empty());

        // Same-document SPA route transition (is_new_document=false, not loading) emits directly.
        state.on_source_changed_with_kind("https://docs.local/api#section-2".to_string(), false);
        let spa = state.take_completed_navigations();
        assert_eq!(spa.len(), 1);
        assert_eq!(spa[0].url, "https://docs.local/api#section-2");
    }
}
