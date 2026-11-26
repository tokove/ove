use std::sync::Arc;

use gpui_kit::*;
use parking_lot::Mutex;

#[cfg(any(
    target_os = "windows",
    target_os = "macos",
    feature = "linux-x11-webview"
))]
use gpui_webview::WebView;

/// Latest navigation metadata synchronized from the embedded browser engine.
#[derive(Debug, Clone)]
pub struct WebNavSnapshot {
    pub current_url: String,
    pub document_title: Option<String>,
    pub initialized: bool,
    pub init_error: Option<String>,
    pub can_go_back: bool,
    pub can_go_forward: bool,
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
    },
    Failed(String),
}

/// Lazy-initialized embedded WebView host.
///
/// Design invariants:
/// - Never created at application startup: only instantiated when the user opens a Web tab.
/// - On Windows, WebView2 creation (`build_as_child`) can pump the Win32 message loop
///   (`wait_with_pump`), so construction is always scheduled via `window.defer(...)` to avoid
///   GPUI `RefCell already borrowed` re-entrancy panics.
/// - Switching away from a Web tab calls `set_visible(false)`, hiding the native child HWND
///   and returning keyboard focus cleanly to the parent GPUI window (`focus_parent()`).
pub struct WebSurfaceHost {
    visible: bool,
    nav: Arc<Mutex<WebNavSnapshot>>,
    history: Vec<String>,
    history_index: usize,
    #[cfg(any(
        target_os = "windows",
        target_os = "macos",
        feature = "linux-x11-webview"
    ))]
    backend: NativeBackend,
}

impl WebSurfaceHost {
    pub fn new(initial_url: String) -> Self {
        let nav = Arc::new(Mutex::new(WebNavSnapshot {
            current_url: initial_url.clone(),
            document_title: None,
            initialized: false,
            init_error: None,
            can_go_back: false,
            can_go_forward: false,
        }));

        Self {
            visible: true,
            nav,
            history: vec![initial_url.clone()],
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

    pub fn snapshot(&self) -> WebNavSnapshot {
        let mut snap = self.nav.lock().clone();
        snap.can_go_back = self.history_index > 0;
        snap.can_go_forward = self.history_index + 1 < self.history.len();
        snap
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

    pub fn navigate(&mut self, url: String, cx: &mut Context<Self>) {
        if self.history.get(self.history_index).map(String::as_str) != Some(url.as_str()) {
            self.history.truncate(self.history_index + 1);
            self.history.push(url.clone());
            self.history_index = self.history.len() - 1;
        }
        {
            let mut nav = self.nav.lock();
            nav.current_url = url.clone();
        }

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
                webview.update(cx, |view, _| view.load_url(&url));
            }
            NativeBackend::Failed(_) => {}
        }

        cx.notify();
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.history_index > 0 {
            self.history_index -= 1;
            let target = self.history[self.history_index].clone();
            self.nav.lock().current_url = target.clone();
            #[cfg(any(
                target_os = "windows",
                target_os = "macos",
                feature = "linux-x11-webview"
            ))]
            if let NativeBackend::Ready { webview, .. } = &self.backend {
                webview.update(cx, |view, _| {
                    if view.back().is_err() {
                        view.load_url(&target);
                    }
                });
            }
            cx.notify();
        } else {
            #[cfg(any(
                target_os = "windows",
                target_os = "macos",
                feature = "linux-x11-webview"
            ))]
            if let NativeBackend::Ready { webview, .. } = &self.backend {
                webview.update(cx, |view, _| {
                    let _ = view.back();
                });
            }
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if self.history_index + 1 < self.history.len() {
            self.history_index += 1;
            let target = self.history[self.history_index].clone();
            self.nav.lock().current_url = target.clone();
            #[cfg(any(
                target_os = "windows",
                target_os = "macos",
                feature = "linux-x11-webview"
            ))]
            if let NativeBackend::Ready { webview, .. } = &self.backend {
                webview.update(cx, |view, _| {
                    if view.forward().is_err() {
                        view.load_url(&target);
                    }
                });
            }
            cx.notify();
        } else {
            #[cfg(any(
                target_os = "windows",
                target_os = "macos",
                feature = "linux-x11-webview"
            ))]
            if let NativeBackend::Ready { webview, .. } = &self.backend {
                webview.update(cx, |view, _| {
                    let _ = view.forward();
                });
            }
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        #[cfg(any(
            target_os = "windows",
            target_os = "macos",
            feature = "linux-x11-webview"
        ))]
        if let NativeBackend::Ready { webview, .. } = &self.backend {
            webview.update(cx, |view, _| {
                let _ = view.raw().reload();
            });
        }
        cx.notify();
    }

    #[cfg(any(
        target_os = "windows",
        target_os = "macos",
        feature = "linux-x11-webview"
    ))]
    fn ensure_deferred_init(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

        let host_entity = cx.entity().downgrade();
        let nav_state = self.nav.clone();

        // Build WebView2 inside `window.defer` so Win32's modal COM message pump
        // never re-enters an active GPUI `Entity` borrow.
        window.defer(cx, move |window, cx| {
            let mut web_context = Box::new({
                #[cfg(target_os = "windows")]
                {
                    crate::platform::windows::create_web_context()
                }
                #[cfg(not(target_os = "windows"))]
                {
                    crate::platform::native::create_web_context()
                }
            });

            let nav_for_url = nav_state.clone();
            let nav_for_title = nav_state.clone();

            let builder = {
                let base = wry::WebViewBuilder::new_with_web_context(&mut web_context)
                    .with_url(&initial_url)
                    .with_navigation_handler(move |next_url| {
                        nav_for_url.lock().current_url = next_url;
                        true
                    })
                    .with_document_title_changed_handler(move |title| {
                        let trimmed = title.trim();
                        if !trimmed.is_empty() {
                            nav_for_title.lock().document_title = Some(trimmed.to_string());
                        }
                    });

                #[cfg(target_os = "windows")]
                {
                    crate::platform::windows::configure_builder(base)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    crate::platform::native::configure_builder(base)
                }
            };

            let built = WebView::build(builder, window, cx);
            let _ = host_entity.update(cx, |host, cx| match built {
                Ok(mut view) => {
                    let _ = view.set_theme(wry::Theme::Light);
                    if !host.visible {
                        view.hide();
                    }
                    let webview_entity = cx.new(|_| view);
                    {
                        let mut nav = host.nav.lock();
                        nav.initialized = true;
                        nav.init_error = None;
                    }
                    host.backend = NativeBackend::Ready {
                        webview: webview_entity,
                        _web_context: web_context,
                    };
                    cx.notify();
                }
                Err(err) => {
                    let message = format!("{err}");
                    log::error!("WebView2 initialization failed: {message}");
                    {
                        let mut nav = host.nav.lock();
                        nav.initialized = false;
                        nav.init_error = Some(message.clone());
                    }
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
            self.ensure_deferred_init(window, cx);
            match &self.backend {
                NativeBackend::Ready { webview, .. } => div()
                    .size_full()
                    .bg(rgb(0xFFFEFB))
                    .child(webview.clone())
                    .into_any_element(),
                NativeBackend::Pending { initial_url, .. } => div()
                    .size_full()
                    .bg(rgb(0xFFFEFB))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0x2D2A24))
                            .child("Initializing WebView2…"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x857F72))
                            .child(initial_url.clone()),
                    )
                    .into_any_element(),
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
                            .child("WebView2 failed to initialize"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x857F72))
                            .child(err.clone()),
                    )
                    .into_any_element(),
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
