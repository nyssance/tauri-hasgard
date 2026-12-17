// Without a runtime feature there is no entry point, so nothing below is reachable.
#![cfg_attr(not(any(feature = "cef", feature = "wry")), allow(dead_code, unused_imports))]

#[cfg(any(unix, windows))]
mod automation;
#[cfg(all(feature = "cef", any(unix, windows)))]
mod cef;
#[cfg(any(unix, windows))]
pub use automation::{Automation, Options, RpcError};
#[cfg(all(feature = "wry", any(unix, windows)))]
pub use automation::{init, init_with_options};
#[cfg(all(feature = "cef", any(unix, windows)))]
pub use automation::{init_cef, init_cef_with_executor};
/// The MCP server crate behind [`Automation::mcp_server`].
#[cfg(feature = "mcp")]
pub use tauri_hasgard_mcp as mcp;

pub mod diff;
mod error;
#[cfg(any(unix, windows))]
pub(crate) mod eval;
#[cfg(any(unix, windows))]
mod handler;
#[cfg(feature = "cef")]
pub mod playwright;
// JavaScript heap snapshots for `heap.snapshot`: WebKit's inspector on macOS, CDP on WebView2.
mod clipboard;
mod cookies;
pub mod downloads;
mod events;
#[cfg(any(target_os = "macos", windows))]
pub(crate) mod heap;
pub(crate) mod key;
#[cfg(target_os = "macos")]
mod macos_keyboard;
mod methods;
mod params;
pub(crate) mod protocol;
pub(crate) mod recorder;
mod video;
mod window_control;
#[cfg(windows)]
mod windows_focus;
// Native screenshot capture for the `screenshot_native` JSON-RPC method.
// macOS-only today; non-macOS callers receive `-32601`.
pub(crate) mod screenshot;
#[cfg(any(unix, windows))]
pub(crate) mod server;

pub use error::Error;

#[cfg(any(unix, windows))]
use eval::EvalEngine;
#[cfg(any(unix, windows))]
use recorder::Recorder;
#[cfg(any(unix, windows))]
use server::{EvalFn, ListWindowsFn, PressHooksRef};
#[cfg(any(unix, windows))]
use std::sync::Arc;
#[cfg(any(unix, windows))]
use tauri::Manager;

#[cfg(any(unix, windows))]
pub(crate) const BRIDGE_JS: &str = concat!(
    include_str!("../js/vendor/html-to-image.iife.js"),
    "\n",
    include_str!("../js/native-dialog.js"),
    "\n",
    include_str!("../js/bridge.js")
);

/// Answers the dialog plugin's commands in the page's own world. Part of the bridge
/// on Wry; injected into the main world by a runtime whose bridge is isolated.
#[cfg(feature = "cef")]
pub(crate) const NATIVE_DIALOG_JS: &str = include_str!("../js/native-dialog.js");

