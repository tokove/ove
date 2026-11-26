# ove Codex-Style Web Tabs Design

**Date**: 2026-11-26  
**Scope**: `crates/ove-web`, `crates/ove-app`, `scripts/verify-prototype.ps1`  
**Stack**: Rust + GPUI Kit (`gpui-webview 0.11`) + `lb-wry 0.53` + Windows WebView2 (`webview2-com 0.38`)

---

## 1. Intent & Goals

Make `ove`'s embedded web tabs feel as fluid and dependable as Codex's browser tabs while preserving `ove`'s warm-paper visual design:

1. **Unified Search & Tab Bar**: Typing filenames in left-rail `Search` continues to show ranked project matches; entering `localhost:3000` (or HTTP(S) URLs) and pressing `Enter` opens a web tab sharing the single center tab bar with Code and Diff tabs.
2. **Non-blocking Loading & State Preservation**: While a web tab initializes or loads a page, the code editor remains responsive for typing and scrolling. Switching from Web back to Code enables immediate typing; switching back to Web preserves form inputs and scroll position without reloading.
3. **Full Browser Controls & SPA Sync**: Each web tab provides an editable address bar plus Back, Forward, and Reload controls. Loading state, current URL, tab title, and Back/Forward availability track WebView2's native events—including SPA client-side route changes that do not reload the page.
4. **Deterministic Teardown Across All States**: Closing a web tab—whether idle, mid-page-load, or mid-WebView2-initialization—hands cleanup to a workbench-owned coordinator so native resources are released instead of abandoned; exiting `ove` cleans up cleanly before parent window teardown.

### Non-Goals & Anti-Goals

- **Non-Goal**: Building a full multi-profile browser (bookmarks, extensions, download manager, DevTools docking).
- **Anti-Goal**: Sharing a single WebView instance across tabs (wipes DOM form/scroll state on switch), using synchronous `wait_with_pump` on the GPUI UI thread (causes `RefCell` `BorrowMutError` crash), letting deferred focus steal keyboard input after a subsequent click, or claiming "zero leak" before real Windows Release verification.

---

## 2. Approaches Considered

| Approach | Summary | Trade-offs | Decision |
|---|---|---|---|
| **A. Task owned by `WebSurfaceHost` + JS history** | Keep `Task<()>` inside each tab's `WebSurfaceHost` and track history locally with `history.back()`. | Dropping the tab cancels `build_as_child_async` mid-await after `lb-wry` has already created a child `HWND`; JS `history.back()` and local `Vec` miss SPA `pushState` and in-page links. | Rejected |
| **B. Single shared WebView across tabs** | Reuse one `WebView2` instance and swap URL on tab switch. | Loses form inputs and scroll position every time the user switches between tabs. | Rejected |
| **C. Workbench-owned `WebLifecycleCoordinator` + native `ICoreWebView2` events** | Decouple async WebView2 initialization & retirement into a coordinator owned by `OveWorkbench`; keep per-tab `WebSurfaceHost` hidden/shown on tab switch; drive URL/loading/history from native `ICoreWebView2` COM events. | Slightly more explicit lifecycle plumbing, completely avoids `HWND` abandonment on mid-init close, preserves DOM state across switches, and tracks SPA navigation accurately. | **Selected** |

---

## 3. Architecture & Component Design

### 3.1 Lifecycle Ownership: `WebLifecycleCoordinator` (`crates/ove-web`)

In-flight async initialization tasks MUST NOT be owned by `WebSurfaceHost` (dropping the tab entity would drop/cancel the GPUI `Task` mid-await). Instead, `OveWorkbench` owns a window-scoped `WebLifecycleCoordinator` (`ove_web::WebLifecycleCoordinator`) that outlives individual web tabs:

- Each web tab receives a unique monotonic `host_id: u64`.
- `WebLifecycleCoordinator` tracks:
  - `in_flight: HashMap<u64, InFlightWebInit>` where `InFlightWebInit` stores `{ task: Task<()>, retired: Arc<AtomicBool> }`.
  - `closing_app: Arc<AtomicBool>` set when the main window begins closing.
  - Lightweight lifecycle counters (`started`, `ready`, `failed`, `retired_while_initializing`, `disposed_ready`) for unit testing and Windows telemetry inspection.
- `WebSurfaceHost` holds **no** `Task` handle—only `host_id`, `visible`, `nav: Arc<Mutex<WebNavSnapshot>>`, `nav_dirty: Arc<AtomicBool>`, and `backend: NativeBackend` (`Pending` / `Ready` / `Failed` / `Disposed`).

