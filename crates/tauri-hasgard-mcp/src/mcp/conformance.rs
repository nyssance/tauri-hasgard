//! Every tool argument reaches the application, and every parameter of the protocol can
//! be reached through a tool or is named here as one that cannot.
//!
//! A tool that advertises an argument and never sends it answers for something the
//! caller did not ask about. So each argument of each tool is varied in turn against a
//! stand-in application, and the requests that leave must change with it. What leaves is
//! checked against the protocol's description on the way, by the client itself.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::{HasgardMcpServer, build_tools_with_flag, normalize_tool_name};
use crate::methods;

type Calls = Vec<(String, Value)>;

/// A one-pixel PNG, for the tools that decode what `screenshot` answers.
const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// Runs one tool call against an application that answers every method with a value of
/// the shape it declares, and returns the requests the call made. `None` when the tool
/// refused the arguments before asking the application anything.
async fn requests(tool: &str, arguments: &Value) -> Option<Calls> {
    let calls = Arc::new(Mutex::new(Calls::new()));
    let log = calls.clone();
    // A server of its own each time: one that has answered a download would wait for another.
    let server = HasgardMcpServer::in_process(
        move |method, params| {
            log.lock().expect("log").push((method.clone(), params));
            async move {
                Ok(match method.as_str() {
                    "screenshot" => json!(PNG),
                    _ => methods::sample_result(&method).expect("a tool calls only methods the protocol has"),
                })
            }
        },
        Some("main".to_owned()),
    )
    .with_dangerous_tools(true);
    let call = server.call_tool_by_name(tool, arguments.as_object().expect("arguments").clone());
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), call).await.expect("a tool call ends");
    let made = calls.lock().expect("log").clone();
    match outcome {
        // Refused by the tool itself, before anything was asked.
        Err(_) if made.is_empty() => None,
        // Refused by the client: the request is not one the protocol describes. A tool of
        // several actions is refused an argument of another action this way. An argument
        // that is refused wherever it is given never changes a request, and fails below.
        Ok(result) if made.is_empty() && result.is_error == Some(true) => None,
        _ => Some(made),
    }
}

/// The calls a tool is tried with: one per distinct thing it does.
fn baselines(tool: &str) -> Vec<Value> {
    match tool {
        "clipboard" => vec![json!({"action": "read"}), json!({"action": "write", "text": "alpha"})],
        "cookies" => vec![
            json!({"action": "get"}),
            json!({"action": "set", "name": "alpha", "value": "alpha", "url": "https://example.test/a"}),
            json!({"action": "clear"}),
        ],
        "dialog" => ["accept", "dismiss", "list", "clear"].iter().map(|action| json!({"action": action})).collect(),
        "downloads" => {
            ["list", "wait", "set_directory", "clear"].iter().map(|action| json!({"action": action})).collect()
        }
        "event" => vec![
            json!({"action": "emit", "event": "alpha"}),
            json!({"action": "listen", "event": "alpha"}),
            json!({"action": "unlisten", "event": "alpha"}),
            json!({"action": "list"}),
            json!({"action": "clear"}),
        ],
        "native_dialog" => {
            ["accept", "dismiss", "manual", "list", "clear"].iter().map(|action| json!({"action": action})).collect()
        }
        "route" => vec![
            json!({"action": "fulfill", "pattern": "**/alpha"}),
            json!({"action": "abort", "pattern": "**/alpha"}),
            json!({"action": "list"}),
            json!({"action": "clear"}),
        ],
        "window" => vec![
            json!({"action": "state"}),
            json!({"action": "resize", "width": 300, "height": 200}),
            json!({"action": "move", "x": 10, "y": 20}),
            json!({"action": "minimize"}),
            json!({"action": "maximize"}),
            json!({"action": "restore"}),
            json!({"action": "close"}),
        ],
        "wait" => vec![
            json!({"target": "@e1"}),
            json!({"selector": "#a"}),
            json!({"expression": "true"}),
            json!({"url": "**/alpha"}),
        ],
        "drag" => vec![json!({"source": "#a", "target": "#b"}), json!({"source": "#a", "offset": {"x": 1, "y": 2}})],
        "select" => vec![json!({"target": "#a", "value": "alpha"}), json!({"target": "#a", "values": ["alpha"]})],
        "drop" | "set_input_files" => vec![json!({"target": "#a", "files": [local_file("alpha")]})],
        "video_start" => vec![json!({"output_path": "/tmp/hasgard-conformance-a.mp4"})],
        "query" => vec![json!({"by": "text", "value": "alpha"}), json!({"by": "role", "value": "button"})],
        "assert_count" => vec![json!({"selector": "#a", "expected": 1})],
        _ => {
            let schema = tool_schema(tool);
            let mut call = serde_json::Map::new();
            for name in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                call.insert(name.to_owned(), candidates(name, &schema["properties"][name]).remove(0));
            }
            vec![Value::Object(call)]
        }
    }
}

