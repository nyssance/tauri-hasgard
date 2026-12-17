mod cli;
mod output;

use anyhow::{Context, Result};
use base64::Engine;
use serde_json::{Value, json};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Duration;

use cli::{
    AssertKind, Cli, ClipboardCommand, Command, CookiesCommand, DialogCommand, DownloadsCommand, EventCommand,
    FormsArgs, NativeDialogCommand, RecordAction, RouteCommand, StorageAction, StorageArgs, WindowCommand,
};
#[cfg(test)]
use tauri_hasgard_mcp::support::{export_shell_script, mime_from_ext};
use tauri_hasgard_mcp::{
    client::{self, Client},
    scenario, style,
    support::{
        Scope, build_location_wait_params, build_wait_params, resolve_socket, run_drop_command, run_replay_command,
        run_set_input_files_command, target_params, window_request, with_scope,
    },
};

/// Windows gives a process's main thread a 1 MiB stack, against 8 MiB on Linux
/// and macOS. Building this CLI's clap command tree overflows that, so
/// `tauri-hasgard --version` -- and every other invocation -- aborted with
/// `STATUS_STACK_OVERFLOW` (0xC00000FD) on Windows while working everywhere else.
///
/// The parse therefore runs on a thread this process sizes itself. Tokio's
/// worker threads get the same size, since command handlers build the same
/// structures. 16 MiB is reserved address space, not committed memory: pages are
/// only backed once touched, so this costs nothing on platforms that never
/// needed it.
const STACK_SIZE: usize = 16 * 1024 * 1024;

fn main() -> Result<()> {
    std::thread::Builder::new()
        .name("tauri-hasgard".to_owned())
        .stack_size(STACK_SIZE)
        .spawn(run)
        .context("failed to start the main worker thread")?
        .join()
        .map_err(|_| anyhow::anyhow!("the main worker thread panicked"))?
}

fn run() -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(STACK_SIZE)
        .build()
        .context("failed to build the async runtime")?
        .block_on(run_cli())
}

async fn run_cli() -> Result<()> {
    let args = parse_cli(std::env::args_os()).unwrap_or_else(|error| error.exit());
    let is_mcp = matches!(args.command, Command::Mcp);
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));

    // CLI tools must keep stdout reserved for data so callers can pipe into
    // `jq`, `python -c 'json.load(...)'`, etc. without log noise corrupting the
    // payload (see #80).
    tracing_subscriber::fmt().with_env_filter(env_filter).with_writer(std::io::stderr).init();

    if is_mcp {
        return tauri_hasgard_mcp::serve_stdio(args.socket, args.window).await;
    }

    if let Command::Run { ref scenario, ref junit, no_fail_fast } = args.command {
        return run_scenario_command(scenario, junit.as_deref(), no_fail_fast, args.socket, args.window.as_deref())
            .await;
    }

    // Turning a recording into a script reads a file; there is no application to reach.
    if let Command::Replay { ref path, export: Some(ref format) } = args.command {
        let entries = tauri_hasgard_mcp::support::read_replay_entries(path)?;
        let script = tauri_hasgard_mcp::support::export_replay_command(&entries, format)?;
        return format_result(OutputKind::Replay, &script, args.json);
    }

    let socket = resolve_socket(args.socket)?;
    let mut client = Client::connect(&socket).await?;

    // Handle --follow mode: loop forever polling for new entries
    if let Command::Logs { follow: true, ref level, ref last, .. } = args.command {
        follow_logs(&mut client, args.json, level.as_deref(), *last, args.window.as_deref()).await?;
    } else if let Command::Network { follow: true, ref filter, ref last, failed, .. } = args.command {
        follow_network(&mut client, args.json, filter.as_deref(), *last, failed, args.window.as_deref()).await?;
    }

    if let Command::Replay { ref path, .. } = args.command {
        // A window named with the command moves the whole recording there; the default from
        // the environment only places the entries that were recorded without one.
        let target = match (args.window.as_deref(), args.window_given) {
            (Some(named), true) => tauri_hasgard_mcp::support::ReplayWindow::Override(named),
            (Some(default), false) => tauri_hasgard_mcp::support::ReplayWindow::Default(default),
            (None, _) => tauri_hasgard_mcp::support::ReplayWindow::Recorded,
        };
        let result = run_replay_command(&mut client, path, None, target).await?;
        format_result(OutputKind::Replay, &result, args.json)?;
        // A replay in which a step failed has failed, and a script gating on it has to see that.
        if result["status"] == "failed" {
            anyhow::bail!("{} of {} replayed steps failed", result["failed"], result["total"]);
        }
        return Ok(());
    }

    let screenshot_path = if let Command::Screenshot { ref path, .. } = args.command { path.clone() } else { None };
    let is_screenshot = matches!(args.command, Command::Screenshot { .. });
    let is_ping = matches!(args.command, Command::Ping);
    // Capture output kind before command is consumed by run_command
    let output_kind = OutputKind::from(&args.command);
    let result = if is_screenshot && !args.json && std::io::stdout().is_terminal() {
        let spinner = indicatif::ProgressBar::new_spinner();
        spinner.enable_steady_tick(Duration::from_millis(80));
        spinner.set_message("Taking screenshot...");
        let res =
            run_command(&mut client, args.command, Scope { window: args.window.as_deref(), frame: &args.frame }).await;
        spinner.finish_and_clear();
        res
    } else {
        run_command(&mut client, args.command, Scope { window: args.window.as_deref(), frame: &args.frame }).await
    };
    let result = match result {
        Ok(value) => value,
        Err(error) => {
            if args.json
                && let Some(failure) = error.downcast_ref::<client::RpcFailure>()
            {
                output::format_json(&json!({"error": failure.0}))?;
            }
            return Err(error);
        }
    };

    // Screenshot save-to-file: decode base64 data URL and write PNG
    if let Some(path) = screenshot_path {
        save_screenshot(&result, &path)?;
        if args.json {
            output::format_json(&serde_json::json!({"path": path.display().to_string()}))?;
        } else {
            println!("{}", crate::style::success(&format!("Saved to {}", path.display())));
        }
        return Ok(());
    }

    // `ping` doubles as a version handshake: surface the plugin version baked
    // into the running app alongside the CLI version and warn on drift, the
    // signal that was missing when issue #135 was diagnosed. JSON output keeps
    // the raw `plugin_version` field instead.
    if is_ping && !args.json {
        report_ping(&result);
        return Ok(());
    }

    format_result(output_kind, &result, args.json)?;
    Ok(())
}

/// The command line as it is acted on.
///
/// An event to every listener and the downloads of every window belong to the application.
/// The default window from the environment says where element commands go, not that these
/// should be narrowed; only a `--window` given with the command does that.
fn parse_cli<I, T>(arguments: I) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let matches = <Cli as clap::CommandFactory>::command().try_get_matches_from(arguments)?;
    let mut args = <Cli as clap::FromArgMatches>::from_arg_matches(&matches)?;
    let given =
        |matches: &clap::ArgMatches| matches.value_source("window") == Some(clap::parser::ValueSource::CommandLine);
    // A global option may sit before the command or after it, at any depth.
    let mut level = Some(&matches);
    let mut on_command_line = false;
    while let Some(current) = level {
        on_command_line |= given(current);
        level = current.subcommand().map(|(_, inner)| inner);
    }
    // `--frame` scopes what acts in a document. Given to a command that has none, it would
    // be dropped and the command would run as if it had been honoured.
    if !args.frame.is_empty()
        && matches!(
            args.command,
            Command::Mcp
                | Command::Windows
                | Command::Ping
                | Command::NativeMove { .. }
                | Command::NativeDialog(_)
                | Command::Event(_)
                | Command::Downloads(_)
                | Command::Clipboard(_)
                | Command::Cookies(_)
                | Command::Window(_)
                | Command::Ipc { .. }
                | Command::ScreenshotNative { .. }
                | Command::HeapSnapshot { .. }
                | Command::Logs { .. }
                | Command::Network { .. }
                | Command::Storage(_)
                | Command::Video { .. }
                | Command::Record { .. }
                | Command::Replay { .. }
                | Command::Run { .. }
        )
    {
        return Err(<Cli as clap::CommandFactory>::command().error(
            clap::error::ErrorKind::ArgumentConflict,
            "--frame scopes commands that act in a document; this one does not take it",
        ));
    }
    // The clipboard is the system's and the record of events the application's. A `--window`
    // given to them would be dropped and the command would run as if it had been honoured.
    // The default window from the environment is not a request of this command and is let pass.
    if on_command_line
        && matches!(
            args.command,
            Command::Windows
                | Command::Clipboard(_)
                | Command::Event(
                    cli::EventCommand::Listen { .. }
                        | cli::EventCommand::Unlisten { .. }
                        | cli::EventCommand::List { .. }
                        | cli::EventCommand::Clear
                )
        )
    {
        return Err(<Cli as clap::CommandFactory>::command().error(
            clap::error::ErrorKind::ArgumentConflict,
            "--window names the window a command acts on; this one acts on the application and does not take it",
        ));
    }
    args.window_given = on_command_line;
    if matches!(args.command, Command::Event(_) | Command::Downloads(_)) && !on_command_line {
        args.window = None;
    }
    Ok(args)
}

