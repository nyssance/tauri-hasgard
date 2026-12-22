use tauri::Manager;

fn child(app: &tauri::AppHandle) -> Result<(), String> {
    let host = app.get_window("main").ok_or("main missing")?;
    let url = std::env::var("HASGARD_CEF_GUEST_URL").map_err(|_| "HASGARD_CEF_GUEST_URL is required")?;
    host.add_child(
        tauri::webview::WebviewBuilder::new(
            "guest",
            tauri::WebviewUrl::External(url.parse().map_err(|e| format!("Invalid guest URL: {e}"))?),
        )
        .position(tauri::LogicalPosition::new(16.0, 180.0))
        .size(tauri::LogicalSize::new(760.0, 430.0))
        // A webview reports its downloads only to the handler it was built with.
        .on_download(tauri_plugin_hasgard::downloads::observer()),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}
#[tauri::command]
fn recreate_guest(app: tauri::AppHandle) -> Result<(), String> {
    if let Some(view) = app.get_webview("guest") {
        view.close().map_err(|e| e.to_string())?;
    }
    child(&app)
}
#[tauri::command]
fn close_guest(app: tauri::AppHandle) -> Result<(), String> {
    app.get_webview("guest").ok_or("guest missing")?.close().map_err(|e| e.to_string())
}
#[tauri::command]
fn ipc_echo(webview: tauri::Webview, value: String) -> Result<String, String> {
    if value == "reject" {
        return Err("fixture rejection".into());
    }
    Ok(format!("{}:{value}", webview.label()))
}
#[tauri::command]
fn set_floating(window: tauri::Window, enabled: bool) -> Result<(), String> {
    window.set_always_on_top(enabled).map_err(|error| error.to_string())
}
/// Emits an event from the application itself, with no Hasgard code involved.
#[tauri::command]
fn app_emit(app: tauri::AppHandle, event: String, payload: u32) -> Result<(), String> {
    use tauri::Emitter;
    app.emit(&event, payload).map_err(|error| error.to_string())
}
#[tauri::command]
fn quit_fixture(app: tauri::AppHandle) {
    app.exit(0);
}
/// The application, for whichever executable hosts it: this crate's own, or on Windows
/// CEF's bootstrap executable, which loads the crate as a DLL so that Chromium has a
/// sandbox broker.
///
/// # Panics
///
/// When the environment the test run must supply is missing or invalid, or the
/// application fails to start.
#[tauri_runtime_cef::cef_entry_point]
pub fn run() {
    let wanted =
        std::env::var("TAURI_HASGARD_DISPLAY").expect("Set TAURI_HASGARD_DISPLAY=secondary (CI may explicitly use 0)");
    let profile = std::env::var("HASGARD_CEF_PROFILE").expect("HASGARD_CEF_PROFILE is required for isolated test runs");
    let runtime = tauri_runtime_cef::Cef::default()
        // The alpha bundler does not package Chromium's Aperitif helper.
        .disable_features(["AperitifHelpers"])
        .root_cache_path(profile)
        .secret_storage(tauri_runtime_cef::SecretStorage::Mock);
    // A run that must be sandboxed says so, and then fails to start rather than run without one.
    let runtime = match std::env::var("HASGARD_CEF_SANDBOX").as_deref() {
        Ok("required") => runtime.sandbox(tauri_runtime_cef::SandboxPolicy::Required),
        Ok(other) => panic!("Invalid HASGARD_CEF_SANDBOX: {other}"),
        Err(std::env::VarError::NotPresent) => runtime,
        Err(error) => panic!("Invalid HASGARD_CEF_SANDBOX: {error}"),
    };
    // A windowed process has no console, so a startup failure is only visible in Chromium's own log.
    let runtime = match std::env::var("HASGARD_CEF_LOG") {
        Ok(path) => runtime.log_file(path),
        Err(std::env::VarError::NotPresent) => runtime,
        Err(error) => panic!("Invalid HASGARD_CEF_LOG: {error}"),
    };
    // Custom SDK validation must explicitly select its matching API version.
    let runtime = match std::env::var("HASGARD_CEF_API_VERSION") {
        Ok(value) => runtime.cef_api_version(value.parse().expect("Invalid HASGARD_CEF_API_VERSION")),
        Err(std::env::VarError::NotPresent) => runtime,
        Err(error) => panic!("Invalid HASGARD_CEF_API_VERSION: {error}"),
    };
    // Diagnostics for shutdown: run without Hasgard, and quit unprompted, so that a
    // crash at exit can be attributed to the runtime or to this plugin.
    let without_hasgard = std::env::var_os("HASGARD_CEF_WITHOUT_PLUGIN").is_some();
    let quit_after = std::env::var("HASGARD_CEF_QUIT_AFTER_MS")
        .ok()
        .map(|value| value.parse::<u64>().expect("Invalid HASGARD_CEF_QUIT_AFTER_MS"));
    let builder = tauri::Builder::default()
        .runtime(runtime)
        .setup(move |app| {
            if let Some(after) = quit_after {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(after));
                    handle.exit(0);
                });
            }
            let primary = app.primary_monitor()?.ok_or("Primary monitor missing")?;
            let monitors = app.available_monitors()?;
            let monitor = if wanted == "secondary" {
                monitors.iter().find(|m| m.position() != primary.position())
            } else if let Ok(index) = wanted.parse::<usize>() {
                monitors.get(index)
            } else {
                monitors.iter().find(|m| m.name().is_some_and(|n| n.eq_ignore_ascii_case(&wanted)))
            }
            .ok_or("Requested test display unavailable; refusing primary fallback")?;
            // Production integration does not reposition windows; the fixture does.
            for window in app.windows().values() {
                window.set_position(*monitor.position())?;
                window.show()?;
            }
            Ok(())
        })
        .plugin(tauri_plugin_dialog::init());
    let builder = if without_hasgard { builder } else { builder.plugin(tauri_plugin_hasgard::init_cef()) };
    builder
        .invoke_handler(tauri::generate_handler![
            recreate_guest,
            close_guest,
            ipc_echo,
            set_floating,
            app_emit,
            quit_fixture
        ])
        .run(tauri::generate_context!())
        .expect("CEF fixture failed");
}

tauri_runtime_cef::windows_bootstrap_entry!(run);