#[cfg(any(unix, windows))]
fn build_plugin<R: tauri::Runtime>(
    ipc_bridge: bool, transport: bool,
    hooks: impl Fn(&tauri::AppHandle<R>, EvalEngine) -> Result<(EvalFn, PressHooksRef), Box<dyn std::error::Error>>
    + Send
    + Sync
    + 'static,
) -> tauri::plugin::TauriPlugin<R> {
    let engine = EvalEngine::new();
    tauri::plugin::Builder::<R>::new("hasgard")
            .initialization_script(if ipc_bridge { BRIDGE_JS } else { "" })
            .on_page_load(move |webview, payload| {
                let engine = webview.state::<EvalEngine>();
                if payload.event() == tauri::webview::PageLoadEvent::Started {
                    engine.forget_window(webview.label());
                } else if ipc_bridge {
                    let Ok(nonce) = engine.begin_handshake(webview.label(), payload.url()) else { return };
                    let nonce = serde_json::Value::String(nonce);
                    let Ok(expected) = crate::eval::origin(payload.url()) else { return };
                    let expected = serde_json::Value::String(expected);
                    let script = format!("(()=>{{if(window.top!==window)return;const u=new URL(location.href);if(u.protocol+'//'+u.host!=={expected})return;window.__TAURI_INTERNALS__.invoke('plugin:hasgard|__callback',{{id:0,result:location.href,nonce:{nonce}}}).catch(e=>console.error('Hasgard handshake failed',e));}})();");
                    if let Err(error) = webview.eval(script) { tracing::error!(%error, "Failed to request automation handshake"); }
                }
            })
            .setup(move |app, _api| {
                app.manage(engine.clone());

                let identifier = sanitize_identifier(&app.config().identifier);
                let socket_path = match std::env::var_os("TAURI_HASGARD_SOCKET") {
                    Some(path) => std::path::PathBuf::from(path),
                    None => server::socket_path(&identifier),
                };

                let (eval_fn, press_hooks) = hooks(app, engine.clone())?;
                let list_fn = make_list_fn(app, !ipc_bridge);
                *engine.native.lock().expect("native hooks") = vec![
                    (window_control::METHODS, window_control::make_window_fn(app.app_handle())),
                    (cookies::METHODS, cookies::make_cookie_fn(app.app_handle())),
                    (clipboard::METHODS, clipboard::make_clipboard_fn()),
                    (events::METHODS, events::make_event_fn(app.app_handle())),
                    (downloads::METHODS, downloads::make_download_fn()),
                ];

                let recorder = Recorder::new();
                app.manage(Automation::new(engine.clone(), eval_fn.clone(), list_fn.clone(), press_hooks.clone()));
                if !transport { return Ok(()); }


                // Unix binds with the std (sync) `UnixListener`, which needs no
                // tokio runtime, so binding stays here in `setup` where a failure
                // surfaces as a hard plugin error. `run` only upgrades the
                // listener to tokio once it is already on the runtime.
                #[cfg(unix)]
                {
                    let (listener, guard) = server::bind(&socket_path).map_err(|e| {
                        tracing::error!(path = %socket_path.display(), "failed to bind socket: {e}");
                        e
                    })?;
                    tauri::async_runtime::spawn(server::run(
                        listener,
                        guard,
                        engine,
                        Some(eval_fn),
                        Some(list_fn),
                        Some(press_hooks),
                        recorder,
                    ));
                }

                // Windows' tokio `NamedPipeServer` registers with the reactor the
                // instant it is created, so the bind must run inside the spawned
                // task (which lives on the tokio runtime). Binding here in `setup`
                // panics with "there is no reactor running, must be called from
                // the context of a Tokio 1.x runtime" (#115).
                #[cfg(windows)]
                tauri::async_runtime::spawn(server::run(
                    socket_path,
                    engine,
                    Some(eval_fn),
                    Some(list_fn),
                    Some(press_hooks),
                    recorder,
                ));

                Ok(())
            })
            .on_event(|app, event| {
                if let tauri::RunEvent::WindowEvent { label, event: tauri::WindowEvent::Destroyed, .. } = event {
                    let engine = app.state::<EvalEngine>();
                    engine.forget_window(label);
                    if let Some(cleanup) = engine.cleanup.lock().expect("cleanup hook").clone()
                        && let Err(error) = cleanup(Some(label)) { tracing::error!(%error, "Hasgard window cleanup failed"); }
                    #[cfg(target_os = "macos")]
                    engine.videos.cancel_window(label);
                }
                if matches!(event, tauri::RunEvent::Exit) {
                    let engine = app.state::<EvalEngine>();
                    if let Some(cleanup) = engine.cleanup.lock().expect("cleanup hook").clone()
                        && let Err(error) = cleanup(None) { tracing::error!(%error, "Hasgard shutdown failed"); }
                    #[cfg(target_os = "macos")]
                    engine.videos.shutdown();
                }
                #[cfg(not(target_os = "macos"))]
                let _ = (app, event);
            })
            .invoke_handler(tauri::generate_handler![handler::callback, handler::__callback])
            .build()
}

