use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;

/// Error types for eval operations.
#[derive(Debug, thiserror::Error)]
pub(crate) enum EvalError {
    #[error("eval timed out after {0:?}")]
    Timeout(Duration),
    #[error("JavaScript error: {0}")]
    JsError(String),
    #[error("eval channel closed unexpectedly")]
    ChannelClosed,
}

struct Pending {
    nonce: String,
    #[cfg_attr(not(feature = "cef"), allow(dead_code))]
    deadline: std::time::Instant,
    sender: oneshot::Sender<Result<serde_json::Value, String>>,
    source: Option<(String, String)>,
}
type PendingMap = HashMap<u64, Pending>;
pub(crate) type CancelFn = Arc<dyn Fn(&str, bool) -> Result<(), String> + Send + Sync>;
pub(crate) type CleanupFn = Arc<dyn Fn(Option<&str>) -> Result<(), String> + Send + Sync>;
/// A native operation: webview label, method, params.
pub(crate) type NativeFn = Arc<
    dyn Fn(Option<&str>, &str, &serde_json::Value) -> Result<serde_json::Value, crate::protocol::RpcError>
        + Send
        + Sync,
>;
/// The methods a native hook answers, and the hook.
pub(crate) type NativeHook = (&'static [&'static str], NativeFn);
pub(crate) type ActionFn =
    Arc<dyn Fn(Option<&str>, &str, serde_json::Value) -> Result<serde_json::Value, String> + Send + Sync>;

pub(crate) fn origin(url: &tauri::Url) -> Result<String, String> {
    let host = url.host_str().ok_or_else(|| "Opaque origins are not supported for automation".to_owned())?;
    let port = url.port().map_or_else(String::new, |port| format!(":{port}"));
    Ok(format!("{}://{host}{port}", url.scheme()))
}

struct PendingGuard<'a> {
    pending: &'a Mutex<PendingMap>,
    id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.pending.lock().expect("pending lock poisoned").remove(&self.id);
    }
}

/// Engine for executing JS in a `WebView` and resolving eval results delivered via the `__callback` IPC command.
///
/// The core ADR-001 pattern: wrap script in try/catch + return a callback payload,
/// await the result on a oneshot channel with timeout.
#[derive(Clone)]
pub(crate) struct EvalEngine {
    pending: Arc<Mutex<PendingMap>>,
    #[cfg(target_os = "macos")]
    pub(crate) videos: Arc<crate::video::Videos>,
    next_id: Arc<AtomicU64>,
    pub(crate) cef: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) action: Arc<Mutex<Option<ActionFn>>>,
    /// Console, network observation and routing owned by the runtime when the page bridge cannot see the main world.
    pub(crate) observe: Arc<Mutex<Option<ActionFn>>>,
    #[cfg(feature = "cef")]
    pub(crate) executor: Arc<Mutex<Option<crate::playwright::ExecutorCommand>>>,
    pub(crate) cancel: Arc<Mutex<Option<CancelFn>>>,
    /// Operations the page cannot perform — native windows, the cookie store — keyed by method.
    pub(crate) native: Arc<Mutex<Vec<NativeHook>>>,
    pub(crate) cleanup: Arc<Mutex<Option<CleanupFn>>>,
    allowed: Arc<Mutex<HashMap<String, String>>>,
    handshakes: Arc<Mutex<HashMap<String, (String, String)>>>,
    last_snapshot: Arc<Mutex<HashMap<String, serde_json::Value>>>,
}

