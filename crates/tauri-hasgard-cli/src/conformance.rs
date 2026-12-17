//! Every option of every command reaches the application, and every parameter of the
//! protocol can be given on the command line or is named here as one that cannot.
//!
//! The commands are read from the parser itself, so a new one is covered the day it is
//! added: each of its arguments is varied in turn against a stand-in application, and the
//! requests that leave must change with it. The client checks each request against the
//! protocol's description on the way out.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tauri_hasgard_mcp::client::Client;
use tauri_hasgard_mcp::{RpcError, methods};

use super::{Scope, parse_cli, run_command};

type Calls = Vec<(String, Value)>;

const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// Parses a command line and runs it against an application that answers every method
/// with a value of the shape it declares. An error when the line does not parse, or when
/// the command was refused before the application was asked anything.
async fn requests(line: &[String]) -> Result<Calls, String> {
    let args = parse_cli(std::iter::once("tauri-hasgard".to_owned()).chain(line.iter().cloned()))
        .map_err(|refused| refused.to_string())?;
    let asserting = line.first().is_some_and(|word| word == "assert");
    let calls = Arc::new(Mutex::new(Calls::new()));
    let log = calls.clone();
    let mut client = Client::in_process(Arc::new(move |method, params| {
        log.lock().expect("log").push((method.clone(), params));
        Box::pin(async move {
            // An assertion that does not hold ends the process. Its request is what is looked
            // at here, so the application refuses it and the command stops there.
            if asserting {
                return Err(RpcError { code: -32000, message: "no answer".to_owned(), data: None });
            }
            Ok(match method.as_str() {
                "screenshot" => json!(PNG),
                _ => methods::sample_result(&method).expect("a command calls only methods the protocol has"),
            })
        })
    }));
    let scope = Scope { window: args.window.as_deref(), frame: &args.frame };
    let run = run_command(&mut client, args.command, scope);
    // What the command makes of the answers is its own tests' matter; here only what it asked counts.
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), run).await.expect("a command ends");
    let made = calls.lock().expect("log").clone();
    match outcome {
        Err(refused) if made.is_empty() => Err(format!("{refused:#}")),
        _ if made.is_empty() => Err("it asked the application nothing".to_owned()),
        _ => Ok(made),
    }
}

fn temp(name: &str) -> String {
    let path = std::env::temp_dir().join(format!("hasgard-cli-conformance-{name}"));
    std::fs::write(&path, r#"{"elements":[]}"#).expect("a temporary file");
    path.display().to_string()
}

/// Strings to try an argument with. Whatever the parser refuses is passed over.
fn candidates(argument: &clap::Arg) -> Vec<String> {
    let listed: Vec<String> = argument.get_possible_values().iter().map(|value| value.get_name().to_owned()).collect();
    if !listed.is_empty() {
        return listed;
    }
    let mut values: Vec<String> = [
        "#a",
        "#b",
        "@e1",
        "10,20",
        "3",
        "4",
        "alpha",
        "beta",
        "up",
        "left",
        "30,40",
        "png",
        "Enter",
        "Tab",
        "load",
        "domcontentloaded",
        "https://example.test/a",
        "https://example.test/b",
        r#"{"alpha":1}"#,
        r#"{"beta":2}"#,
    ]
    .map(str::to_owned)
    .into();
    values.push(temp("a.json"));
    values.push(temp("b.json"));
    values
}

/// Commands that do not ask the application, or whose requests are followed elsewhere.
const NOT_COMMANDS: &[(&str, &str)] = &[
    ("mcp", "serves the protocol's tools; the server has its own test of this kind"),
    ("run", "runs a scenario file step by step"),
    ("replay", "runs a recording step by step"),
    ("native-move", "moves the real pointer and asks the application nothing"),
];

/// Command lines to start from, where the required arguments alone do not make a call or
/// where a command does several things.
fn baselines(path: &str) -> Option<Vec<Vec<&'static str>>> {
    Some(match path {
        "wait" => vec![vec!["#a"], vec!["--expression", "true"], vec!["--url", "**/alpha"], vec!["--load", "load"]],
        "scroll" => vec![vec!["down"]],
        // The command reads the files it is given.
        "drop" => vec![vec!["#a", "--file", Box::leak(temp("a.json").into_boxed_str())]],
        "query" => vec![vec!["alpha", "--by", "text"], vec!["button", "--by", "role"]],
        "downloads set-directory" => vec![vec!["/"], vec!["--reset"]],
        "press" => vec![vec!["Enter"], vec!["Enter", "--wait-for", "1"]],
        // Without a script the command reads one from standard input.
        "eval" => vec![vec!["1"]],
        "drag" => vec![vec!["#a", "#b"], vec!["#a", "--offset", "10,20"]],
        _ => return None,
    })
}