/// Strip path separators and unsafe characters from the app identifier
/// so it can be safely used in a socket filename.
#[cfg(any(unix, windows))]
fn sanitize_identifier(raw: &str) -> String {
    let sanitized: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .collect();
    if sanitized.is_empty() { "default".to_owned() } else { sanitized }
}

/// Create an eval function from the app handle that evaluates JS in a webview.
///
/// If `window` is `Some(label)`, targets that specific window (error if not found).
/// If `window` is `None`, targets the conventional `main` window.
#[cfg(all(feature = "wry", any(unix, windows)))]
fn make_eval_fn<R: tauri::Runtime>(app: &tauri::AppHandle<R>, engine: EvalEngine) -> EvalFn {
    let handle = app.clone();
    Arc::new(move |window: Option<&str>, id: Option<u64>, script: server::EvalScript| {
        let target = if let Some(label) = window {
            handle.get_webview_window(label).ok_or_else(|| format!("Window '{label}' not found"))?
        } else {
            handle.get_webview_window("main").ok_or_else(|| "Window 'main' not found".to_owned())?
        };
        // Results come back via the `__callback` IPC command (see
        // EvalEngine::wrap_script). This eval is fire-and-forget; the IPC handler
        // resolves the pending request, not this closure.
        // Wry uses the application-world IPC bridge for both kinds of evaluation.
        let server::EvalScript { code: script, world: _world } = script;
        let script = match id {
            Some(id) => EvalEngine::wrap_script(id, &script, &engine.pending_nonce(id)?),
            None => script,
        };
        let url = target.url().map_err(|e| e.to_string())?;
        if url.as_str() == "about:blank" {
            return Err("AUTOMATION_NOT_READY: initial document is loading".into());
        }
        let source = engine.check_origin(target.label(), &url)?;
        if let Some(id) = id {
            engine.bind_source(id, target.label(), &source)?;
        }
        let expected = serde_json::to_string(&source).map_err(|e| e.to_string())?;
        let mismatch = if let Some(id) = id {
            let nonce = serde_json::Value::String(engine.pending_nonce(id)?);
            format!(
                "window.__TAURI_INTERNALS__.invoke('plugin:hasgard|__callback',{{id:{id},nonce:{nonce},error:'Origin changed before execution'}});"
            )
        } else {
            String::new()
        };
        // Native URL checks alone race queued WebView eval. Pin again inside JS,
        // before any requested expression or side effect executes.
        let pinned = format!(
            "(()=>{{if(window.top!==window)return;const u=new URL(location.href);if(u.protocol+'//'+u.host!=={expected}){{{mismatch}return;}}{script}}})();"
        );
        target.eval(&pinned).map_err(|e| e.to_string())
    })
}

/// Create the host hooks the `press` path needs: window focus, plus a runner
/// that executes a closure on the application's main thread.
///
/// Resolution mirrors `make_eval_fn`: explicit label first, otherwise `main`.
/// Webview capture for `screenshot_native` without a `window_id`: resolves the
/// label like `EvalFn` and renders through `WKWebView` `takeSnapshot:`.
#[cfg(all(feature = "wry", target_os = "macos"))]
fn make_snapshot_fn<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> screenshot::SnapshotFn
where
    R::Handle: tauri_runtime_wry::AsWryHandle,
{
    let handle = app.clone();
    Arc::new(move |window: Option<&str>| {
        let label = window.unwrap_or("main");
        let target = handle.get_webview_window(label).ok_or_else(|| format!("Window '{label}' not found"))?;
        screenshot::capture_wkwebview_png(&target).map_err(|err| err.to_string())
    })
}

/// `heap.snapshot`: resolves the label like `EvalFn` and snapshots that webview's heap.
#[cfg(all(feature = "wry", any(target_os = "macos", windows)))]
fn make_heap_snapshot_fn<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> heap::HeapSnapshotFn
where
    R::Handle: tauri_runtime_wry::AsWryHandle,
{
    let handle = app.clone();
    Arc::new(move |window: Option<&str>| {
        let label = window.unwrap_or("main");
        let target = handle.get_webview_window(label).ok_or_else(|| format!("Window '{label}' not found"))?;
        heap::capture(&target)
    })
}