/// A file on disk for the tools that read the files they are given.
fn local_file(name: &str) -> Value {
    let path = std::env::temp_dir().join(format!("hasgard-conformance-{name}.txt"));
    std::fs::write(&path, name).expect("a temporary file");
    json!(path)
}

fn tool_schema(tool: &str) -> Value {
    let listed = build_tools_with_flag(true);
    let found = listed.iter().find(|listed| normalize_tool_name(&listed.name) == tool).expect("a listed tool");
    Value::Object(found.input_schema.as_ref().clone())
}

/// Values to try an argument with: at least two, so that one differs from a baseline's.
fn candidates(name: &str, property: &Value) -> Vec<Value> {
    if let Some(values) = property["enum"].as_array() {
        return values.clone();
    }
    match (name, property["type"].as_str()) {
        // A target is a selector, a reference or a point; each becomes parameters of its own.
        ("target" | "source", _) => vec![json!("#a"), json!("#b"), json!("@e1"), json!("10,20")],
        ("selector", _) => vec![json!("#a"), json!("#b")],
        ("ref", _) => vec![json!("e1"), json!("e2")],
        ("frame", _) => vec![json!(["#outer"]), json!(["#outer", "#inner"])],
        ("url", _) => vec![json!("https://example.test/a"), json!("https://example.test/b")],
        ("output_path", _) => {
            vec![json!("/tmp/hasgard-conformance-a.png"), json!("/tmp/hasgard-conformance-b.png")]
        }
        ("path", _) => vec![json!(std::env::temp_dir()), json!("/")],
        ("key", _) => vec![json!("Enter"), json!("Tab")],
        ("load", _) => vec![json!("load"), json!("domcontentloaded")],
        ("by", _) => vec![json!("text"), json!("label")],
        ("script" | "expression" | "wait_for", _) => vec![json!("1"), json!("2")],
        ("modifiers", _) => vec![json!(["Shift"]), json!(["Alt"])],
        ("position" | "offset", _) => vec![json!({"x": 1, "y": 2}), json!({"x": 3, "y": 4})],
        ("files", _) => vec![json!([local_file("alpha")]), json!([local_file("beta")])],
        ("reference", _) => {
            vec![json!({"elements": []}), json!({"elements": [{"ref": "e1", "role": "button", "depth": 0}]})]
        }
        ("timeout", _) => vec![json!(300), json!(400)],
        (_, Some("boolean")) => vec![json!(true), json!(false)],
        (_, Some("integer")) => vec![json!(3), json!(4)],
        (_, Some("number")) => vec![json!(3.5), json!(4.5)],
        (_, Some("array")) => vec![json!(["alpha"]), json!(["beta"])],
        (_, Some("object") | None) => vec![json!({"alpha": 1}), json!({"beta": 2})],
        _ => vec![json!("alpha"), json!("beta")],
    }
}

/// Arguments that are acted on by the server itself and send nothing of their own.
const LOCAL: &[(&str, &str, &str)] = &[
    ("assert_contains", "expected", "compared with the text the application answers"),
    ("assert_text", "expected", "compared with the text the application answers"),
    ("assert_value", "expected", "compared with the value the application answers"),
    ("assert_count", "expected", "compared with the count the application answers"),
    ("assert_url", "expected", "compared with the address the application answers"),
    ("clipboard", "window", "the clipboard belongs to the system, not to a window"),
];

/// Tools that read a file or a script and run it step by step; their steps are requests
/// the scenario and replay tests follow.
const SCRIPTED: &[&str] = &["replay", "run_scenario"];