#### Explicit Cleanup Contract for All Three Scenarios

1. **WebView2 Initialization Succeeds (`build_as_child_async` returns `Ok(raw_webview)`)**:
   - Task removes `host_id` from `coordinator.in_flight`.
   - **If tab is still open and `!closing_app` and `!retired`**:
     - Calls `WebView::new(raw_webview, window, cx)`, applies `Theme::Light`, attaches the native `ICoreWebView2` event handlers (recording `EventRegistrationToken`s on `Ready`), reconciles any URL navigated while pending, applies `show()`/`hide()` based on `host.visible` (never stealing focus if user already switched away), and transitions `backend` to `NativeBackend::Ready`.
   - **If tab was already closed while initializing (`retired == true` or `host_entity` gone)**:
     - Does **not** create a `gpui_webview::WebView` entity or touch UI focus.
     - Synchronously executes `ICoreWebView2::Stop()` (best-effort), drops `raw_webview` (triggering `lb-wry`'s `InnerWebView::drop`: `ICoreWebView2Controller::Close()` + `DestroyWindow(child_hwnd)`), and drops `web_context`.
     - Increments `retired_while_initializing` counter.
2. **WebView2 Initialization Fails (`build_as_child_async` returns `Err(err)`)**:
   - Task removes `host_id` from `coordinator.in_flight` and drops `web_context`.
   - **If tab is still open and `!retired`**: transitions `backend` to `NativeBackend::Failed(msg)`, sets `is_loading = false`, sets `nav_dirty = true`, and notifies UI (allowing Reload to retry).
   - **If tab was already closed (`retired == true`)**: logs the late initialization failure and exits cleanly with zero UI updates.
3. **Exiting `ove` (`on_window_should_close` / `shutdown_all_and_persist`)**:
   - Sets `closing_app = true` and marks every entry in `in_flight` as `retired = true`.
   - Synchronously calls `dispose(cx)` on every active `WebSurfaceHost` **before** the parent GPUI `HWND` closes:
     - Unregisters all `ICoreWebView2` COM event tokens (`remove_SourceChanged`, `remove_HistoryChanged`, `remove_NavigationStarting`, `remove_NavigationCompleted`, `remove_DocumentTitleChanged`).
     - Calls `ICoreWebView2::Stop()`, `focus_parent()`, `view.hide()`, and sets `backend = NativeBackend::Disposed` (immediately releasing `Entity<WebView>` and `Box<wry::WebContext>`).
   - Clears `coordinator.in_flight` so no async continuation can run `cx.update` against a destroyed `Window` (Windows tears down any remaining child `HWND` with the parent window and process exit).

> Note: Actual absence of leaked child `HWND`s / lingering WebView2 processes will be verified empirically in Windows Release testing rather than assumed upfront.

### 3.2 Native `ICoreWebView2` Event Synchronization (Including SPA Navigation)

On Windows (`#[cfg(target_os = "windows")]`), once `raw_webview` is ready, `ove-web` accesses `raw_webview.webview()` (`ICoreWebView2` via `wry::WebViewExtWindows`) and `webview2-com 0.38.2` (already pinned in `Cargo.lock`) to register dedicated handlers for each state:

| State | WebView2 Event | Handler Action |
|---|---|---|
| **Loading indicator (`is_loading`)** | `NavigationStarting` / `NavigationCompleted` | `NavigationStarting` sets `is_loading = true` (and clears prior error); `NavigationCompleted` sets `is_loading = false`. |
| **Current URL (`current_url`)** | `SourceChanged` | Reads `ICoreWebView2::Source()` (covers full navigations **and** SPA `history.pushState` / `replaceState` / `#hash` transitions). |
| **Back / Forward availability** | `HistoryChanged` | Reads `ICoreWebView2::CanGoBack()` and `CanGoForward()` directly from WebView2. |
| **Tab title (`document_title`)** | `DocumentTitleChanged` | Reads `ICoreWebView2::DocumentTitle()` (covers SPA title updates). |

- **No GPUI re-entrancy**: Every COM handler only updates `Arc<Mutex<WebNavSnapshot>>` and sets `nav_dirty.store(true, Ordering::Release)`. It never borrows GPUI `App` or `Window`.
- **16ms coalesced sync in `OveWorkbench`**: `start_coalesced_sync_loop` uses `window.spawn` so `on_sync_tick(tick, window, cx)` consumes `host.take_nav_dirty()` and updates:
  - `WebTab.url` & `TabItem.title`;
  - Editable `web_url_inputs[tab_id]` **only when the address bar is not currently focused** (never clobbering user typing);
  - Triggers `cx.notify()` to refresh the Back/Forward buttons and subtle loading dot/spinner in the warm-paper address bar.
- **Native Back / Forward / Reload**:
  - Back calls `ICoreWebView2::GoBack()`, Forward calls `ICoreWebView2::GoForward()`, Reload calls `ICoreWebView2::Reload()` (or retries initialization if `Failed`). Non-Windows platforms retain the existing fallback history.

### 3.3 Focus Handoff: Immediate Code Typing Without Stealing Subsequent Clicks

- Add a monotonic `focus_epoch: u64` on `OveWorkbench`.
- Every explicit user focus action (`activate_tab`, `open_file_by_rel_path`, `open_web_tab`, `focus_search`, `TerminalPaneEvent::Focused`, `on_editor_focused`, address bar `InputEvent::Focus`, terminal split/close) increments `focus_epoch += 1` and updates `focus_zone`.
- Switching to a Code tab (`tab_id`):
  1. Synchronously calls `release_all_webview_focus(cx)` (`focus_parent()`), hides webview (`sync_webview_visibility(cx)`), sets `focus_zone = FocusZone::Editor`, and calls `editor.focus(window, cx)` immediately.
  2. Captures `expected_epoch = self.focus_epoch` and schedules one `window.defer` post-mount verification: **only if** `this.focus_epoch == expected_epoch && this.tabs.active_id() == Some(tab_id) && this.focus_zone == FocusZone::Editor`, calls `editor.focus(window, cx)`.
  3. If the user clicked a terminal pane, search input, address bar, or another tab before the deferred frame executes, `focus_epoch` has advanced and the deferred check is a no-op—never stealing focus back.
- Re-activating an existing Web tab (`Code -> Web`): only calls `set_visible(true)` (never reloads), preserving DOM form inputs and scroll position.

### 3.4 Concurrent Local Verification Server (`scripts/verify-prototype.ps1`)

Replace the single-threaded `HttpListener` loop with a **concurrent** .NET `TcpListener` + thread-pool task handler (no Administrator privileges required) serving:

- `/` — Warm-paper page with a text input field, click counter, SPA route test links, and tall scrollable content (`~2400px`) to verify form input + scroll position persistence across `Web -> Code -> Web` switches.
- `/page2` — Standard full-reload navigation target to verify `NavigationStarting`/`NavigationCompleted`, `SourceChanged`, `HistoryChanged`, Back, Forward, and Reload.
- `/spa` — Interactive SPA page using `history.pushState` / `replaceState` / `#hash` and `document.title` updates **without** page reload, to verify `SourceChanged` + `HistoryChanged` + `DocumentTitleChanged`.
- `/slow` — Delays 8 seconds (sending progress/body asynchronously on its own thread-pool task) **without blocking concurrent requests** to `/` or `/page2`, enabling deterministic testing of:
  1. Typing & scrolling in the Code editor while `/slow` is loading;
  2. Closing the `/slow` tab mid-load and immediately opening `localhost:3000/`.

---

## 4. Verification Plan (Windows Release `ove.exe`)

After user review of code changes and GitHub Actions `windows-release` build:

1. **Search**: Type filename (`workbench.rs`) → ranked file results; type `localhost:3000` + `Enter` → opens shared-bar web tab without crashing.
2. **Loading & Focus**:
   - Load `localhost:3000/slow` → type and scroll in Code tab while loading.
   - Fill input + scroll halfway down on `localhost:3000/` → switch to Code tab → type immediately (first keystroke enters editor without extra click) → switch back to Web tab → verify input text and scroll offset remain intact.
   - Switch Web → Code and immediately click a Terminal pane → verify keyboard stays in Terminal (editor does not steal focus back).
3. **Navigation & SPA**:
   - Edit URL bar and press `Enter`, click `/page2`, click SPA `pushState` links on `/spa` → confirm address bar, loading state, tab title, and Back/Forward/Reload stay accurate without page reload on SPA routes.
4. **Two Kinds of "Close While Loading, Then Reopen"**:
   - **Kind A (Component startup / `Pending`)**: Enter `localhost:3000` and immediately close the tab while `"Initializing WebView2…"` is showing, then immediately reopen `localhost:3000` → confirm no crash, clean load, and check task/process state.
   - **Kind B (Network request in flight / `/slow`)**: Open `localhost:3000/slow`, close the tab before the 8s response finishes, then immediately open `localhost:3000/` → confirm instant concurrent load, clean behavior, and inspect WebView2 resource/process cleanup on tab close and app exit.