/// `screenshot`: resolves the label like `EvalFn` and takes that webview's composited pixels.
#[cfg(all(feature = "wry", windows))]
fn make_page_capture_fn<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> screenshot::PageCaptureFn
where
    R::Handle: tauri_runtime_wry::AsWryHandle,
{
    let handle = app.clone();
    Arc::new(move |window: Option<&str>, area| {
        let label = window.unwrap_or("main");
        let target = handle.get_webview_window(label).ok_or_else(|| format!("Window '{label}' not found"))?;
        screenshot::webview2::capture(&target, area)
    })
}

#[cfg(all(feature = "wry", any(unix, windows)))]
fn make_press_hooks<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> PressHooksRef
where
    R::Handle: tauri_runtime_wry::AsWryHandle,
{
    let focus_handle = app.clone();
    // Only the macOS runner hops threads; elsewhere this handle would be an
    // unused-variable warning.
    #[cfg(target_os = "macos")]
    let main_handle = app.clone();
    Arc::new(crate::server::PressHooks {
        focus: Box::new(move |window: Option<&str>| {
            let target = if let Some(label) = window {
                focus_handle.get_webview_window(label).ok_or_else(|| format!("Window '{label}' not found"))?
            } else {
                focus_handle.get_webview_window("main").ok_or_else(|| "Window 'main' not found".to_owned())?
            };
            #[cfg(target_os = "macos")]
            macos_keyboard::focus(&target)?;
            #[cfg(windows)]
            let before = windows_focus::current();

            #[cfg(not(target_os = "macos"))]
            target.set_focus().map_err(|e| e.to_string())?;

            #[cfg(windows)]
            {
                use std::sync::mpsc;
                use tauri_runtime_wry::WebviewWryExt;
                use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC;

                let (sender, receiver) = mpsc::sync_channel(1);
                target
                    .with_wry_webview(move |webview| {
                        let result =
                            unsafe { webview.controller().MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) }
                                .map_err(|error| error.to_string());
                        sender.send(result).expect("focus result receiver must exist");
                    })
                    .map_err(|error| error.to_string())?;
                receiver
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .map_err(|error| format!("WebView focus timed out: {error}"))??;

                let hwnd = target.hwnd().map_err(|error| error.to_string())?;
                windows_focus::confirm(hwnd.0 as isize, before)?;
            }

            Ok(())
        }),
        // macOS is the only backend that constrains which thread may inject.
        // Its layout lookup reaches `TSMGetInputSourceProperty`, which asserts
        // it is on the main dispatch queue and aborts the whole process with
        // SIGTRAP when it is not — a crash, not a recoverable error.
        #[cfg(target_os = "macos")]
        run_injection: Box::new(move |label, marker, confirm, task| {
            let label = label.unwrap_or("main");
            let target = main_handle.get_webview_window(label).ok_or_else(|| server::InjectionError {
                message: format!("Window '{label}' not found"),
                started: false,
            })?;
            macos_keyboard::inject(&target.as_ref().window(), marker, confirm, task)
        }),
        // Windows' `SendInput` and the Linux X11/libei backends inject from any
        // thread, so the hop would buy nothing and cost something: it would
        // stall the UI thread for the length of the combo, and on Linux the
        // portal handshake inside `Enigo::new` can need the main loop to turn —
        // which is precisely what blocking on it prevents. Run in place.
        #[cfg(not(target_os = "macos"))]
        run_injection: Box::new(|_window, _marker, _confirm, task| {
            task().map_err(|message| server::InjectionError { message, started: true })
        }),
    })
}