/// Parameters of the protocol no tool sends, each with the reason. `*` stands for every
/// method, or for every parameter of one.
const NOT_REACHED: &[(&str, &str, &str)] = &[
    ("click", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("hover", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("fill", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("type", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("check", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("select", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("*", "index", "a tool's target is one string: a selector, a reference or a point, with no match number"),
    ("dblclick", "*", "the dblclick tool sends `click` with a click count of two"),
    ("filter", "*", "a model narrows by text with `query`; `filter` serves the Playwright locator chain"),
    ("drag", "ref", "the tool names what to drag in `source`"),
    ("drag", "selector", "the tool names what to drag in `source`"),
    ("drag", "x", "the tool names what to drag in `source`"),
    ("drag", "y", "the tool names what to drag in `source`"),
    ("console.getLogs", "since", "the tool reads the last entries; reading from a time serves following the log"),
    ("console.getLogs", "sinceId", "the tool reads the last entries; reading from an id serves following the log"),
    ("network.getRequests", "sinceId", "the tool reads the last entries; reading from an id serves following the log"),
    ("record.add", "*", "the recorder is fed by the server itself as its tools run, not by a tool"),
];

fn without_remaining_time(calls: Calls) -> Calls {
    // `downloads.wait` is sent what is left of the tool's own timeout, which differs by run.
    calls
        .into_iter()
        .map(|(method, mut params)| {
            if method == "downloads.wait"
                && let Some(params) = params.as_object_mut()
            {
                params.remove("timeout");
            }
            (method, params)
        })
        .collect()
}

#[tokio::test]
async fn every_tool_argument_reaches_the_application_and_every_parameter_has_a_tool() {
    let mut ignored = Vec::new();
    let mut refused = Vec::new();
    let mut reached: BTreeSet<(String, String)> = BTreeSet::new();
    for listed in build_tools_with_flag(true) {
        let tool = normalize_tool_name(&listed.name).to_owned();
        if SCRIPTED.contains(&tool.as_str()) {
            continue;
        }
        let schema = tool_schema(&tool);
        let properties = schema["properties"].as_object().cloned().unwrap_or_default();
        let baselines = baselines(&tool);
        let mut forwarded: BTreeSet<&str> = BTreeSet::new();
        // The values a schema enumerates, and those of them some call was accepted with.
        let mut offered: BTreeSet<(String, String)> = BTreeSet::new();
        let mut taken: BTreeSet<(String, String)> = BTreeSet::new();
        for baseline in &baselines {
            let plain = requests(&tool, baseline)
                .await
                .unwrap_or_else(|| panic!("{tool} must accept its baseline call {baseline}"));
            assert!(!plain.is_empty(), "{tool} {baseline} asked the application nothing");
            for (method, params) in &plain {
                for name in params.as_object().into_iter().flat_map(serde_json::Map::keys) {
                    reached.insert((method.clone(), name.clone()));
                }
            }
            for (name, property) in &properties {
                let enumerated = property["enum"].is_array();
                for candidate in candidates(name, property) {
                    if baseline.get(name) == Some(&candidate) {
                        taken.insert((name.clone(), candidate.to_string()));
                        continue;
                    }
                    let mut varied = baseline.clone();
                    varied[name] = candidate.clone();
                    if enumerated {
                        offered.insert((name.clone(), candidate.to_string()));
                    }
                    let Some(made) = requests(&tool, &varied).await else { continue };
                    taken.insert((name.clone(), candidate.to_string()));
                    for (method, params) in &made {
                        for sent in params.as_object().into_iter().flat_map(serde_json::Map::keys) {
                            reached.insert((method.clone(), sent.clone()));
                        }
                    }
                    let changed = if name == "timeout" {
                        made != plain
                    } else {
                        without_remaining_time(made) != without_remaining_time(plain.clone())
                    };
                    if changed {
                        forwarded.insert(name);
                    }
                }
            }
        }
        for (name, value) in offered.difference(&taken) {
            refused.push(format!("{tool}.{name} = {value}"));
        }
        for name in properties.keys() {
            let local = LOCAL.iter().any(|(owner, argument, _)| *owner == tool && argument == name);
            match (forwarded.contains(name.as_str()), local) {
                (false, false) => ignored.push(format!("{tool}.{name}")),
                (true, true) => panic!("{tool}.{name} is listed as local but changes what is sent"),
                _ => {}
            }
        }
    }
    assert!(refused.is_empty(), "values a tool's schema enumerates and no call is accepted with: {refused:?}");
    assert!(ignored.is_empty(), "arguments a tool advertises and never sends: {ignored:?}");

    let mut unreached = Vec::new();
    for method in methods::names() {
        for (param, _) in methods::params(method).expect("described") {
            let listed = NOT_REACHED
                .iter()
                .any(|(owner, name, _)| (*owner == method || *owner == "*") && (*name == param || *name == "*"));
            let sent = reached.contains(&(method.to_owned(), param.to_owned()));
            if !sent && !listed {
                unreached.push(format!("{method}.{param}"));
            }
        }
    }
    assert!(unreached.is_empty(), "parameters no tool can send, and NOT_REACHED does not explain: {unreached:?}");
}