#[derive(Copy, Clone)]
enum OutputKind {
    /// The application's own value, shown as it is.
    Raw,
    Snapshot,
    Diff,
    Logs,
    Network,
    Watch,
    Storage,
    Forms,
    Windows,
    Record,
    Replay,
    Text,
}

impl From<&Command> for OutputKind {
    fn from(cmd: &Command) -> Self {
        match cmd {
            Command::Snapshot { .. } => OutputKind::Snapshot,
            Command::Diff { .. } => OutputKind::Diff,
            Command::Logs { .. } => OutputKind::Logs,
            Command::Network { .. } => OutputKind::Network,
            Command::Watch { .. } => OutputKind::Watch,
            Command::Storage(..) => OutputKind::Storage,
            Command::Forms(..) => OutputKind::Forms,
            Command::Windows => OutputKind::Windows,
            Command::Record { .. } => OutputKind::Record,
            Command::Replay { .. } => OutputKind::Replay,
            // What the application or the page holds: an attribute may well be named `status`.
            Command::Ipc { .. } | Command::Eval { .. } | Command::Attrs { .. } => OutputKind::Raw,
            _ => OutputKind::Text,
        }
    }
}

fn format_result(kind: OutputKind, result: &serde_json::Value, emit_json: bool) -> Result<()> {
    if emit_json {
        return output::format_json(result);
    }
    match kind {
        OutputKind::Snapshot => output::format_snapshot(result),
        OutputKind::Diff => output::format_diff(result),
        OutputKind::Logs => {
            if result.get("cleared").is_some() {
                output::format_text(result);
            } else {
                print!("{}", output::format_logs(result));
            }
        }
        OutputKind::Network => {
            if result.get("cleared").is_some() {
                output::format_text(result);
            } else {
                print!("{}", output::format_network(result));
            }
        }
        OutputKind::Watch => output::format_watch(result),
        OutputKind::Storage => {
            if result.get("cleared").is_some() {
                output::format_text(result);
            } else if result.get("entries").is_some() {
                output::format_storage(result);
            } else if result.get("found").is_some() {
                output::format_storage_value(result);
            } else {
                output::format_text(result);
            }
        }
        OutputKind::Forms => output::format_forms(result),
        OutputKind::Windows => output::format_windows(result),
        OutputKind::Record => {
            let formatted = output::format_record(result);
            if !formatted.is_empty() {
                println!("{formatted}");
            }
        }
        OutputKind::Raw => output::format_raw(result),
        OutputKind::Replay | OutputKind::Text => output::format_text(result),
    }
    Ok(())
}

/// Print the `ping` version handshake: the plugin version embedded in the
/// running app, the CLI version, and a drift warning when they disagree.
fn report_ping(result: &Value) {
    let (summary, warning) =
        diagnose_versions(env!("CARGO_PKG_VERSION"), result.get("plugin_version").and_then(Value::as_str));
    println!("{}", crate::style::success(&summary));
    if let Some(warning) = warning {
        eprintln!("{}", crate::style::warn(&warning));
    }
}

/// Build the human-facing `ping` summary line and an optional version-drift
/// warning.
///
/// Since 0.7.1 the plugin reports its own compile-time version in the ping
/// response. A response without that field comes from a plugin <= 0.7.0, which
/// predates the macOS native-eval fix (issue #135), so the CLI points the user
/// at an upgrade.
fn diagnose_versions(cli: &str, plugin: Option<&str>) -> (String, Option<String>) {
    match plugin {
        Some(p) if p == cli => (format!("Connected. Plugin and CLI both {p}."), None),
        Some(p) => (
            format!("Connected. Plugin {p}, CLI {cli}."),
            Some(format!(
                "Plugin {p} and CLI {cli} differ. Rebuild your app against \
                 tauri-plugin-hasgard {cli} (or match the CLI) so they stay in sync."
            )),
        ),
        None => (
            format!("Connected. Plugin <= 0.7.0, CLI {cli}."),
            Some(format!(
                "This plugin predates version reporting (<= 0.7.0). If eval fails \
                 on macOS, bump tauri-plugin-hasgard to >= {cli} and rebuild the app \
                 (issue #135)."
            )),
        ),
    }
}