/// The `CGWindowID` of a webview's host window, which is what
/// `screenshot_native` captures by.
///
/// `NSWindow.windowNumber` *is* the `CGWindowID` for on-screen windows, so this
/// is an exact lookup. The alternative — matching the CoreGraphics window list
/// by owner and title — guesses, and guesses wrong as soon as an app opens two
/// windows with the same title.
///
/// Returns `None` rather than an error when the id cannot be read: a window id
/// is a convenience field on `windows.list`, and failing to read it must not
/// take down an otherwise valid window listing.
///
/// The read hops to the main thread because `NSWindow` is `AppKit`, and `AppKit` is
/// only safe there. `windows.list` is served from the socket's tokio task, so
/// messaging the window directly would be an off-main-thread `AppKit` call — the
/// same mistake that made `press` abort the host process on a plain character.
/// This one happens not to assert today, which is exactly why it is worth not
/// relying on. `WebviewWindow::title` already blocks on the main thread the same
/// way, so this adds no new hazard to the listing path.
#[cfg(target_os = "macos")]
fn native_window_id<R: tauri::Runtime>(window: &tauri::Window<R>) -> Option<u32> {
    use objc2_app_kit::NSWindow;

    let target = window.clone();
    let (id_tx, id_rx) = std::sync::mpsc::sync_channel(1);
    window
        .run_on_main_thread(move || {
            let id = target.ns_window().ok().filter(|ptr| !ptr.is_null()).and_then(|ptr| {
                // SAFETY: `ns_window()` returns the `NSWindow *` Tauri holds for
                // this webview, valid for as long as the window is alive — which
                // it is, since we are iterating the live window map. The pointer
                // is only borrowed for the duration of this read, on the thread
                // that owns it, and never stored.
                let ns_window: &NSWindow = unsafe { &*ptr.cast::<NSWindow>() };
                u32::try_from(ns_window.windowNumber()).ok()
            });
            // A closed receiver means the listing already gave up waiting; the
            // id is optional, so there is nothing to report.
            let _ = id_tx.send(id);
        })
        .ok()?;
    // Bounded so a wedged main thread degrades the listing to "no id" instead
    // of hanging the whole `windows.list` call.
    id_rx.recv_timeout(std::time::Duration::from_secs(2)).ok().flatten()
}

#[cfg(all(any(unix, windows), not(target_os = "macos")))]
fn native_window_id<R: tauri::Runtime>(_window: &tauri::Window<R>) -> Option<u32> {
    None
}

/// Create a list function that enumerates all available webview windows.
#[cfg(any(unix, windows))]
fn make_list_fn<R: tauri::Runtime>(app: &tauri::AppHandle<R>, include_children: bool) -> ListWindowsFn {
    let handle = app.clone();
    Arc::new(move || {
        let windows: std::collections::BTreeMap<_, _> = handle
            .webviews()
            .into_iter()
            .filter(|(label, _)| include_children || handle.get_webview_window(label).is_some())
            .collect();
        // Keep stable ordering for clients and snapshots.
        let list: Result<Vec<serde_json::Value>, String> = windows
            .iter()
            .filter_map(|(label, wv)| {
                // A window may close between being enumerated and being read. It is then no
                // longer one of the application's windows and is left out; a window that is
                // still there and cannot be read is an error.
                let read = wv
                    .url()
                    .map_err(|error| format!("Failed to read URL for window '{label}': {error}"))
                    .and_then(|url| {
                        let title = wv
                            .window()
                            .title()
                            .map_err(|error| format!("Failed to read title for window '{label}': {error}"))?;
                        Ok((url, title))
                    });
                let (url, title) = match read {
                    Ok(read) => read,
                    Err(_) if handle.get_webview(label).is_none() => return None,
                    Err(error) => return Some(Err(error)),
                };
                let mut entry = serde_json::json!({
                    "label": label,
                    "window_label": wv.window().label(),
                    "url": url.to_string(),
                    "title": title,
                });
                // Present only where native capture exists, so a client can tell
                // "this platform cannot capture natively" from "this window has
                // no id" without a second probe.
                if let Some(native_id) = native_window_id(&wv.window()) {
                    entry["native_id"] = serde_json::json!(native_id);
                }
                Some(Ok(entry))
            })
            .collect();
        Ok(serde_json::json!({"windows": list?}))
    })
}