/// Arguments the command acts on itself and sends nothing for.
const LOCAL: &[(&str, &str, &str)] = &[
    ("*", "json", "how the answer is printed"),
    ("*", "socket", "which application to connect to"),
    ("screenshot", "path", "where the command saves the image it is answered with"),
    ("logs", "follow", "repeats the command, reading from the last entry it printed"),
    ("network", "follow", "repeats the command, reading from the last entry it printed"),
    ("assert text", "expected", "compared with the text the application answers"),
    ("assert contains", "expected", "compared with the text the application answers"),
    ("assert value", "expected", "compared with the value the application answers"),
    ("assert count", "expected", "compared with the count the application answers"),
    ("assert url", "expected", "compared with the address the application answers"),
];

/// Arguments that name a file the command itself writes. They are not varied: the test
/// would write wherever the value points.
const WRITES: &[(&str, &str)] = &[("snapshot", "save"), ("record stop", "output")];

/// Parameters of the protocol no command sends, each with the reason. `*` stands for
/// every method, or for every parameter of one.
const NOT_REACHED: &[(&str, &str, &str)] = &[
    ("click", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("hover", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("fill", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("type", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("check", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("select", "timeout", "the CEF runtime's own wait for an actionable element; left at its default"),
    ("*", "index", "a target is one word: a selector, a reference or a point, with no match number"),
    ("dblclick", "*", "the dblclick command sends `click` with a click count of two"),
    ("filter", "*", "narrowing by text is `query` here; `filter` serves the Playwright locator chain"),
    ("drag", "ref", "what to drag is named in `source`"),
    ("drag", "selector", "what to drag is named in `source`"),
    ("drag", "x", "what to drag is named in `source`"),
    ("drag", "y", "what to drag is named in `source`"),
    ("select", "values", "the command selects one option; several are the Playwright client's and the MCP tool's"),
    ("console.getLogs", "since", "reading from a time is the Playwright client's"),
    ("console.getLogs", "sinceId", "sent by `--follow`, which repeats until interrupted and is not run here"),
    ("network.getRequests", "sinceId", "sent by `--follow`, which repeats until interrupted and is not run here"),
    ("downloads.wait", "session", "the command waits from an id; a session and what to leave out are the MCP server's"),
    ("downloads.wait", "except", "the command waits from an id; a session and what to leave out are the MCP server's"),
    ("record.add", "*", "the recorder is fed by the MCP server as its tools run"),
];

struct Leaf {
    path: Vec<String>,
    command: clap::Command,
}

fn leaves(command: &clap::Command, path: &[String], found: &mut Vec<Leaf>) {
    let mut any = false;
    for inner in command.get_subcommands() {
        if inner.get_name() == "help" {
            continue;
        }
        any = true;
        let mut deeper = path.to_vec();
        deeper.push(inner.get_name().to_owned());
        leaves(inner, &deeper, found);
    }
    if !any && !path.is_empty() {
        found.push(Leaf { path: path.to_vec(), command: command.clone() });
    }
}

/// The command with the arguments its parser insists on, each with the first value it accepts.
fn required_line(leaf: &Leaf, arguments: &[&clap::Arg]) -> Vec<String> {
    let parse = |line: &[String]| parse_cli(std::iter::once("tauri-hasgard".to_owned()).chain(line.iter().cloned()));
    let mut positionals: Vec<String> = Vec::new();
    let mut options: Vec<String> = Vec::new();
    for _ in 0..=arguments.len() {
        let line: Vec<String> = leaf.path.iter().chain(&positionals).chain(&options).cloned().collect();
        let Err(refused) = parse(&line) else { return line };
        if refused.kind() != clap::error::ErrorKind::MissingRequiredArgument {
            return line;
        }
        // The parser names what it misses as it prints it: `<PATH>` or `--output <OUTPUT>`.
        let Some(clap::error::ContextValue::Strings(missing)) = refused.get(clap::error::ContextKind::InvalidArg)
        else {
            return line;
        };
        let first = &missing[0];
        let argument = arguments
            .iter()
            .find(|argument| match argument.get_long() {
                Some(long) if !argument.is_positional() => first.starts_with(&format!("--{long}")),
                _ => argument.is_positional() && argument.get_index() == Some(positionals.len() + 1),
            })
            .unwrap_or_else(|| panic!("`{}` misses {first}, which is none of its arguments", line.join(" ")));
        // A file the command writes goes where a test may write.
        let writes = WRITES.iter().any(|(command, name)| *command == leaf.path.join(" ") && *name == argument.get_id());
        let values = if writes { vec![temp("written")] } else { candidates(argument) };
        let fits = |value: &String| {
            let mut tried = line.clone();
            if !argument.is_positional() {
                tried.push(format!("--{}", argument.get_long().expect("an option has a name")));
            }
            tried.push(value.clone());
            // Still missing another argument is no fault of this value.
            parse(&tried)
                .map_or_else(|refused| refused.kind() == clap::error::ErrorKind::MissingRequiredArgument, |_| true)
        };
        let value = values.iter().find(|value| fits(value)).unwrap_or(&values[0]).clone();
        if argument.is_positional() {
            positionals.push(value);
        } else {
            options.push(format!("--{}", argument.get_long().expect("an option has a name")));
            options.push(value);
        }
    }
    leaf.path.iter().chain(&positionals).chain(&options).cloned().collect()
}

fn takes_value(argument: &clap::Arg) -> bool {
    !matches!(argument.get_action(), clap::ArgAction::SetTrue | clap::ArgAction::SetFalse | clap::ArgAction::Count)
}

/// The line with one argument given, or given differently.
fn varied(leaf: &Leaf, base: &[String], argument: &clap::Arg, value: &str) -> Option<Vec<String>> {
    let mut line = base.to_vec();
    if argument.is_positional() {
        // Positionals follow the command's own words, in order; options in a baseline come after them.
        let position = argument.get_index()? - 1 + leaf.path.len();
        let given = line.iter().skip(leaf.path.len()).take_while(|word| !word.starts_with("--")).count();
        let slot = leaf.path.len() + given;
        match position.cmp(&slot) {
            std::cmp::Ordering::Less => line[position] = value.to_owned(),
            std::cmp::Ordering::Equal => line.insert(slot, value.to_owned()),
            std::cmp::Ordering::Greater => return None,
        }
        return Some(line);
    }
    let flag = format!("--{}", argument.get_long()?);
    if let Some(at) = line.iter().position(|word| *word == flag) {
        if takes_value(argument) {
            line[at + 1] = value.to_owned();
        } else {
            line.remove(at);
        }
    } else {
        line.push(flag);
        if takes_value(argument) {
            line.push(value.to_owned());
        }
    }
    Some(line)
}

fn sent(calls: &Calls, reached: &mut BTreeSet<(String, String)>) {
    for (method, params) in calls {
        for name in params.as_object().into_iter().flat_map(serde_json::Map::keys) {
            reached.insert((method.clone(), name.clone()));
        }
    }
}

/// Whether the value appears anywhere in the parameters.
fn holds(params: &Value, value: &str) -> bool {
    match params {
        Value::String(held) => held == value,
        Value::Array(items) => items.iter().any(|item| holds(item, value)),
        Value::Object(fields) => fields.values().any(|field| holds(field, value)),
        other => *other.to_string() == *value,
    }
}

fn listed(table: &[(&str, &str, &str)], owner: &str, name: &str) -> bool {
    table
        .iter()
        .any(|(listed, argument, _)| (*listed == owner || *listed == "*") && (*argument == name || *argument == "*"))
}

#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one walk over every command, kept in one place")]
async fn every_option_reaches_the_application_and_every_parameter_has_an_option() {
    let mut root = <super::Cli as clap::CommandFactory>::command();
    root.build();
    let mut found = Vec::new();
    leaves(&root, &[], &mut found);
    let mut ignored = Vec::new();
    let mut refused = Vec::new();
    let mut untried = Vec::new();
    let mut silent = Vec::new();
    let mut reached = BTreeSet::new();
    for leaf in &found {
        let path = leaf.path.join(" ");
        if NOT_COMMANDS.iter().any(|(command, _)| path == *command) {
            continue;
        }
        let arguments: Vec<&clap::Arg> = leaf
            .command
            .get_arguments()
            .filter(|argument| !matches!(argument.get_id().as_str(), "help" | "version"))
            .collect();
        let writes = |argument: &&clap::Arg| {
            WRITES.iter().any(|(command, name)| *command == path && *name == argument.get_id().as_str())
        };
        let starts: Vec<Vec<String>> = match baselines(&path) {
            Some(lines) => lines
                .into_iter()
                .map(|line| leaf.path.iter().cloned().chain(line.into_iter().map(str::to_owned)).collect())
                .collect(),
            None => vec![required_line(leaf, &arguments)],
        };
        let mut forwarded: BTreeSet<String> = BTreeSet::new();
        let mut accepted: BTreeSet<String> = BTreeSet::new();
        // The values the parser enumerates, and those of them some command line was accepted with.
        let mut offered: BTreeSet<(String, String)> = BTreeSet::new();
        let mut taken: BTreeSet<(String, String)> = BTreeSet::new();
        let mut asked: Vec<(Vec<String>, Calls)> = Vec::new();
        for base in &starts {
            let plain = match requests(base).await {
                Ok(plain) => plain,
                Err(why) => {
                    silent.push(format!("`{}`: {}", base.join(" "), why.lines().next().unwrap_or_default()));
                    continue;
                }
            };
            sent(&plain, &mut reached);
            // An option one starting line has and another lacks is told apart by what the two ask.
            for (other, asked) in &asked {
                for argument in &arguments {
                    let Some(long) = argument.get_long() else { continue };
                    let flag = format!("--{long}");
                    if base.contains(&flag) != other.contains(&flag) && *asked != plain {
                        accepted.insert(argument.get_id().to_string());
                        forwarded.insert(argument.get_id().to_string());
                    }
                }
            }
            asked.push((base.clone(), plain.clone()));
            for argument in arguments.iter().filter(|argument| !writes(argument)) {
                let values = if takes_value(argument) { candidates(argument) } else { vec![String::new()] };
                let enumerated = !argument.get_possible_values().is_empty();
                for value in values {
                    let Some(line) = varied(leaf, base, argument, &value) else { continue };
                    if line == *base {
                        taken.insert((argument.get_id().to_string(), value));
                        continue;
                    }
                    if enumerated {
                        offered.insert((argument.get_id().to_string(), value.clone()));
                    }
                    // An option given its default says nothing new; it is sent if the request carries it.
                    let default = argument.get_default_values().iter().any(|default| default.to_str() == Some(&value));
                    if default && plain.iter().any(|(_, params)| holds(params, &value)) {
                        taken.insert((argument.get_id().to_string(), value));
                        accepted.insert(argument.get_id().to_string());
                        forwarded.insert(argument.get_id().to_string());
                        continue;
                    }
                    let Ok(made) = requests(&line).await else { continue };
                    taken.insert((argument.get_id().to_string(), value));
                    sent(&made, &mut reached);
                    accepted.insert(argument.get_id().to_string());
                    if made != plain {
                        forwarded.insert(argument.get_id().to_string());
                    }
                }
            }
        }
        for (name, value) in offered.difference(&taken) {
            refused.push(format!("{path} {name} = {value}"));
        }
        for argument in arguments.iter().filter(|argument| !writes(argument)) {
            let name = argument.get_id().as_str();
            // `--frame` is refused outright by the commands that have no document to scope,
            // and `--window` by those that act on the application.
            if matches!(name, "frame" | "window") && !accepted.contains(name) {
                continue;
            }
            match (forwarded.contains(name), listed(LOCAL, &path, name)) {
                (false, false) if !accepted.contains(name) => untried.push(format!("{path} {name}")),
                (false, false) => ignored.push(format!("{path} {name}")),
                (true, true) if name != "json" && name != "socket" => {
                    panic!("`{path}` {name} is listed as local but changes what is sent")
                }
                _ => {}
            }
        }
    }
    assert!(silent.is_empty(), "command lines this test starts from that asked the application nothing: {silent:#?}");
    assert!(refused.is_empty(), "values the parser enumerates and no command line is accepted with: {refused:#?}");
    assert!(untried.is_empty(), "arguments this test found no accepted value for: {untried:#?}");
    assert!(ignored.is_empty(), "arguments a command takes and never sends: {ignored:#?}");

    let mut unreached = Vec::new();
    for method in methods::names() {
        for (param, _) in methods::params(method).expect("described") {
            if !reached.contains(&(method.to_owned(), param.to_owned())) && !listed(NOT_REACHED, method, param) {
                unreached.push(format!("{method}.{param}"));
            }
        }
    }
    assert!(unreached.is_empty(), "parameters no command can send, and NOT_REACHED does not explain: {unreached:#?}");
}