async fn follow_logs(
    client: &mut Client, emit_json: bool, level: Option<&str>, last: Option<usize>, window: Option<&str>,
) -> Result<()> {
    let mut last_seen_id: u64 = 0;
    let mut first_poll = true;
    loop {
        let mut params = serde_json::Map::new();
        if last_seen_id > 0 {
            params.insert("sinceId".into(), json!(last_seen_id));
        }
        if let Some(l) = level {
            params.insert("level".into(), json!(l));
        }
        if first_poll && let Some(n) = last {
            params.insert("last".into(), json!(n));
            first_poll = false;
        }
        let result = client
            .call("console.getLogs", with_scope(Some(Value::Object(params)), Scope { window, ..Scope::default() }))
            .await?;
        if let Some(entries) = result.as_array()
            && !entries.is_empty()
        {
            if emit_json {
                // Emit NDJSON: one JSON object per entry for jq compatibility
                for entry in entries {
                    println!("{entry}");
                }
            } else {
                print!("{}", output::format_logs(&result));
            }
            last_seen_id =
                entries.last().and_then(|e| e.get("id")).and_then(serde_json::Value::as_u64).unwrap_or(last_seen_id);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn follow_network(
    client: &mut Client, emit_json: bool, filter: Option<&str>, last: Option<usize>, failed: bool, window: Option<&str>,
) -> Result<()> {
    let mut last_seen_id: u64 = 0;
    let mut first_poll = true;
    loop {
        let mut params = serde_json::Map::new();
        if last_seen_id > 0 {
            params.insert("sinceId".into(), json!(last_seen_id));
        }
        if let Some(f) = filter {
            params.insert("filter".into(), json!(f));
        }
        if failed {
            params.insert("failedOnly".into(), json!(true));
        }
        if first_poll && let Some(n) = last {
            params.insert("last".into(), json!(n));
            first_poll = false;
        }
        let result = client
            .call("network.getRequests", with_scope(Some(Value::Object(params)), Scope { window, ..Scope::default() }))
            .await?;
        if let Some(entries) = result.as_array()
            && !entries.is_empty()
        {
            if emit_json {
                for entry in entries {
                    println!("{entry}");
                }
            } else {
                print!("{}", output::format_network(&result));
            }
            last_seen_id =
                entries.last().and_then(|e| e.get("id")).and_then(serde_json::Value::as_u64).unwrap_or(last_seen_id);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn run_command(client: &mut Client, command: Command, scope: Scope<'_>) -> Result<serde_json::Value> {
    match command {
        Command::Mcp => anyhow::bail!("mcp must be handled before run_command"),
        Command::Run { .. } => anyhow::bail!("run must be handled before run_command"),
        Command::NativeMove { x, y } => native_move(x, y),
        Command::Windows => client.call("windows.list", None).await,
        Command::Ping => client.call("ping", with_scope(None, scope)).await,
        Command::State => client.call("state", with_scope(None, scope)).await,
        Command::Snapshot { interactive, selector, depth, save } => {
            run_snapshot_command(client, interactive, selector, depth, save, scope).await
        }
        Command::Diff { r#ref: ref_path, interactive, selector, depth } => {
            run_diff_command(client, ref_path, interactive, selector, depth, scope).await
        }
        Command::Ipc { command, args } => run_ipc_command(client, &command, args.as_deref(), scope.window).await,
        // The path is where this command saves the image; the application is not told it.
        Command::Screenshot { path: _, selector } => {
            client.call("screenshot", with_scope(Some(json!({"selector": selector})), scope)).await
        }
        Command::ScreenshotNative { window_id, output, format } => {
            let request = |window_id: Option<u32>| {
                let mut payload = json!({ "output_path": output.display().to_string(), "format": format });
                if let Some(window_id) = window_id {
                    payload["window_id"] = json!(window_id);
                }
                with_scope(Some(payload), Scope { window: scope.window, ..Scope::default() })
            };
            // Without an id the plugin renders the scoped webview itself
            // (WKWebView `takeSnapshot:`). A plugin older than 0.6.1
            // still insists on `window_id`; resolve it from the window list
            // and retry so mixed CLI/plugin versions keep working.
            match client.call("screenshot_native", request(window_id)).await {
                Err(error) if window_id.is_none() && wants_window_id(&error) => {
                    let resolved = resolve_native_window_id(client, scope.window).await?;
                    client.call("screenshot_native", request(Some(resolved))).await
                }
                result => result,
            }
        }
        Command::HeapSnapshot { output } => {
            // The plugin writes the file itself and only accepts absolute paths.
            let output = std::path::absolute(&output)?;
            client.call("heap.snapshot", with_scope(Some(json!({ "output_path": output })), scope)).await
        }
        Command::Navigate { url } => client.call("navigate", with_scope(Some(json!({"url": url})), scope)).await,
        Command::Url => client.call("url", with_scope(None, scope)).await,
        Command::Title => client.call("title", with_scope(None, scope)).await,
        Command::Wait { target, selector, expression, poll, gone, url, load, timeout } => {
            let params = if url.is_some() || load.is_some() {
                build_location_wait_params(url.as_deref(), load.as_deref(), timeout)
            } else {
                build_wait_params(target.as_deref(), selector.as_deref(), expression.as_deref(), poll, gone, timeout)
            };
            client.call("wait", with_scope(Some(params), scope)).await
        }
        Command::Watch { selector, timeout, stable, require_mutation } => {
            run_watch_command(client, selector, timeout, stable, require_mutation, scope).await
        }
        Command::Logs { level, last, clear, follow } => {
            run_logs_command(client, level, last, clear, follow, scope.window).await
        }
        Command::Network { filter, failed, last, clear, follow } => {
            run_network_command(client, filter, failed, last, clear, follow, scope.window).await
        }
        Command::Assert(kind) => run_assert_command(client, kind, scope).await,
        Command::Storage(storage_args) => run_storage_command(client, storage_args, scope.window).await,
        Command::Forms(args) => run_forms_command(client, args, scope).await,
        Command::Drop { target, file } => run_drop_command(client, &target, file, scope).await,
        Command::Video { action } => {
            let (method, params) = match action {
                cli::VideoAction::Start { output, fps, max_duration_ms } => {
                    ("video.start", Some(json!({"output_path":output,"fps":fps,"max_duration_ms":max_duration_ms})))
                }
                cli::VideoAction::Stop => ("video.stop", None),
                cli::VideoAction::Status => ("video.status", None),
            };
            client.call(method, with_scope(params, scope)).await
        }
        Command::Record { action } => run_record_command(client, action, scope).await,
        Command::Replay { .. } => anyhow::bail!("replay must be handled before run_command"),
        cmd => run_dom_command(client, cmd, scope).await,
    }
}

fn native_move(x: i32, y: i32) -> Result<serde_json::Value> {
    #[cfg(windows)]
    {
        anyhow::ensure!(x >= 0 && y >= 0, "native pointer coordinates must be non-negative");
        unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursorPos(x, y) }
            .map_err(|error| anyhow::anyhow!("SetCursorPos failed: {error}"))?;
        Ok(json!({"x": x, "y": y, "native": true}))
    }
    #[cfg(not(windows))]
    {
        let _ = (x, y);
        anyhow::bail!("native-move is only supported on Windows");
    }
}

async fn run_snapshot_command(
    client: &mut Client, interactive: bool, selector: Option<String>, depth: Option<u8>,
    save: Option<std::path::PathBuf>, scope: Scope<'_>,
) -> Result<serde_json::Value> {
    tracing::info!(
        interactive,
        selector = selector.as_deref(),
        depth,
        save = save.as_ref().map(|p| p.display().to_string()),
        "running snapshot"
    );
    let params = with_scope(
        Some(json!({
            "interactive": interactive,
            "selector": selector,
            "depth": depth,
        })),
        scope,
    );
    let mut result = client.call("snapshot", params).await?;
    if let Some(ref path) = save {
        // The on-disk file holds the unmodified RPC payload; the `"path"` key
        // below is added to the in-memory result *after* the write so consumers
        // who later re-load the file still see the original `{"elements": …}`
        // shape that `diff --ref` and the plugin expect.
        let json = serde_json::to_string_pretty(&result)?;
        std::fs::write(path, &json).with_context(|| format!("Failed to save snapshot to {}", path.display()))?;
        // Embed the saved path in the JSON result so `--json` consumers can
        // recover it without parsing stderr (matches `record stop --output`
        // and `screenshot` conventions; see #80).
        if let serde_json::Value::Object(ref mut obj) = result {
            obj.insert("path".into(), json!(path.display().to_string()));
        } else {
            tracing::warn!("snapshot RPC returned a non-object result; skipping `path` injection");
        }
        eprintln!("Snapshot saved to {}", path.display());
    }
    Ok(result)
}

async fn run_watch_command(
    client: &mut Client, selector: Option<String>, timeout: u64, stable: u64, require_mutation: bool, scope: Scope<'_>,
) -> Result<serde_json::Value> {
    let mut params = serde_json::Map::new();
    params.insert("timeout".into(), json!(timeout));
    params.insert("stable".into(), json!(stable));
    if require_mutation {
        params.insert("requireMutation".into(), json!(true));
    }
    if let Some(sel) = selector {
        params.insert("selector".into(), json!(sel));
    }
    client.call("watch", with_scope(Some(serde_json::Value::Object(params)), scope)).await
}

async fn run_diff_command(
    client: &mut Client, ref_path: Option<std::path::PathBuf>, interactive: bool, selector: Option<String>,
    depth: Option<u8>, scope: Scope<'_>,
) -> Result<serde_json::Value> {
    let mut params = json!({
        "interactive": interactive,
        "selector": selector,
        "depth": depth,
    });
    if let Some(path) = ref_path {
        let meta =
            std::fs::metadata(&path).with_context(|| format!("Failed to stat snapshot file: {}", path.display()))?;
        anyhow::ensure!(meta.len() < 50 * 1024 * 1024, "Snapshot file too large (>50 MB): {}", path.display());
        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("Failed to read snapshot file: {}", path.display()))?;
        let reference: serde_json::Value = serde_json::from_str(&content).context("Invalid snapshot file format")?;
        anyhow::ensure!(
            reference.get("elements").is_some(),
            "Snapshot file missing \"elements\" key — not a valid snapshot"
        );
        params["reference"] = reference;
    }
    client.call("diff", with_scope(Some(params), scope)).await
}

fn read_script(reader: &mut impl std::io::Read) -> Result<String> {
    let mut s = String::new();
    reader.read_to_string(&mut s).context("reading script from stdin")?;
    anyhow::ensure!(!s.trim().is_empty(), "script read from stdin is empty or blank");
    Ok(s)
}

async fn handle_eval(client: &mut Client, script: Option<String>, scope: Scope<'_>) -> Result<Value> {
    let script = match script.as_deref() {
        None | Some("-") => {
            anyhow::ensure!(
                !std::io::stdin().is_terminal(),
                "stdin is a terminal: pass a script as argument or pipe it in"
            );
            read_script(&mut std::io::stdin())?
        }
        Some(s) => s.to_owned(),
    };
    client.call("eval", with_scope(Some(json!({"script": script})), scope)).await
}

async fn run_route_command(client: &mut Client, action: RouteCommand, scope: Scope<'_>) -> Result<Value> {
    let (method, params) = match action {
        RouteCommand::Fulfill { pattern, status, body, content_type, method, times } => {
            let mut params = json!({
                "pattern": pattern,
                "action": "fulfill",
                "status": status,
                "body": body,
                "contentType": content_type,
            });
            if let Some(verb) = method {
                params["method"] = json!(verb);
            }
            if let Some(count) = times {
                params["times"] = json!(count);
            }
            ("route.add", Some(params))
        }
        RouteCommand::Abort { pattern, method, times } => {
            let mut params = json!({"pattern": pattern, "action": "abort"});
            if let Some(verb) = method {
                params["method"] = json!(verb);
            }
            if let Some(count) = times {
                params["times"] = json!(count);
            }
            ("route.add", Some(params))
        }
        RouteCommand::List => ("route.list", None),
        RouteCommand::Clear => ("route.clear", None),
    };
    client.call(method, with_scope(params, scope)).await
}

async fn run_click(
    client: &mut Client, target: &str, modifiers: &[String], button: Option<&str>, click_count: Option<u32>,
    position: Option<(f64, f64)>, scope: Scope<'_>,
) -> Result<serde_json::Value> {
    let params = click_params(target, modifiers, button, click_count, position);
    client.call("click", with_scope(Some(params), scope)).await
}

#[expect(clippy::too_many_lines, reason = "one match keeps CLI-to-protocol mappings reviewable together")]
async fn run_dom_command(client: &mut Client, command: Command, scope: Scope<'_>) -> Result<serde_json::Value> {
    match command {
        Command::Query { by, value, name, exact } => {
            anyhow::ensure!(name.is_none() || by == "role", "--name applies to --by role only");
            let mut params = json!({"by": by, "value": value, "exact": exact});
            if let Some(name) = name {
                params["name"] = json!(name);
            }
            client.call("query", with_scope(Some(params), scope)).await
        }
        Command::Click { target, modifiers, button, click_count, position } => {
            run_click(client, &target, &modifiers, button.as_deref(), click_count, position, scope).await
        }
        // A double click is the same gesture with a higher count, not a second
        // op, so the two cannot drift on which events they raise.
        Command::Dblclick { target } => run_click(client, &target, &[], None, Some(2), None, scope).await,
        Command::Hover { target } => client.call("hover", with_scope(Some(target_params(&target)), scope)).await,
        // `clear` is `fill ""` rather than its own bridge op so the two cannot
        // drift on which events they fire.
        Command::Clear { target } => {
            let mut params = target_params(&target);
            params["value"] = json!("");
            client.call("fill", with_scope(Some(params), scope)).await
        }
        Command::SetInputFiles { target, files } => run_set_input_files_command(client, &target, files, scope).await,
        Command::Wheel { target, delta_x, delta_y } => {
            let mut params = target.as_deref().map_or_else(|| json!({}), target_params);
            params["deltaX"] = json!(delta_x);
            params["deltaY"] = json!(delta_y);
            client.call("wheel", with_scope(Some(params), scope)).await
        }
        Command::Dialog(action) => {
            let (method, params) = match action {
                DialogCommand::Accept { prompt_text } => {
                    let mut params = json!({"action": "accept"});
                    if let Some(text) = prompt_text {
                        params["promptText"] = json!(text);
                    }
                    ("dialog.handle", Some(params))
                }
                DialogCommand::Dismiss => ("dialog.handle", Some(json!({"action": "dismiss"}))),
                DialogCommand::List => ("dialog.list", None),
                DialogCommand::Clear => ("dialog.clear", None),
            };
            client.call(method, with_scope(params, scope)).await
        }
        Command::NativeDialog(action) => {
            let (method, params) = match action {
                NativeDialogCommand::Accept { paths, button } => {
                    let mut params = json!({"action": "accept", "paths": paths});
                    if let Some(button) = button {
                        params["button"] = json!(button);
                    }
                    ("nativeDialog.handle", Some(params))
                }
                NativeDialogCommand::Dismiss => ("nativeDialog.handle", Some(json!({"action": "dismiss"}))),
                NativeDialogCommand::Manual => ("nativeDialog.handle", Some(json!({"action": "manual"}))),
                NativeDialogCommand::List => ("nativeDialog.list", None),
                NativeDialogCommand::Clear => ("nativeDialog.clear", None),
            };
            client.call(method, with_scope(params, Scope { window: scope.window, ..Scope::default() })).await
        }
        Command::Event(action) => {
            let (method, params) = match action {
                EventCommand::Emit { event, payload } => {
                    let payload = match payload {
                        Some(raw) => serde_json::from_str::<Value>(&raw).context("--payload must be JSON")?,
                        None => Value::Null,
                    };
                    ("event.emit", json!({"event": event, "payload": payload}))
                }
                EventCommand::Listen { event } => ("event.listen", json!({"event": event})),
                EventCommand::Unlisten { event } => ("event.unlisten", json!({"event": event})),
                EventCommand::List { event, since_id } => {
                    let mut params = json!({});
                    if let Some(event) = event {
                        params["event"] = json!(event);
                    }
                    if let Some(since_id) = since_id {
                        params["sinceId"] = json!(since_id);
                    }
                    ("event.list", params)
                }
                EventCommand::Clear => ("event.clear", json!({})),
            };
            // Only `emit` is scoped by a window: it then reaches that window alone.
            let window = if method == "event.emit" { scope.window } else { None };
            client.call(method, with_scope(Some(params), Scope { window, ..Scope::default() })).await
        }
        Command::Downloads(action) => {
            let (method, params) = match action {
                DownloadsCommand::List => ("downloads.list", json!({})),
                DownloadsCommand::Wait { since_id, timeout } => {
                    let mut params = json!({"timeout": timeout});
                    if let Some(since_id) = since_id {
                        params["sinceId"] = json!(since_id);
                    }
                    ("downloads.wait", params)
                }
                DownloadsCommand::SetDirectory { path, .. } => {
                    let absolute = path.map(std::path::absolute).transpose().context("cannot resolve the directory")?;
                    ("downloads.setDirectory", json!({"path": absolute}))
                }
                DownloadsCommand::Clear => ("downloads.clear", json!({})),
            };
            client.call(method, with_scope(Some(params), Scope { window: scope.window, ..Scope::default() })).await
        }
        Command::Clipboard(ClipboardCommand::Read) => client.call("clipboard.read", None).await,
        Command::Clipboard(ClipboardCommand::Write { text }) => {
            client.call("clipboard.write", Some(json!({"text": text}))).await
        }
        Command::Cookies(action) => {
            // Absent options are omitted, so the plugin applies its own defaults.
            let object = |pairs: Vec<(&str, Option<Value>)>| {
                Value::Object(pairs.into_iter().filter_map(|(key, value)| Some((key.to_owned(), value?))).collect())
            };
            let (method, params) = match action {
                CookiesCommand::Get { url, name } => {
                    ("cookies.get", object(vec![("url", url.map(Value::from)), ("name", name.map(Value::from))]))
                }
                CookiesCommand::Set { name, value, url, domain, path, expires, http_only, secure, same_site } => (
                    "cookies.set",
                    object(vec![
                        ("name", Some(json!(name))),
                        ("value", Some(json!(value))),
                        ("url", url.map(Value::from)),
                        ("domain", domain.map(Value::from)),
                        ("path", path.map(Value::from)),
                        ("expires", expires.map(Value::from)),
                        ("httpOnly", http_only.then_some(json!(true))),
                        ("secure", secure.then_some(json!(true))),
                        ("sameSite", same_site.map(Value::from)),
                    ]),
                ),
                CookiesCommand::Clear { url, name, domain } => (
                    "cookies.clear",
                    object(vec![
                        ("url", url.map(Value::from)),
                        ("name", name.map(Value::from)),
                        ("domain", domain.map(Value::from)),
                    ]),
                ),
            };
            client.call(method, with_scope(Some(params), Scope { window: scope.window, ..Scope::default() })).await
        }
        Command::Window(action) => {
            let (action, size, position) = match action {
                WindowCommand::State => ("state", None, None),
                WindowCommand::Resize { width, height } => ("resize", Some((width, height)), None),
                WindowCommand::Move { x, y } => ("move", None, Some((x, y))),
                WindowCommand::Minimize => ("minimize", None, None),
                WindowCommand::Maximize => ("maximize", None, None),
                WindowCommand::Restore => ("restore", None, None),
                WindowCommand::Close => ("close", None, None),
            };
            let (method, params) = window_request(action, size, position)?;
            client.call(method, with_scope(params, Scope { window: scope.window, ..Scope::default() })).await
        }
        Command::Route(action) => run_route_command(client, action, scope).await,
        Command::Focus { target } => client.call("focus", with_scope(Some(target_params(&target)), scope)).await,
        Command::Blur { target } => client.call("blur", with_scope(Some(target_params(&target)), scope)).await,
        Command::Disabled { target } => client.call("disabled", with_scope(Some(target_params(&target)), scope)).await,
        Command::Visible { target } => client.call("visible", with_scope(Some(target_params(&target)), scope)).await,
        Command::Checked { target } => client.call("checked", with_scope(Some(target_params(&target)), scope)).await,
        Command::Count { selector } => {
            client.call("count", with_scope(Some(json!({"selector": selector})), scope)).await
        }
        Command::BoundingBox { target } => {
            client.call("boundingBox", with_scope(Some(target_params(&target)), scope)).await
        }
        Command::Fill { target, value } => {
            let mut p = target_params(&target);
            p["value"] = json!(value);
            client.call("fill", with_scope(Some(p), scope)).await
        }
        Command::Type { target, text } => {
            let mut p = target_params(&target);
            p["text"] = json!(text);
            client.call("type", with_scope(Some(p), scope)).await
        }
        Command::Press { key, completion, wait_for, timeout } => {
            let mut params = json!({"key": key});
            if let Some(completion) = completion {
                params["completion"] = json!(completion);
            }
            if let Some(expression) = wait_for {
                params["waitFor"] = json!(expression);
            }
            if let Some(timeout) = timeout {
                params["timeout"] = json!(timeout);
            }
            client.call("press", with_scope(Some(params), scope)).await
        }
        Command::Select { target, values } => {
            let mut p = target_params(&target);
            match values.as_slice() {
                [value] => p["value"] = json!(value),
                _ => p["values"] = json!(values),
            }
            client.call("select", with_scope(Some(p), scope)).await
        }
        Command::Check { target, state } => {
            client.call("check", with_scope(Some(build_check_params(&target, state.as_deref())), scope)).await
        }
        Command::Scroll { direction, amount, r#ref, target } => {
            // `--ref` takes the ref as snapshots print it (`@e3`) or bare (`e3`).
            let mut params = match (target, r#ref) {
                (Some(target), _) => target_params(&target),
                (None, Some(reference)) => json!({"ref": reference.trim_start_matches('@')}),
                (None, None) => json!({}),
            };
            params["direction"] = json!(direction);
            params["amount"] = json!(amount);
            client.call("scroll", with_scope(Some(params), scope)).await
        }
        Command::Text { target } => client.call("text", with_scope(Some(target_params(&target)), scope)).await,
        Command::Html { target } => {
            let params = target.map(|t| target_params(&t));
            client.call("html", with_scope(params, scope)).await
        }
        Command::Value { target } => client.call("value", with_scope(Some(target_params(&target)), scope)).await,
        Command::Attrs { target } => client.call("attrs", with_scope(Some(target_params(&target)), scope)).await,
        Command::Eval { script } => handle_eval(client, script, scope).await,
        Command::Drag { source, target, offset } => {
            let mut p = json!({"source": target_params(&source)});
            if let Some(t) = target {
                p["target"] = target_params(&t);
            } else if let Some(off) = offset {
                let parts: Vec<&str> = off.split(',').collect();
                anyhow::ensure!(parts.len() == 2, "offset must be X,Y (e.g., '0,100')");
                let x: f64 = parts[0].trim().parse().context("invalid offset X value")?;
                let y: f64 = parts[1].trim().parse().context("invalid offset Y value")?;
                p["offset"] = json!({"x": x, "y": y});
            } else {
                anyhow::bail!("drag requires either a target element or --offset");
            }
            client.call("drag", with_scope(Some(p), scope)).await
        }
        _ => anyhow::bail!("unexpected command in run_dom_command"),
    }
}

/// Extract a string from a JSON value, bailing if not a string.
fn require_str(val: &serde_json::Value) -> Result<&str> {
    val.as_str().ok_or_else(|| anyhow::anyhow!("expected string response from server"))
}

/// Extract a bool field from a JSON object, bailing if missing.
fn require_bool_field(val: &serde_json::Value, field: &str) -> Result<bool> {
    val.get(field)
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| anyhow::anyhow!("missing '{field}' field in server response"))
}

/// Print assertion failure and exit with code 1.
fn assert_fail(msg: &str) -> ! {
    output::format_assert_fail(msg);
    std::process::exit(1)
}

async fn run_assert_command(client: &mut Client, kind: AssertKind, scope: Scope<'_>) -> Result<serde_json::Value> {
    match kind {
        AssertKind::Text { target, expected } => {
            let result = client.call("text", with_scope(Some(target_params(&target)), scope)).await?;
            let actual = require_str(&result)?;
            if actual != expected {
                assert_fail(&format!("expected text \"{expected}\", got \"{actual}\""));
            }
        }
        AssertKind::Visible { target } => {
            let visible = require_bool_field(
                &client.call("visible", with_scope(Some(target_params(&target)), scope)).await?,
                "visible",
            )?;
            if !visible {
                assert_fail("element is not visible");
            }
        }
        AssertKind::Hidden { target } => {
            let visible = require_bool_field(
                &client.call("visible", with_scope(Some(target_params(&target)), scope)).await?,
                "visible",
            )?;
            if visible {
                assert_fail("element is visible");
            }
        }
        AssertKind::Value { target, expected } => {
            let result = client.call("value", with_scope(Some(target_params(&target)), scope)).await?;
            let actual = require_str(&result)?;
            if actual != expected {
                assert_fail(&format!("expected value \"{expected}\", got \"{actual}\""));
            }
        }
        AssertKind::Count { selector, expected } => {
            let result = client.call("count", with_scope(Some(json!({"selector": selector})), scope)).await?;
            let actual = result
                .get("count")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| anyhow::anyhow!("missing 'count' field in server response"))?;
            if actual != expected {
                assert_fail(&format!("expected {expected} elements, found {actual}"));
            }
        }
        AssertKind::Checked { target } => {
            let checked = require_bool_field(
                &client.call("checked", with_scope(Some(target_params(&target)), scope)).await?,
                "checked",
            )?;
            if !checked {
                assert_fail("element is not checked");
            }
        }
        AssertKind::Contains { target, expected } => {
            let result = client.call("text", with_scope(Some(target_params(&target)), scope)).await?;
            let actual = require_str(&result)?;
            if !actual.contains(&expected) {
                assert_fail(&format!("text does not contain \"{expected}\", got \"{actual}\""));
            }
        }
        AssertKind::Url { expected } => {
            let result = client.call("url", with_scope(None, scope)).await?;
            let actual = require_str(&result)?;
            if !actual.contains(&expected) {
                assert_fail(&format!("URL does not contain \"{expected}\", got \"{actual}\""));
            }
        }
    }
    Ok(json!({"ok": true}))
}

async fn run_ipc_command(
    client: &mut Client, command: &str, args: Option<&str>, window: Option<&str>,
) -> Result<serde_json::Value> {
    let parsed_args: Option<serde_json::Value> = args.map(serde_json::from_str).transpose()?;
    client
        .call(
            "ipc",
            with_scope(Some(json!({"command": command, "args": parsed_args})), Scope { window, ..Scope::default() }),
        )
        .await
}

async fn run_logs_command(
    client: &mut Client, level: Option<String>, last: Option<usize>, clear: bool, follow: bool, window: Option<&str>,
) -> Result<serde_json::Value> {
    if follow {
        anyhow::bail!("follow mode must be handled before run_command");
    }
    if clear {
        return client.call("console.clear", with_scope(None, Scope { window, ..Scope::default() })).await;
    }
    let mut params = serde_json::Map::new();
    if let Some(l) = level {
        params.insert("level".into(), json!(l));
    }
    if let Some(n) = last {
        params.insert("last".into(), json!(n));
    }
    client
        .call(
            "console.getLogs",
            with_scope(Some(serde_json::Value::Object(params)), Scope { window, ..Scope::default() }),
        )
        .await
}

async fn run_network_command(
    client: &mut Client, filter: Option<String>, failed: bool, last: Option<usize>, clear: bool, follow: bool,
    window: Option<&str>,
) -> Result<serde_json::Value> {
    if follow {
        anyhow::bail!("follow mode must be handled before run_command");
    }
    if clear {
        return client.call("network.clear", with_scope(None, Scope { window, ..Scope::default() })).await;
    }
    let mut params = serde_json::Map::new();
    if let Some(f) = filter {
        params.insert("filter".into(), json!(f));
    }
    if failed {
        params.insert("failedOnly".into(), json!(true));
    }
    if let Some(n) = last {
        params.insert("last".into(), json!(n));
    }
    client
        .call(
            "network.getRequests",
            with_scope(Some(serde_json::Value::Object(params)), Scope { window, ..Scope::default() }),
        )
        .await
}

async fn run_forms_command(client: &mut Client, args: FormsArgs, scope: Scope<'_>) -> Result<serde_json::Value> {
    let params = args.selector.map(|s| json!({"selector": s}));
    client.call("forms.dump", with_scope(params, scope)).await
}

async fn run_storage_command(
    client: &mut Client, args: StorageArgs, window: Option<&str>,
) -> Result<serde_json::Value> {
    let session = args.session;
    match args.action {
        StorageAction::Get { key } => {
            client
                .call(
                    "storage.get",
                    with_scope(Some(json!({"key": key, "session": session})), Scope { window, ..Scope::default() }),
                )
                .await
        }
        StorageAction::Set { key, value } => {
            client
                .call(
                    "storage.set",
                    with_scope(
                        Some(json!({"key": key, "value": value, "session": session})),
                        Scope { window, ..Scope::default() },
                    ),
                )
                .await
        }
        StorageAction::List => {
            client
                .call(
                    "storage.list",
                    with_scope(Some(json!({"session": session})), Scope { window, ..Scope::default() }),
                )
                .await
        }
        StorageAction::Clear => {
            client
                .call(
                    "storage.clear",
                    with_scope(Some(json!({"session": session})), Scope { window, ..Scope::default() }),
                )
                .await
        }
    }
}

/// Look up the operating-system window id for a Tauri webview label.
///
/// `screenshot_native` captures by OS window id, which no caller can discover
/// on its own; before `windows.list` reported it, the only way to learn one was
/// to fire a deliberately failing capture and read the ids out of the error.
/// Whether an RPC failure is an older plugin rejecting a request that omitted `window_id`.
fn wants_window_id(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<client::RpcFailure>()
        .is_some_and(|failure| failure.0.code == -32602 && failure.0.message.contains("window_id"))
}

async fn resolve_native_window_id(client: &mut Client, window: Option<&str>) -> Result<u32> {
    let label = window.unwrap_or("main");
    let listing = client.call("windows.list", None).await?;
    let windows = listing
        .get("windows")
        .and_then(serde_json::Value::as_array)
        .context("windows.list did not return a window array")?;
    let entry = windows
        .iter()
        .find(|entry| entry.get("label").and_then(serde_json::Value::as_str) == Some(label))
        .with_context(|| format!("Window '{label}' is not open"))?;
    entry
        .get("native_id")
        .and_then(serde_json::Value::as_u64)
        .and_then(|id| u32::try_from(id).ok())
        .with_context(|| format!("Window '{label}' has no native window id on this platform"))
}

/// Build params for the `check` RPC call.
///
/// Without `--state` the payload carries no `checked` key at all, which the
/// bridge reads as "toggle" — the long-standing CLI contract. With it, the
/// explicit boolean makes the call idempotent, so a retried command cannot
/// invert the box the way a repeated toggle does.
pub(crate) fn build_check_params(target: &str, state: Option<&str>) -> serde_json::Value {
    let mut params = target_params(target);
    if let Some(state) = state {
        params["checked"] = json!(state == "on");
    }
    params
}

/// Build params for the `click` RPC call.
///
/// Unset options are omitted rather than sent as null, so the bridge keeps
/// applying its own defaults; sending `button: null` would fail its validation.
pub(crate) fn click_params(
    target: &str, modifiers: &[String], button: Option<&str>, click_count: Option<u32>, position: Option<(f64, f64)>,
) -> serde_json::Value {
    let mut params = target_params(target);
    if !modifiers.is_empty() {
        params["modifiers"] = json!(modifiers);
    }
    if let Some(button) = button {
        params["button"] = json!(button);
    }
    if let Some(count) = click_count {
        params["clickCount"] = json!(count);
    }
    if let Some((x, y)) = position {
        params["position"] = json!({"x": x, "y": y});
    }
    params
}

/// Decode a base64 data URL and write the PNG file.
fn save_screenshot(result: &serde_json::Value, path: &std::path::Path) -> Result<()> {
    let data_url = result.as_str().ok_or_else(|| anyhow::anyhow!("Screenshot result is not a string"))?;

    let base64_data = data_url
        .strip_prefix("data:image/png;base64,")
        .ok_or_else(|| anyhow::anyhow!("Screenshot result is not a PNG data URL"))?;

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_data)
        .map_err(|e| anyhow::anyhow!("Failed to decode base64: {e}"))?;

    std::fs::write(path, bytes)?;
    Ok(())
}

async fn run_record_command(client: &mut Client, action: RecordAction, scope: Scope<'_>) -> Result<Value> {
    match action {
        RecordAction::Start => client.call("record.start", with_scope(None, scope)).await,
        RecordAction::Stop { output } => {
            let result = client.call("record.stop", with_scope(None, scope)).await?;
            let entries = result
                .get("entries")
                .and_then(|e| e.as_array())
                .ok_or_else(|| anyhow::anyhow!("no entries in response"))?;
            let json = serde_json::to_string_pretty(entries)?;
            std::fs::write(&output, &json)
                .with_context(|| format!("Failed to write recording to {}", output.display()))?;
            Ok(serde_json::json!({
                "status": "saved",
                "path": output.display().to_string(),
                "count": entries.len()
            }))
        }
        RecordAction::Status => client.call("record.status", with_scope(None, scope)).await,
    }
}

async fn run_scenario_command(
    scenario_path: &std::path::Path, junit: Option<&std::path::Path>, no_fail_fast: bool,
    explicit_socket: Option<PathBuf>, window: Option<&str>,
) -> Result<()> {
    let loaded = scenario::load_scenario(scenario_path)?;

    // Socket resolution: CLI flag > TOML [connect].socket > auto-detect
    let socket = explicit_socket
        .or_else(|| loaded.connect.as_ref().and_then(|c| c.socket.clone()))
        .map_or_else(|| resolve_socket(None), Ok)?;

    let connect_timeout = loaded.connect.as_ref().and_then(|c| c.timeout_ms).map(std::time::Duration::from_millis);
    let mut client = match connect_timeout {
        Some(t) => tokio::time::timeout(t, Client::connect(&socket))
            .await
            .map_err(|_| anyhow::anyhow!("connection timed out after {}ms", t.as_millis()))??,
        None => Client::connect(&socket).await?,
    };

    let fail_fast_override = if no_fail_fast { Some(false) } else { None };
    let report = scenario::run_scenario(&mut client, &loaded, window, fail_fast_override).await?;

    scenario::print_report(&report);

    if let Some(xml_path) = junit {
        scenario::write_junit_xml(&report, xml_path)?;
        eprintln!("JUnit XML written to {}", xml_path.display());
    }

    if !report.all_passed() {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn shell_export_preserves_each_recorded_window() {
        let script = super::export_shell_script(&[
            serde_json::json!({"action":"click","timestamp":0,"selector":"#save","window":"settings"}),
            serde_json::json!({"action":"click","timestamp":1,"selector":"#save","window":"main"}),
        ])
        .expect("complete entries export");
        assert!(script.contains("tauri-hasgard --window='settings' click '#save'"));
        assert!(script.contains("tauri-hasgard --window='main' click '#save'"));
    }

    use super::*;
    use serial_test::serial;

    #[test]
    fn a_window_is_refused_by_commands_that_act_on_the_application() {
        for line in [
            &["tauri-hasgard", "--window", "main", "windows"][..],
            &["tauri-hasgard", "clipboard", "read", "--window", "main"][..],
            &["tauri-hasgard", "--window", "main", "clipboard", "write", "x"][..],
            &["tauri-hasgard", "--window", "main", "event", "listen", "ready"][..],
            &["tauri-hasgard", "event", "unlisten", "ready", "--window", "main"][..],
            &["tauri-hasgard", "--window", "main", "event", "list"][..],
            &["tauri-hasgard", "--window", "main", "event", "clear"][..],
        ] {
            let refused = parse_cli(line.iter().copied()).map(|_| ()).expect_err("no window to act on");
            assert_eq!(refused.kind(), clap::error::ErrorKind::ArgumentConflict, "{line:?}");
        }
        // One window alone can be sent an event, and its downloads alone listed.
        for line in [
            &["tauri-hasgard", "--window", "main", "event", "emit", "ready"][..],
            &["tauri-hasgard", "--window", "main", "downloads", "list"][..],
        ] {
            assert_eq!(parse_cli(line.iter().copied()).expect("narrowed").window.as_deref(), Some("main"));
        }
    }

    #[test]
    fn a_frame_is_refused_by_commands_that_have_no_document() {
        for line in [
            &["tauri-hasgard", "--frame", "#p", "ipc", "x"][..],
            &["tauri-hasgard", "cookies", "get", "--frame", "#p"][..],
            &["tauri-hasgard", "--frame", "#p", "ping"][..],
            &["tauri-hasgard", "--frame", "#p", "storage", "list"][..],
        ] {
            let refused = parse_cli(line.iter().copied()).map(|_| ()).expect_err("no document to scope");
            assert_eq!(refused.kind(), clap::error::ErrorKind::ArgumentConflict, "{line:?}");
        }
        for line in [
            &["tauri-hasgard", "--frame", "#p", "click", "#a"][..],
            &["tauri-hasgard", "--frame", "#p", "forms"][..],
            &["tauri-hasgard", "--frame", "#p", "wait", "--expression", "true"][..],
        ] {
            assert_eq!(parse_cli(line.iter().copied()).expect("acts in a document").frame, ["#p"]);
        }
    }

    #[test]
    fn an_application_s_own_value_is_not_read_as_this_tool_s_status() {
        // `ipc get_status` answering {"status":"running"} used to print as a failure.
        for line in [
            &["tauri-hasgard", "ipc", "get_status"][..],
            &["tauri-hasgard", "eval", "1"][..],
            &["tauri-hasgard", "attrs", "#x"][..],
        ] {
            let command = parse_cli(line.iter().copied()).expect("parses").command;
            assert!(matches!(OutputKind::from(&command), OutputKind::Raw), "{line:?}");
        }
        let click = parse_cli(["tauri-hasgard", "click", "#a"]).expect("parses").command;
        assert!(matches!(OutputKind::from(&click), OutputKind::Text));
    }

    #[test]
    #[serial]
    fn the_default_window_does_not_narrow_what_belongs_to_the_application() {
        // SAFETY: tests that read or write the environment are serialized.
        unsafe { std::env::set_var("TAURI_HASGARD_WINDOW", "main") };
        let window = |line: &[&str]| parse_cli(line.iter().copied()).expect("parses").window;
        let outcome = (
            window(&["tauri-hasgard", "click", "#save"]),
            window(&["tauri-hasgard", "event", "emit", "sync:done"]),
            window(&["tauri-hasgard", "downloads", "list"]),
            window(&["tauri-hasgard", "event", "emit", "sync:done", "--window", "settings"]),
            window(&["tauri-hasgard", "--window", "main", "downloads", "list"]),
        );
        // SAFETY: as above.
        unsafe { std::env::remove_var("TAURI_HASGARD_WINDOW") };
        assert_eq!(
            outcome,
            (Some("main".to_owned()), None, None, Some("settings".to_owned()), Some("main".to_owned()))
        );
    }

    #[test]
    fn test_diagnose_versions_match_has_no_warning() {
        let (line, warning) = diagnose_versions("0.7.1", Some("0.7.1"));
        assert!(line.contains("0.7.1"));
        assert!(warning.is_none());
    }

    #[test]
    fn test_diagnose_versions_mismatch_warns() {
        let (line, warning) = diagnose_versions("0.7.1", Some("0.7.0"));
        assert!(line.contains("0.7.0"));
        assert!(line.contains("0.7.1"));
        let warning = warning.expect("a version mismatch must warn");
        assert!(warning.contains("0.7.0"));
        assert!(warning.contains("0.7.1"));
    }

    #[test]
    fn test_diagnose_versions_absent_plugin_warns_pre_introspection() {
        let (line, warning) = diagnose_versions("0.7.1", None);
        assert!(line.contains("0.7.1"));
        let warning = warning.expect("an absent plugin version must warn");
        assert!(warning.contains("135"));
    }

    #[test]
    fn test_mime_from_ext_png() {
        assert_eq!(mime_from_ext(std::path::Path::new("photo.png")), "image/png");
    }

    #[test]
    fn test_mime_from_ext_jpeg_variants() {
        assert_eq!(mime_from_ext(std::path::Path::new("a.jpg")), "image/jpeg");
        assert_eq!(mime_from_ext(std::path::Path::new("b.jpeg")), "image/jpeg");
    }

    #[test]
    fn test_mime_from_ext_unknown_defaults_to_octet_stream() {
        assert_eq!(mime_from_ext(std::path::Path::new("data.bin")), "application/octet-stream");
    }

    #[test]
    fn test_mime_from_ext_no_extension() {
        assert_eq!(mime_from_ext(std::path::Path::new("Makefile")), "application/octet-stream");
    }

    #[test]
    fn test_mime_from_ext_case_insensitive() {
        assert_eq!(mime_from_ext(std::path::Path::new("PHOTO.PNG")), "image/png");
        assert_eq!(mime_from_ext(std::path::Path::new("file.PnG")), "image/png");
        assert_eq!(mime_from_ext(std::path::Path::new("doc.PDF")), "application/pdf");
    }

    fn window_scope(label: &str) -> Scope<'_> {
        Scope { window: Some(label), frame: &[] }
    }

    #[test]
    fn an_empty_scope_leaves_params_untouched() {
        assert_eq!(with_scope(None, Scope::default()), None);
        let params = Some(json!({"selector": "#btn"}));
        assert_eq!(with_scope(params.clone(), Scope::default()), params);
    }

    #[test]
    fn a_window_is_injected_into_existing_params() {
        let params = Some(json!({"selector": "#btn"}));
        let result = with_scope(params, window_scope("settings"));
        assert_eq!(result, Some(json!({"selector": "#btn", "window": "settings"})));
    }

    #[test]
    fn a_window_alone_creates_the_params_object() {
        assert_eq!(with_scope(None, window_scope("main")), Some(json!({"window": "main"})));
    }

    #[test]
    fn a_frame_chain_travels_as_an_array_in_the_order_given() {
        // Order is the nesting order, outermost first; reversing it would
        // resolve a different document without any error to say so.
        let frame = vec!["#outer".to_owned(), "#inner".to_owned()];
        let result = with_scope(Some(json!({"selector": "#pay"})), Scope { window: None, frame: &frame });
        assert_eq!(result, Some(json!({"selector": "#pay", "frame": ["#outer", "#inner"]})));
    }

    #[test]
    fn a_window_and_a_frame_both_survive() {
        let frame = vec!["#checkout".to_owned()];
        let result = with_scope(None, Scope { window: Some("main"), frame: &frame });
        assert_eq!(result, Some(json!({"window": "main", "frame": ["#checkout"]})));
    }

    #[test]
    fn an_empty_frame_list_adds_no_key_at_all() {
        // Sending `frame: []` would make the bridge resolve an empty chain
        // rather than skip frame handling entirely.
        let result = with_scope(Some(json!({"selector": "#a"})), window_scope("main"));
        assert_eq!(result.expect("a window scope must produce params").get("frame"), None);
    }

    #[test]
    #[cfg(unix)]
    #[serial]
    fn test_resolve_socket_finds_socket_in_xdg_runtime_dir() {
        let dir = std::env::temp_dir().join(format!("tauri-hasgard-xdg-cli-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create xdg test dir");
        let sock = dir.join("tauri-hasgard-myapp.sock");
        // Create a dummy file that looks like a socket name.
        std::fs::write(&sock, b"").expect("create dummy socket file");

        // SAFETY: serial attribute serializes tests that touch XDG_RUNTIME_DIR.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };
        let result = resolve_socket(None);
        unsafe { std::env::remove_var("XDG_RUNTIME_DIR") };

        let _ = std::fs::remove_file(&sock);
        let _ = std::fs::remove_dir(&dir);

        assert_eq!(result.expect("socket found"), sock);
    }

    #[test]
    #[cfg(unix)]
    #[serial]
    fn test_resolve_socket_prefers_xdg_runtime_dir_over_tmp() {
        let dir = std::env::temp_dir().join(format!("tauri-hasgard-xdg-precedence-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create xdg test dir");
        let xdg_sock = dir.join("tauri-hasgard-xdg.sock");
        let tmp_sock =
            std::path::PathBuf::from(format!("/tmp/tauri-hasgard-newer-tmp-test-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&tmp_sock);
        std::fs::write(&xdg_sock, b"").expect("create xdg socket file");
        std::fs::write(&tmp_sock, b"").expect("create newer tmp socket file");

        // SAFETY: serial attribute serializes tests that touch XDG_RUNTIME_DIR.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &dir) };
        let result = resolve_socket(None);
        unsafe { std::env::remove_var("XDG_RUNTIME_DIR") };

        let _ = std::fs::remove_file(&xdg_sock);
        let _ = std::fs::remove_file(&tmp_sock);
        let _ = std::fs::remove_dir(&dir);

        assert_eq!(result.expect("socket found"), xdg_sock);
    }

    #[test]
    #[cfg(unix)]
    #[serial]
    fn test_resolve_socket_falls_back_to_tmp_when_xdg_unset() {
        let tmp_sock =
            std::path::PathBuf::from(format!("/tmp/tauri-hasgard-fallback-test-{}.sock", std::process::id()));
        // Remove then recreate to ensure this file has the newest mtime.
        let _ = std::fs::remove_file(&tmp_sock);
        std::fs::write(&tmp_sock, b"").expect("create dummy socket in /tmp");

        unsafe { std::env::remove_var("XDG_RUNTIME_DIR") };
        let result = resolve_socket(None);

        let _ = std::fs::remove_file(&tmp_sock);

        // Assert the result is a valid tauri-hasgard socket path, not an exact path,
        // to avoid flakiness if other sockets exist in /tmp with newer mtime.
        let found = result.expect("socket found in /tmp");
        let name = found.file_name().and_then(|n| n.to_str()).expect("socket has a filename");
        assert!(
            name.starts_with("tauri-hasgard-")
                && std::path::Path::new(name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("sock")),
            "expected a tauri-hasgard-*.sock path, got: {found:?}"
        );
    }

    #[test]
    fn test_resolve_socket_returns_explicit_path() {
        let explicit = std::path::PathBuf::from("/tmp/my-explicit.sock");
        let result = resolve_socket(Some(explicit.clone()));
        assert_eq!(result.expect("explicit path returned"), explicit);
    }

    #[test]
    #[cfg(windows)]
    #[serial]
    fn test_resolve_socket_windows_reads_registry() {
        let dir = std::env::temp_dir().join(format!("tauri-hasgard-reg-test-{}", std::process::id()));
        let instances_dir = dir.join("tauri-hasgard").join("instances");
        std::fs::create_dir_all(&instances_dir).expect("create reg test dir");

        let pipe = r"\\.\pipe\tauri-hasgard-testapp";
        // Use the current process id so the liveness check in
        // `resolve_socket_windows` doesn't skip this mock entry as stale.
        std::fs::write(
            instances_dir.join("testapp.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "pid": std::process::id(),
                "pipe": pipe,
                "created_at": 1_745_200_000_u64
            }))
            .expect("serialize mock entry"),
        )
        .expect("write mock registry file");

        unsafe { std::env::set_var("LOCALAPPDATA", &dir) };
        let result = resolve_socket(None);
        unsafe { std::env::remove_var("LOCALAPPDATA") };

        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(result.expect("pipe found"), std::path::PathBuf::from(pipe));
    }

    #[test]
    #[cfg(windows)]
    fn test_resolve_socket_windows_returns_explicit() {
        let explicit = std::path::PathBuf::from(r"\\.\pipe\my-explicit");
        let result = resolve_socket(Some(explicit.clone()));
        assert_eq!(result.expect("explicit path returned"), explicit);
    }

    #[test]
    #[cfg(windows)]
    #[serial]
    fn test_resolve_socket_windows_picks_newest_instance() {
        let dir = std::env::temp_dir().join(format!("tauri-hasgard-reg-newest-test-{}", std::process::id()));
        let instances_dir = dir.join("tauri-hasgard").join("instances");
        std::fs::create_dir_all(&instances_dir).expect("create reg test dir");

        // Both entries must use live PIDs — otherwise the liveness filter in
        // `resolve_socket_windows` would skip them as stale and the test
        // would flake. Using the current process id keeps both "alive".
        let live_pid = std::process::id();
        let old_entry = serde_json::json!({
            "pid": live_pid,
            "pipe": r"\\.\pipe\tauri-hasgard-old",
            "created_at": 1000
        });
        let new_entry = serde_json::json!({
            "pid": live_pid,
            "pipe": r"\\.\pipe\tauri-hasgard-new",
            "created_at": 2000
        });
        std::fs::write(
            instances_dir.join("old_app.json"),
            serde_json::to_string(&old_entry).expect("serialize old entry"),
        )
        .expect("write mock old instance");
        std::fs::write(
            instances_dir.join("new_app.json"),
            serde_json::to_string(&new_entry).expect("serialize new entry"),
        )
        .expect("write mock new instance");

        unsafe { std::env::set_var("LOCALAPPDATA", &dir) };
        let result = resolve_socket(None);
        unsafe { std::env::remove_var("LOCALAPPDATA") };

        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(result.expect("pipe found"), std::path::PathBuf::from(r"\\.\pipe\tauri-hasgard-new"));
    }

    #[test]
    fn test_read_script_valid() {
        let mut reader = std::io::Cursor::new(b"document.title");
        assert_eq!(read_script(&mut reader).expect("read_script succeeds"), "document.title");
    }

    #[test]
    fn test_read_script_empty_errors() {
        let mut reader = std::io::Cursor::new(b"");
        let err = read_script(&mut reader).expect_err("empty input rejected");
        assert!(err.to_string().contains("empty or blank"), "got: {err}");
    }

    #[test]
    fn test_read_script_blank_errors() {
        let mut reader = std::io::Cursor::new(b"   \n  ");
        let err = read_script(&mut reader).expect_err("blank input rejected");
        assert!(err.to_string().contains("empty or blank"), "got: {err}");
    }

    // ─── build_wait_params (issue #74) ────────────────────────────────────────

    #[test]
    fn test_build_wait_params_expression_sends_no_selector_or_gone() {
        let p = build_wait_params(None, None, Some("window.ready === true"), None, false, 3000);
        assert_eq!(p, json!({"expression": "window.ready === true", "timeout": 3000}));
        assert!(p.get("gone").is_none(), "an expression wait has no element, so `gone` must not be sent");
    }

    #[test]
    fn test_build_wait_params_expression_carries_poll_interval_only_when_given() {
        let with_poll = build_wait_params(None, None, Some("x"), Some(25), false, 3000);
        assert_eq!(with_poll["poll"], json!(25));
        let without = build_wait_params(None, None, Some("x"), None, false, 3000);
        assert!(without.get("poll").is_none(), "no --poll must leave the bridge default in place");
    }

    #[test]
    fn test_build_wait_params_expression_wins_over_a_positional_target() {
        let p = build_wait_params(Some("#ignored"), None, Some("x"), None, false, 1000);
        assert!(p.get("selector").is_none());
        assert!(p.get("ref").is_none());
        assert_eq!(p["expression"], json!("x"));
    }

    #[test]
    fn test_build_check_params_without_state_omits_checked_so_the_bridge_toggles() {
        let params = build_check_params("#agree", None);
        assert_eq!(params, json!({"selector": "#agree"}));
        assert!(params.get("checked").is_none(), "no --state must send no `checked` key, not `checked: false`");
    }

    #[test]
    fn test_build_check_params_maps_on_and_off_to_an_explicit_boolean() {
        assert_eq!(build_check_params("#agree", Some("on")), json!({"selector": "#agree", "checked": true}));
        assert_eq!(build_check_params("#agree", Some("off")), json!({"selector": "#agree", "checked": false}));
    }

    #[test]
    fn test_build_check_params_keeps_ref_targets_intact() {
        assert_eq!(build_check_params("@e3", Some("on")), json!({"ref": "e3", "checked": true}));
    }

    #[test]
    fn test_build_wait_params_positional_css_selector_routes_to_selector() {
        let p = build_wait_params(Some("#trigger"), None, None, None, false, 1000);
        assert_eq!(p, json!({"selector": "#trigger", "gone": false, "timeout": 1000}));
    }

    #[test]
    fn test_build_wait_params_positional_class_selector_routes_to_selector() {
        let p = build_wait_params(Some(".btn-primary"), None, None, None, false, 5000);
        assert_eq!(p, json!({"selector": ".btn-primary", "gone": false, "timeout": 5000}));
    }

    #[test]
    fn test_build_wait_params_positional_attr_selector_routes_to_selector() {
        let p = build_wait_params(Some("[data-test=foo]"), None, None, None, false, 1000);
        assert_eq!(p, json!({"selector": "[data-test=foo]", "gone": false, "timeout": 1000}));
    }

    #[test]
    fn test_build_wait_params_at_prefix_routes_to_ref() {
        let p = build_wait_params(Some("@e1"), None, None, None, false, 1000);
        assert_eq!(p, json!({"ref": "e1", "gone": false, "timeout": 1000}));
    }

    #[test]
    fn test_build_wait_params_explicit_selector_flag_wins_over_positional() {
        let p = build_wait_params(Some("@e1"), Some("#real"), None, None, false, 1000);
        assert_eq!(p, json!({"selector": "#real", "gone": false, "timeout": 1000}));
    }

    #[test]
    fn test_build_wait_params_no_target_no_selector_yields_empty_payload() {
        let p = build_wait_params(None, None, None, None, true, 2000);
        assert_eq!(p, json!({"gone": true, "timeout": 2000}));
    }

    #[test]
    fn test_build_wait_params_coords_fall_back_to_selector_for_syntax_error() {
        // wait does not act on coordinates; pass through verbatim so
        // `document.querySelector("100,200")` raises a `SyntaxError`
        // instead of the bridge silently waiting on a `MutationObserver`.
        let p = build_wait_params(Some("100,200"), None, None, None, false, 1000);
        assert_eq!(p, json!({"selector": "100,200", "gone": false, "timeout": 1000}));
    }

    #[test]
    fn test_build_wait_params_propagates_gone_flag() {
        let p = build_wait_params(Some("#x"), None, None, None, true, 500);
        assert_eq!(p, json!({"selector": "#x", "gone": true, "timeout": 500}));
    }

    #[test]
    fn test_build_wait_params_empty_ref_at_alone_drops_to_no_target() {
        // `@` strips to an empty ref. We omit it so the bridge `waitFor`
        // rejects immediately instead of hanging on `MutationObserver`.
        let p = build_wait_params(Some("@"), None, None, None, false, 1000);
        assert_eq!(p, json!({"gone": false, "timeout": 1000}));
    }
}

#[cfg(test)]
mod click_param_tests {
    use super::*;

    #[test]
    fn a_bare_click_sends_only_the_target() {
        // No option keys at all, so the bridge defaults stay in force.
        assert_eq!(click_params("#save", &[], None, None, None), json!({"selector": "#save"}));
    }

    #[test]
    fn every_option_reaches_the_bridge_under_its_wire_name() {
        let modifiers = vec!["Shift".to_owned(), "Meta".to_owned()];
        assert_eq!(
            click_params("@e3", &modifiers, Some("right"), Some(2), Some((3.0, 4.0))),
            json!({
                "ref": "e3",
                "modifiers": ["Shift", "Meta"],
                "button": "right",
                "clickCount": 2,
                "position": {"x": 3.0, "y": 4.0},
            })
        );
    }

    #[test]
    fn an_empty_modifier_list_is_omitted_rather_than_sent_as_an_empty_array() {
        assert_eq!(click_params("#save", &[], None, None, None).get("modifiers"), None);
    }

    #[test]
    fn a_zero_position_is_sent_rather_than_treated_as_absent() {
        // (0,0) is the top-left corner, a real target -- dropping it would
        // silently retarget the press to the centre.
        assert_eq!(click_params("#canvas", &[], None, None, Some((0.0, 0.0)))["position"], json!({"x": 0.0, "y": 0.0}));
    }

    #[test]
    fn dblclick_is_expressed_as_a_click_count() {
        assert_eq!(click_params("#cell", &[], None, Some(2), None)["clickCount"], json!(2));
    }
}

#[cfg(test)]
mod conformance;