#[cfg(test)]
mod tests {
    #[cfg(any(unix, windows))]
    #[test]
    fn bridge_js_contains_html_to_image_and_hasgard() {
        let js = super::BRIDGE_JS;
        assert!(js.contains("htmlToImage"), "BRIDGE_JS must include the html-to-image IIFE bundle");
        assert!(js.contains("window.__HASGARD__"), "BRIDGE_JS must include the hasgard bridge");
        let html_idx = js.find("htmlToImage").expect("htmlToImage missing");
        let hasgard_idx = js.find("window.__HASGARD__").expect("window.__HASGARD__ missing");
        assert!(html_idx < hasgard_idx, "html-to-image must be injected before hasgard bridge code");
    }

    /// The plugin embeds `bridge.js` at build time, so this guards that the
    /// embedded copy is the real click implementation and not a stale or
    /// truncated asset.
    ///
    /// It asserts on source order only where source order *is* the behaviour:
    /// the five dispatch calls run top to bottom inside one function. What each
    /// call produces at runtime is covered by `bridge.click.test.mjs`, which
    /// executes the code rather than reading it -- so anything this file could
    /// only check by matching exact whitespace belongs there, not here. An
    /// earlier version pinned indentation and broke the moment the gesture was
    /// wrapped in a loop, without any behaviour having changed.
    #[cfg(any(unix, windows))]
    #[test]
    fn bridge_click_dispatches_pointer_sequence() {
        let js = super::BRIDGE_JS;
        let scroll_idx = js
            .find(r#"el.scrollIntoView({ behavior: "instant", block: "center", inline: "center" })"#)
            .expect("click must scroll the target into view");
        let pointer_down_idx = js
            .find(r#"dispatchPointerEvent(el, "pointerdown""#)
            .expect("click must dispatch pointerdown for Radix triggers");
        let mouse_down_idx = js.find(r#"MouseEvent("mousedown""#).expect("click must keep mousedown compatibility");
        let pointer_up_idx = js
            .find(r#"dispatchPointerEvent(el, "pointerup""#)
            .expect("click must dispatch pointerup for Radix triggers");
        let mouse_up_idx = js.find(r#"MouseEvent("mouseup""#).expect("click must keep mouseup compatibility");
        let click_idx = js.find(r#"dispatchPointerEvent(el, "click""#).expect("click must dispatch as a pointer event");

        assert!(
            scroll_idx < pointer_down_idx
                && pointer_down_idx < mouse_down_idx
                && mouse_down_idx < pointer_up_idx
                && pointer_up_idx < mouse_up_idx
                && mouse_up_idx < click_idx,
            "click must dispatch pointerdown -> mousedown -> pointerup -> mouseup -> click"
        );
        assert!(js.contains(r#"pointerType: "mouse""#), "pointer events must include mouse pointer metadata");
        assert!(js.contains("const rect = el.getBoundingClientRect()"), "click must measure the target");

        // Both compatibility events stay behind the pointerdown gate. Matched
        // without surrounding whitespace so that reindenting cannot fail this.
        let gated = js.matches("if (pointerDownOk) {").count();
        assert!(gated >= 2, "mousedown and mouseup must each sit behind a pointerDownOk gate, found {gated}");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn bridge_scroll_handles_top_and_bottom_directions() {
        let js = super::BRIDGE_JS;
        assert!(js.contains(r#"if (dir === "top")"#), "scroll must handle direction \"top\"");
        assert!(js.contains(r#"if (dir === "bottom")"#), "scroll must handle direction \"bottom\"");
        assert!(
            js.contains("target.scrollTo(view.scrollX, 0)"),
            "scroll top on the document's window must preserve its scrollX and set Y=0"
        );
        assert!(
            js.contains("target.scrollTo(view.scrollX, Math.max(0, max))"),
            "scroll bottom on the document's window must preserve its scrollX and clamp negative max"
        );
        assert!(
            js.contains("Math.max(")
                && js.contains("docEl ? docEl.scrollHeight : 0")
                && js.contains("body ? body.scrollHeight : 0"),
            "scroll bottom on window must use Math.max(documentElement.scrollHeight, body.scrollHeight) for quirks-mode safety"
        );
        assert!(
            js.contains("docEl ? docEl.clientHeight : view.innerHeight"),
            "scroll bottom on window must subtract docEl.clientHeight (excludes horizontal scrollbar) instead of window.innerHeight"
        );
        assert!(
            js.contains("String(dir).slice(0, 64)"),
            "scroll error message must cap user-supplied direction length"
        );
        assert!(js.contains("target.scrollTop = 0"), "scroll top on element must set scrollTop = 0");
        assert!(
            js.contains("target.scrollTop = Math.max(0, target.scrollHeight - target.clientHeight)"),
            "scroll bottom on element must use scrollHeight - clientHeight (not raw scrollHeight)"
        );
        assert!(
            js.contains("Unknown scroll direction:"),
            "scroll must throw on unknown direction instead of silently no-op"
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn bridge_eval_auto_wraps_top_level_await() {
        // #79: top-level `await` in user scripts must compile via the
        // async-IIFE fallback stages instead of crashing with an opaque
        // SyntaxError from indirect eval.
        let js = super::BRIDGE_JS;
        assert!(js.contains("function evalScript("), "BRIDGE_JS must define evalScript");
        assert!(
            js.contains(r"return (async () => (\n${script}\n))()"),
            "evalScript must include the async-expression compile stage (#79)"
        );
        assert!(
            js.contains("hasTopLevelAwait(script)"),
            "evalScript must guard the async fallbacks with hasTopLevelAwait (#79)"
        );
        assert!(
            js.contains(r"return (async () => {\n${script}\n})()"),
            "evalScript must include the async-statement IIFE fallback (#79)"
        );
        assert!(js.contains("function hasTopLevelAwait("), "BRIDGE_JS must define the hasTopLevelAwait helper (#79)");
        assert!(
            js.contains("top-level await detected but the script could not be auto-wrapped"),
            "evalScript must surface a clear error when auto-wrap fails (#79)"
        );

        // Stage ordering: expression compile must precede the async fallbacks,
        // and the async-expression stage must precede the indirect-eval path.
        // Match generated function bodies without depending on source whitespace
        // or on how the surrounding JavaScript string is quoted.
        let evalscript_idx = js.find("function evalScript(").expect("evalScript missing");
        let body = &js[evalscript_idx..];
        let expr_idx = body.find(r"return (\n${script}\n)").expect("stage 1 expression compile missing");
        let async_expr_idx =
            body.find(r"return (async () => (\n${script}\n))()").expect("stage 2 async-expression compile missing");
        let async_stmt_idx =
            body.find(r"return (async () => {\n${script}\n})()").expect("stage 3 async-statement IIFE missing");
        let indirect_idx = body.find("indirectEval = eval").expect("indirect eval fallback missing");
        assert!(expr_idx < async_expr_idx, "expression compile must precede async-expression fallback");
        assert!(async_expr_idx < async_stmt_idx, "async-expression must precede async-statement fallback");
        assert!(
            async_stmt_idx < indirect_idx,
            "async-statement IIFE must precede plain indirect eval (await guard runs first)"
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn bridge_native_value_setter_picks_prototype_per_element() {
        // #85: `fill` and `type` on a <textarea> threw
        // "The HTMLInputElement.value setter can only be used on instances of HTMLInputElement"
        // because the old code used
        //   Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")
        //   || Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value");
        // The first descriptor is always truthy, so the textarea branch was unreachable
        // and the input setter was applied to a textarea, violating the WebIDL brand check.
        let js = super::BRIDGE_JS;

        assert!(
            js.contains("function nativeValueSetter("),
            "BRIDGE_JS must define a nativeValueSetter helper that picks the prototype based on the element (#85)"
        );

        // The helper must use the element's actual prototype to support input,
        // textarea, and select uniformly without violating the brand check.
        assert!(
            js.contains("Object.getPrototypeOf(el)"),
            "nativeValueSetter must derive the prototype from the element instance (#85)"
        );

        // Buggy short-circuit must be gone from fill/typeText.
        let buggy_pattern = "Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, \"value\") ||";
        assert!(
            !js.contains(buggy_pattern),
            "fill/typeText must not use the `HTMLInputElement.prototype || HTMLTextAreaElement.prototype` short-circuit (#85)"
        );

        // Bound each function body by the start of the next `function ` declaration
        // (or end-of-string), so the slice is immune to brace indentation changes
        // and to nested blocks closing with the same brace pattern.
        // ASCII needles → `find()` returns offsets that are valid UTF-8 char boundaries.
        let body_of = |fn_decl: &str| -> &str {
            let start = js.find(fn_decl).unwrap_or_else(|| panic!("{fn_decl} missing"));
            let after = start + fn_decl.len();
            let end = js[after..].find("\n  function ").map_or(js.len(), |off| after + off);
            &js[start..end]
        };

        let fill_body = body_of("function fill(params)");
        let type_body = body_of("function typeText(params)");
        let select_body = body_of("function select(params)");

        assert!(fill_body.contains("nativeValueSetter("), "fill must call nativeValueSetter (#85)");
        assert!(type_body.contains("nativeValueSetter("), "typeText must call nativeValueSetter (#85)");
        assert!(
            select_body.contains("nativeValueSetter("),
            "select must call nativeValueSetter (#85) so a future textarea-style brand-check bug cannot reappear in any setter handler"
        );

        // The pre-refactor `select` relied on the WebIDL brand check to reject
        // non-<select> targets implicitly. The helper drops that guarantee, so
        // `select` must keep an explicit guard to fail fast on misrouted
        // selectors instead of silently writing `value` on an unrelated
        // element. The guard must be realm-safe (tag-based, not `instanceof`),
        // because `nativeValueSetter` was added specifically to support
        // elements coming from another window/iframe realm.
        assert!(
            select_body.contains("select requires a <select> element"),
            "select must explicitly reject non-<select> targets after the nativeValueSetter refactor (#85)"
        );
        assert!(
            !select_body.contains("instanceof HTMLSelectElement"),
            "select guard must be realm-safe — `instanceof HTMLSelectElement` rejects valid <select> elements from another realm, which contradicts the cross-realm support that motivated nativeValueSetter (#85)"
        );

        // Helper must be defined before its callers (hoisting works for `function`
        // declarations, but ordering keeps the source readable for reviewers).
        let fill_idx = js.find("function fill(params)").expect("fill function missing");
        let helper_idx = js.find("function nativeValueSetter(").expect("nativeValueSetter helper missing");
        assert!(helper_idx < fill_idx, "nativeValueSetter must be declared before fill (#85)");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn bridge_role_map_maps_paragraph_and_keeps_it_noninteractive() {
        // #109: <p> text (e.g. the default Tauri template greeting rendered in
        // a <p>) was dropped from snapshots because ROLE_MAP had no P entry, so
        // getRole returned null and walk() never emitted the node.
        let js = super::BRIDGE_JS;

        assert!(
            js.contains("P: \"paragraph\""),
            "ROLE_MAP must map P to \"paragraph\" so snapshot includes <p> text (#109)"
        );

        // The paragraph role must stay non-interactive so `snapshot --interactive`
        // still excludes <p>. Verify INTERACTIVE_ROLES does not list it.
        let set_start = js.find("INTERACTIVE_ROLES = new Set([").expect("INTERACTIVE_ROLES set missing");
        let set_body = &js[set_start..];
        let set_end = set_body.find("])").expect("INTERACTIVE_ROLES set unterminated");
        assert!(
            !set_body[..set_end].contains("\"paragraph\""),
            "paragraph must stay out of INTERACTIVE_ROLES so interactive snapshots still exclude <p> (#109)"
        );
    }
}