impl EvalEngine {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(target_os = "macos")]
            videos: Arc::default(),
            next_id: Arc::new(AtomicU64::new(1)),
            cef: Arc::default(),
            action: Arc::default(),
            observe: Arc::default(),
            cancel: Arc::default(),
            native: Arc::default(),
            cleanup: Arc::default(),
            #[cfg(feature = "cef")]
            executor: Arc::default(),
            allowed: Arc::new(Mutex::new(HashMap::new())),
            handshakes: Arc::default(),
            last_snapshot: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Keep each window's baseline separate; an omitted label denotes main, exactly
    /// as it does in the host's eval routing. A frame is a document of its own, so it
    /// keeps a baseline of its own: comparing it with the page around it would report
    /// every element as changed.
    pub fn store_frame_snapshot(
        &self, window: Option<&str>, frame: Option<&serde_json::Value>, value: &serde_json::Value,
    ) {
        self.last_snapshot
            .lock()
            .expect("last_snapshot lock poisoned")
            .insert(Self::snapshot_key(window, frame), value.clone());
    }

    pub fn get_last_frame_snapshot(
        &self, window: Option<&str>, frame: Option<&serde_json::Value>,
    ) -> Option<serde_json::Value> {
        self.last_snapshot.lock().expect("last_snapshot lock poisoned").get(&Self::snapshot_key(window, frame)).cloned()
    }

    fn snapshot_key(window: Option<&str>, frame: Option<&serde_json::Value>) -> String {
        let window = window.unwrap_or("main");
        match frame.filter(|frame| !frame.is_null()) {
            // One selector may be sent bare or as a list of one; both name the same frame.
            Some(serde_json::Value::String(selector)) => format!("{window}\n{}", serde_json::json!([selector])),
            // A line break cannot occur in a window label, so it keeps the two parts apart.
            Some(frame) => format!("{window}\n{frame}"),
            None => window.to_owned(),
        }
    }

    /// Register a pending eval request. Returns the ID and a receiver.
    #[cfg(test)]
    pub fn register(&self) -> (u64, oneshot::Receiver<Result<serde_json::Value, String>>) {
        self.register_with_timeout(Duration::from_secs(10))
    }

    pub fn register_with_timeout(
        &self, timeout: Duration,
    ) -> (u64, oneshot::Receiver<Result<serde_json::Value, String>>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().expect("pending lock poisoned").insert(
            id,
            Pending {
                sender: tx,
                source: None,
                nonce: uuid::Uuid::new_v4().to_string(),
                deadline: std::time::Instant::now() + timeout,
            },
        );
        (id, rx)
    }

    /// Resolve a pending eval by ID from a `__callback` IPC payload.
    pub fn resolve(&self, id: u64, result: Result<serde_json::Value, String>) {
        let sender = self.pending.lock().expect("pending lock poisoned").remove(&id);

        match sender {
            Some(tx) => {
                let _ = tx.sender.send(result);
            }
            None => {
                tracing::warn!(id, "resolve called for unknown eval ID");
            }
        }
    }

    /// Only ACL-authorized IPC callbacks may establish an automation origin.
    pub fn authorize(&self, window: &str, url: &tauri::Url) -> Result<(), String> {
        self.allowed.lock().expect("allowed lock poisoned").insert(window.to_owned(), origin(url)?);
        Ok(())
    }

    pub fn begin_handshake(&self, window: &str, url: &tauri::Url) -> Result<String, String> {
        let source = origin(url)?;
        let nonce = uuid::Uuid::new_v4().to_string();
        self.handshakes.lock().expect("handshake lock poisoned").insert(window.into(), (nonce.clone(), source));
        Ok(nonce)
    }

    pub fn complete_handshake(&self, window: &str, url: &tauri::Url, nonce: Option<&str>) -> Result<(), String> {
        let source = origin(url)?;
        let mut handshakes = self.handshakes.lock().expect("handshake lock poisoned");
        if !handshakes.get(window).is_some_and(|(token, expected)| nonce == Some(token.as_str()) && &source == expected)
        {
            return Err("Invalid or stale handshake".into());
        }
        handshakes.remove(window);
        self.authorize(window, url)
    }

    #[cfg(any(feature = "wry", test))]
    pub fn check_origin(&self, window: &str, url: &tauri::Url) -> Result<String, String> {
        let source = origin(url)?;
        if self.allowed.lock().expect("allowed lock poisoned").get(window).is_none_or(|allowed| allowed != &source) {
            return Err(format!(
                "AUTOMATION_NOT_READY: Automation origin {source} has not completed an ACL-authorized handshake for window '{window}'"
            ));
        }
        Ok(source)
    }

    pub fn bind_source(&self, id: u64, window: &str, source: &str) -> Result<(), String> {
        let mut pending = self.pending.lock().expect("pending lock poisoned");
        let request = pending.get_mut(&id).ok_or_else(|| "Eval request already expired".to_owned())?;
        request.source = Some((window.to_owned(), source.to_owned()));
        Ok(())
    }

    pub fn resolve_from(
        &self, id: u64, window: &str, url: &tauri::Url, nonce: Option<&str>, result: Result<serde_json::Value, String>,
    ) {
        let mut pending = self.pending.lock().expect("pending lock poisoned");
        let Some(request) = pending.get(&id) else { return };
        if nonce != Some(request.nonce.as_str()) {
            return;
        }
        let Some((expected_window, expected_origin)) = &request.source else { return };
        // Another window cannot consume or forge the pending result.
        if expected_window != window {
            return;
        }
        let result = match origin(url) {
            Ok(actual) if &actual == expected_origin => result,
            _ => Err("Window origin changed while automation was pending".to_owned()),
        };
        if let Some(request) = pending.remove(&id) {
            let _ = request.sender.send(result);
        }
    }

    #[cfg(feature = "cef")]
    pub fn remaining(&self, id: u64) -> Result<Duration, String> {
        let pending = self.pending.lock().expect("pending lock poisoned");
        let request = pending.get(&id).ok_or("Eval request was cancelled")?;
        let remaining = request.deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() { Err("Eval request expired".into()) } else { Ok(remaining) }
    }

    #[cfg(feature = "wry")]
    pub fn pending_nonce(&self, id: u64) -> Result<String, String> {
        self.pending
            .lock()
            .expect("pending lock poisoned")
            .get(&id)
            .map(|p| p.nonce.clone())
            .ok_or_else(|| "Eval request was cancelled before execution".to_owned())
    }

    #[cfg(test)]
    pub fn nonce(&self, id: u64) -> String {
        self.pending.lock().expect("pending lock poisoned").get(&id).expect("registered request").nonce.clone()
    }

    pub fn forget_window(&self, window: &str) {
        self.handshakes.lock().expect("handshake lock poisoned").remove(window);
        self.allowed.lock().expect("allowed lock poisoned").remove(window);
        let frames = format!("{window}\n");
        self.last_snapshot
            .lock()
            .expect("snapshot lock poisoned")
            .retain(|key, _| key != window && !key.starts_with(&frames));
        let mut pending = self.pending.lock().expect("pending lock poisoned");
        let ids: Vec<u64> = pending
            .iter()
            .filter(|(_, p)| p.source.as_ref().is_some_and(|(label, _)| label == window))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(request) = pending.remove(&id) {
                let _ = request.sender.send(Err("Window was destroyed".into()));
            }
        }
    }

    /// Wrap a user script in the ADR-001 callback pattern.
    ///
    /// `WebView` eval result callbacks are not reliable across platforms and CI
    /// modes, so the script `await`s the result and delivers it back through the
    /// `__callback` IPC command, which dispatches fine from eval-injected code.
    ///
    /// Normalizes `undefined` results to `null` (string `"null"`) so Tauri does
    /// not drop the `result` field — otherwise a void expression (e.g.,
    /// `element.click()`) would cause the handler to log a bogus "neither
    /// result nor error" warning (#48).
    #[cfg(any(feature = "wry", test))]
    #[must_use]
    pub fn wrap_script(id: u64, script: &str, nonce: &str) -> String {
        let nonce = serde_json::to_string(nonce).expect("string serializes");
        format!(
            "(async()=>{{try{{let __r=await({script});\
             await window.__TAURI_INTERNALS__.invoke('plugin:hasgard|__callback',\
             {{id:{id},result:__r===undefined?'null':JSON.stringify(__r),nonce:{nonce}}});\
             }}catch(__e){{await window.__TAURI_INTERNALS__.invoke('plugin:hasgard|__callback',\
             {{id:{id},error:(__e&&__e.message)||String(__e),nonce:{nonce}}});}}}})();"
        )
    }

    /// Wait for a pending eval result with timeout.
    /// Cleans up on every exit, including cancellation of the waiting task.
    pub async fn wait(
        &self, id: u64, rx: oneshot::Receiver<Result<serde_json::Value, String>>, timeout: Duration,
    ) -> Result<serde_json::Value, EvalError> {
        let _pending = PendingGuard { pending: &self.pending, id };
        let result = tokio::time::timeout(timeout, rx).await;

        match result {
            Ok(Ok(inner)) => inner.map_err(EvalError::JsError),
            Ok(Err(_)) => Err(EvalError::ChannelClosed),
            Err(_) => Err(EvalError::Timeout(timeout)),
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn callbacks_are_bound_to_window_and_origin() {
        let engine = super::EvalEngine::new();
        let a = tauri::Url::parse("http://localhost:3000/a").expect("url");
        let same = tauri::Url::parse("http://localhost:3000/b").expect("url");
        let other = tauri::Url::parse("http://localhost:3001/a").expect("url");
        assert!(engine.check_origin("main", &a).is_err());
        engine.authorize("main", &a).expect("hello");
        assert!(engine.check_origin("settings", &a).is_err());
        assert!(engine.check_origin("main", &other).is_err());
        let (id, mut rx) = engine.register();
        engine.bind_source(id, "main", &super::origin(&a).expect("origin")).expect("bind");
        engine.resolve_from(id, "settings", &a, Some(&engine.nonce(id)), Ok(serde_json::json!("forged")));
        assert!(matches!(rx.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));
        engine.resolve_from(id, "main", &a, Some("forged"), Ok(serde_json::json!("forged")));
        assert!(matches!(rx.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));
        engine.resolve_from(id, "main", &same, Some(&engine.nonce(id)), Ok(serde_json::json!("correct")));
        assert_eq!(rx.await.expect("callback").expect("result"), "correct");
        let (id, rx) = engine.register();
        engine.bind_source(id, "main", &super::origin(&a).expect("origin")).expect("bind");
        engine.resolve_from(id, "main", &other, Some(&engine.nonce(id)), Ok(serde_json::json!("late")));
        assert!(rx.await.expect("callback").is_err());
        assert!(super::origin(&tauri::Url::parse("data:text/plain,hi").expect("url")).is_err());
    }

    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn window_destruction_revokes_authorization_and_pending_work() {
        let engine = EvalEngine::new();
        let url = tauri::Url::parse("tauri://localhost/").expect("test operation succeeds");
        engine.authorize("main", &url).expect("test operation succeeds");
        let (id, rx) = engine.register();
        engine
            .bind_source(id, "main", &origin(&url).expect("test operation succeeds"))
            .expect("test operation succeeds");
        engine.forget_window("main");
        assert!(engine.check_origin("main", &url).is_err());
        assert_eq!(rx.await.expect("test operation succeeds"), Err("Window was destroyed".into()));
    }

    #[test]
    fn handshake_is_single_use_and_latest_navigation_only() {
        let engine = EvalEngine::new();
        let a = tauri::Url::parse("https://example.com/a").expect("url");
        let b = tauri::Url::parse("https://other.example/b").expect("url");
        let old = engine.begin_handshake("main", &a).expect("begin");
        let latest = engine.begin_handshake("main", &b).expect("begin");
        assert!(engine.complete_handshake("main", &a, Some(&old)).is_err());
        assert!(engine.complete_handshake("settings", &b, Some(&latest)).is_err());
        assert!(engine.complete_handshake("main", &a, Some(&latest)).is_err());
        engine.complete_handshake("main", &b, Some(&latest)).expect("complete");
        assert!(engine.complete_handshake("main", &b, Some(&latest)).is_err());
        assert!(engine.check_origin("main", &b).is_ok());
        assert!(engine.check_origin("main", &a).is_err());
        engine.forget_window("main");
        assert!(engine.check_origin("main", &b).is_err());
    }

    #[test]
    fn test_new_starts_at_id_1() {
        let engine = EvalEngine::new();
        let (id, _rx) = engine.register();
        assert_eq!(id, 1);
    }

    #[test]
    fn test_ids_increment() {
        let engine = EvalEngine::new();
        let (id1, _) = engine.register();
        let (id2, _) = engine.register();
        assert_eq!(id2, id1 + 1);
    }

    #[tokio::test]
    async fn test_resolve_success() {
        let engine = EvalEngine::new();
        let (id, rx) = engine.register();
        engine.resolve(id, Ok(json!(42)));
        let result = rx.await.expect("resolve channel dropped");
        assert_eq!(result, Ok(json!(42)));
    }

    #[tokio::test]
    async fn test_resolve_js_error() {
        let engine = EvalEngine::new();
        let (id, rx) = engine.register();
        engine.resolve(id, Err("ReferenceError: x is not defined".to_owned()));
        let result = rx.await.expect("resolve channel dropped");
        assert!(result.is_err());
    }

    #[test]
    fn test_resolve_unknown_id_no_panic() {
        let engine = EvalEngine::new();
        engine.resolve(999, Ok(json!(null)));
    }

    #[tokio::test]
    async fn test_wait_timeout_cleans_pending() {
        tokio::time::pause();
        let engine = EvalEngine::new();
        let (id, rx) = engine.register();
        let result = engine.wait(id, rx, Duration::from_secs(1)).await;
        assert!(matches!(result, Err(EvalError::Timeout(_))));
        // Verify pending entry was cleaned up
        assert!(!engine.pending.lock().expect("lock").contains_key(&id));
    }

    #[tokio::test]
    async fn cancelled_wait_removes_its_pending_sender() {
        let engine = EvalEngine::new();
        let (id, rx) = engine.register();
        let mut waiting = Box::pin(engine.wait(id, rx, Duration::from_secs(30)));
        let waker = std::task::Waker::noop();
        let mut context = std::task::Context::from_waker(waker);
        assert!(matches!(std::future::Future::poll(waiting.as_mut(), &mut context), std::task::Poll::Pending));
        drop(waiting);
        assert!(!engine.pending.lock().expect("lock").contains_key(&id));
    }

    #[tokio::test]
    async fn test_wait_success() {
        let engine = EvalEngine::new();
        let (id, rx) = engine.register();
        engine.resolve(id, Ok(json!({"title": "hello"})));
        let result = engine.wait(id, rx, Duration::from_secs(10)).await;
        assert_eq!(result.expect("wait succeeds"), json!({"title": "hello"}));
    }

    #[tokio::test]
    async fn test_wait_js_error() {
        let engine = EvalEngine::new();
        let (id, rx) = engine.register();
        engine.resolve(id, Err("boom".to_owned()));
        let result = engine.wait(id, rx, Duration::from_secs(10)).await;
        assert!(matches!(result, Err(EvalError::JsError(ref m)) if m == "boom"));
    }

    #[test]
    fn test_wrap_script_contains_id_and_code() {
        let script = EvalEngine::wrap_script(42, "document.title", "test-nonce");
        assert!(script.contains("42"));
        assert!(script.contains("document.title"));
        assert!(script.contains("await("));
        assert!(script.contains("try"));
        assert!(script.contains("catch"));
    }

    // #110/#126: The wrapped script must await the JavaScript result and send it
    // through `__callback`, avoiding native eval result callbacks entirely.
    #[test]
    fn test_wrap_script_uses_ipc_callback_delivery() {
        let script = EvalEngine::wrap_script(7, "document.title", "test-nonce");
        assert!(
            script.contains("__TAURI_INTERNALS__.invoke('plugin:hasgard|__callback'"),
            "wrapped script must send eval results through __callback IPC; got: {script}"
        );
        assert!(script.contains("{id:7,result:"));
        assert!(script.contains("{id:7,error:"));
        assert!(
            !script.contains("return {id:7,result:"),
            "wrapped script must not return a native eval completion payload; got: {script}"
        );
    }

    #[test]
    fn test_wrap_script_normalizes_undefined_to_null() {
        // #48: A JS expression returning undefined must not cause the handler
        // to log "callback received with neither result nor error". The wrapper
        // converts undefined → the string "null" so Tauri keeps the `result`
        // field populated.
        let script = EvalEngine::wrap_script(1, "element.click()", "test-nonce");
        assert!(
            script.contains("__r===undefined?'null':JSON.stringify(__r)"),
            "wrapped script must normalize undefined to the string 'null'; got: {script}"
        );
    }

    #[test]
    fn test_last_snapshot_none_initially() {
        let engine = EvalEngine::new();
        assert!(engine.get_last_frame_snapshot(None, None).is_none());
    }

    #[test]
    fn test_store_and_retrieve_snapshot() {
        let engine = EvalEngine::new();
        let value = json!({"elements": [{"ref": "e1", "role": "button", "depth": 1}]});
        engine.store_frame_snapshot(None, None, &value);
        let retrieved = engine.get_last_frame_snapshot(Some("main"), None);
        assert_eq!(retrieved, Some(value));
        assert!(engine.get_last_frame_snapshot(Some("settings"), None).is_none());
        engine.store_frame_snapshot(Some("settings"), None, &json!({"elements": []}));
        assert_ne!(engine.get_last_frame_snapshot(None, None), engine.get_last_frame_snapshot(Some("settings"), None));
    }

    #[test]
    fn a_frame_keeps_a_baseline_apart_from_its_page() {
        let engine = EvalEngine::new();
        let frame = json!(["#pane"]);
        let inner = json!({"elements": [{"ref": "e1", "role": "button", "depth": 1}]});
        engine.store_frame_snapshot(None, Some(&frame), &inner);
        assert!(engine.get_last_frame_snapshot(None, None).is_none());
        // A null frame is the page itself, as an omitted one is.
        assert!(engine.get_last_frame_snapshot(None, Some(&serde_json::Value::Null)).is_none());
        assert_eq!(engine.get_last_frame_snapshot(Some("main"), Some(&frame)), Some(inner));
        assert!(engine.get_last_frame_snapshot(None, Some(&json!(["#other"]))).is_none());
        assert!(engine.get_last_frame_snapshot(None, Some(&json!("#pane"))).is_some());
    }
}
