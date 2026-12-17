//! The protocol's methods, as `protocol/methods.json` describes them.
//!
//! One description says what each method takes and answers. The plugin checks every
//! request against it before acting, so a parameter no method reads is refused instead
//! of ignored, and the clients check what they are about to send the same way.
//! `protocol-methods.json` is that description without its documentation;
//! `scripts/sync-protocol.mjs` writes it, and copies this file into the client crate.
#![allow(dead_code, reason = "The plugin and the clients each use a part of this shared module")]

use std::sync::OnceLock;

use serde_json::Value;

fn description() -> &'static Value {
    static DESCRIPTION: OnceLock<Value> = OnceLock::new();
    DESCRIPTION.get_or_init(|| {
        serde_json::from_str(include_str!("protocol-methods.json")).expect("the embedded protocol description is JSON")
    })
}

fn method(name: &str) -> Option<&'static Value> {
    description()["methods"].get(name)
}

/// Every method the protocol has.
///
/// # Panics
/// Panics if the embedded description is malformed, which `protocol:check` rules out.
pub fn names() -> impl Iterator<Item = &'static str> {
    description()["methods"].as_object().expect("methods").keys().map(String::as_str)
}

/// The parameters a method declares, each with whether it may be left out. `window`,
/// which every method takes, is not among them.
///
/// # Panics
/// Panics if the embedded description is malformed, which `protocol:check` rules out.
#[must_use]
pub fn params(name: &str) -> Option<Vec<(&'static str, bool)>> {
    let declared = method(name)?["params"].as_object().expect("params");
    Some(declared.iter().map(|(param, field)| (param.as_str(), field["optional"] == true)).collect())
}

/// Whether the method declares the parameter.
#[must_use]
pub fn takes(name: &str, param: &str) -> bool {
    method(name).is_some_and(|method| method["params"].get(param).is_some())
}

/// Whether the method belongs to the application as a whole, and so needs no window.
#[must_use]
pub fn is_application_wide(name: &str) -> bool {
    method(name).is_some_and(|method| method["window"] == "application")
}

/// What a type accepts, in words, for an error message.
fn expected(kind: &Value) -> String {
    match kind {
        Value::String(name) => match name.as_str() {
            "string" => "a string".to_owned(),
            "number" => "a number".to_owned(),
            "integer" => "an integer".to_owned(),
            "uint" => "a non-negative integer".to_owned(),
            "boolean" => "a boolean".to_owned(),
            "null" => "null".to_owned(),
            "json" => "a JSON value".to_owned(),
            named => expected(&description()["types"][&named[1..]]),
        },
        Value::Object(form) => {
            if let Some(values) = form.get("enum").and_then(Value::as_array) {
                let listed: Vec<String> = values.iter().map(ToString::to_string).collect();
                format!("one of {}", listed.join(", "))
            } else if form.contains_key("array") {
                "a list".to_owned()
            } else if let Some(options) = form.get("anyOf").and_then(Value::as_array) {
                let mut listed: Vec<String> = options.iter().map(expected).collect();
                listed.dedup();
                listed.join(" or ")
            } else {
                "an object".to_owned()
            }
        }
        _ => unreachable!("a type is a name or a form"),
    }
}

/// Checks one value against a type. An object may carry fields its type does not list:
/// a result gains fields between versions, and only a call's own parameter names are closed.
fn check(kind: &Value, value: &Value, path: &str) -> Result<(), String> {
    let mismatch = || Err(format!("'{path}' must be {}", expected(kind)));
    match kind {
        Value::String(name) => {
            let matches = match name.as_str() {
                "string" => value.is_string(),
                "number" => value.as_f64().is_some_and(f64::is_finite),
                "integer" => value.is_i64() || value.is_u64(),
                "uint" => value.is_u64(),
                "boolean" => value.is_boolean(),
                "null" => value.is_null(),
                "json" => true,
                named => return check(&description()["types"][&named[1..]], value, path),
            };
            if matches { Ok(()) } else { mismatch() }
        }
        Value::Object(form) => {
            if let Some(values) = form.get("enum").and_then(Value::as_array) {
                if value.is_string() && values.contains(value) { Ok(()) } else { mismatch() }
            } else if let Some(item) = form.get("array") {
                let Some(items) = value.as_array() else { return mismatch() };
                items.iter().enumerate().try_for_each(|(index, entry)| check(item, entry, &format!("{path}[{index}]")))
            } else if let Some(entry) = form.get("map") {
                let Some(entries) = value.as_object() else { return mismatch() };
                entries.iter().try_for_each(|(key, held)| check(entry, held, &format!("{path}.{key}")))
            } else if let Some(options) = form.get("anyOf").and_then(Value::as_array) {
                let mut reasons = options.iter().map(|option| check(option, value, path));
                // The reason from inside the form the value has says more than naming every form.
                let first = reasons.next().expect("anyOf lists types");
                if first.is_ok() || reasons.any(|outcome| outcome.is_ok()) { Ok(()) } else { mismatch() }
            } else {
                let fields = form["object"].as_object().expect("object fields");
                let Some(held) = value.as_object() else { return mismatch() };
                fields.iter().try_for_each(|(name, field)| {
                    let inner = format!("{path}.{name}");
                    match held.get(name) {
                        None | Some(Value::Null) if field["optional"] == true => Ok(()),
                        None => Err(format!("'{inner}' is required")),
                        Some(present) => check(&field["type"], present, &inner),
                    }
                })
            }
        }
        _ => unreachable!("a type is a name or a form"),
    }
}

/// Checks a request's parameters: every name is one the method declares, every required
/// one is there, and each has its type. An optional parameter may be `null`. A method the
/// description does not have is left for the dispatcher to refuse.
///
/// # Errors
/// Returns what is wrong with the parameters, in words fit for the caller.
///
/// # Panics
/// Panics if the embedded description is malformed, which `protocol:check` rules out.
pub fn check_params(name: &str, params: Option<&Value>) -> Result<(), String> {
    let Some(method) = method(name) else { return Ok(()) };
    let declared = method["params"].as_object().expect("params");
    let empty = serde_json::Map::new();
    let given = match params {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(given)) => given,
        Some(_) => return Err("params must be an object of named parameters".to_owned()),
    };
    if method["open"] != true
        && let Some(unknown) = given.keys().find(|key| *key != "window" && !declared.contains_key(*key))
    {
        return Err(format!("{name} does not take '{unknown}'"));
    }
    for (param, field) in declared {
        match given.get(param) {
            None | Some(Value::Null) if field["optional"] == true => {}
            None | Some(Value::Null) => return Err(format!("{name} requires '{param}'")),
            Some(value) => check(&field["type"], value, param).map_err(|reason| format!("{name}: {reason}"))?,
        }
    }
    Ok(())
}

/// Checks what a method answered against the result it declares.
///
/// # Errors
/// Returns where the result departs from the declared one.
pub fn check_result(name: &str, result: &Value) -> Result<(), String> {
    let Some(method) = method(name) else { return Ok(()) };
    check(&method["result"], result, "result").map_err(|reason| format!("{name}: {reason}"))
}

fn sample(kind: &Value) -> Value {
    match kind {
        Value::String(name) => match name.as_str() {
            "string" => Value::from("sample"),
            "number" | "integer" | "uint" => Value::from(1),
            "boolean" => Value::from(true),
            "null" | "json" => Value::Null,
            named => sample(&description()["types"][&named[1..]]),
        },
        Value::Object(form) => {
            if let Some(values) = form.get("enum").and_then(Value::as_array) {
                values[0].clone()
            } else if let Some(item) = form.get("array") {
                Value::Array(vec![sample(item)])
            } else if form.contains_key("map") {
                Value::Object(serde_json::Map::new())
            } else if let Some(options) = form.get("anyOf").and_then(Value::as_array) {
                sample(&options[0])
            } else {
                let fields = form["object"].as_object().expect("object fields");
                Value::Object(fields.iter().map(|(name, field)| (name.clone(), sample(&field["type"]))).collect())
            }
        }
        _ => unreachable!("a type is a name or a form"),
    }
}

/// A value of the shape the method answers with, for a test that stands in for the application.
#[must_use]
pub fn sample_result(name: &str) -> Option<Value> {
    method(name).map(|method| sample(&method["result"]))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_parameter_the_method_does_not_declare_is_refused() {
        assert_eq!(
            check_params("click", Some(&json!({"selector": "#a", "colour": "red"}))).expect_err("unknown"),
            "click does not take 'colour'"
        );
        assert_eq!(
            check_params("url", Some(&json!({"frame": ["#pane"]}))).expect_err("frame"),
            "url does not take 'frame'"
        );
        check_params("click", Some(&json!({"selector": "#a", "window": "second"}))).expect("window is always taken");
        check_params("record.add", Some(&json!({"action": "click", "timestamp": 3, "selector": "#a"})))
            .expect("an open method keeps other fields");
    }

    #[test]
    fn a_required_parameter_must_be_there_and_an_optional_one_may_be_null() {
        assert_eq!(check_params("eval", Some(&json!({}))).expect_err("missing"), "eval requires 'script'");
        assert_eq!(check_params("eval", None).expect_err("no params"), "eval requires 'script'");
        assert_eq!(check_params("eval", Some(&json!({"script": null}))).expect_err("null"), "eval requires 'script'");
        check_params("snapshot", Some(&json!({"selector": null, "depth": 3}))).expect("null is absent");
        check_params("ping", None).expect("no params");
    }

    #[test]
    fn each_parameter_has_its_type() {
        for (method, params, reason) in [
            ("fill", json!({"selector": "#a", "value": 5}), "fill: 'value' must be a string"),
            ("wait", json!({"timeout": -1}), "wait: 'timeout' must be a non-negative integer"),
            ("wait", json!({"timeout": 1.5}), "wait: 'timeout' must be a non-negative integer"),
            (
                "click",
                json!({"selector": "#a", "button": "back"}),
                "click: 'button' must be one of \"left\", \"middle\", \"right\"",
            ),
            (
                "click",
                json!({"selector": "#a", "modifiers": ["Shift", "Hyper"]}),
                "click: 'modifiers[1]' must be one of \"Alt\", \"Control\", \"Meta\", \"Shift\"",
            ),
            ("click", json!({"selector": "#a", "position": {"x": 1}}), "click: 'position.y' is required"),
            ("snapshot", json!({"frame": 5}), "snapshot: 'frame' must be a string or a list"),
            ("snapshot", json!({"frame": ["#a", 5]}), "snapshot: 'frame' must be a string or a list"),
            ("wait", json!({"url": {"source": "a"}}), "wait: 'url' must be a string or an object"),
            ("drop", json!({"selector": "#a", "files": [{"name": "a.txt"}]}), "drop: 'files[0]' must be an object"),
        ] {
            assert_eq!(check_params(method, Some(&params)).expect_err(reason), reason);
        }
        check_params("snapshot", Some(&json!({"frame": "#pane"}))).expect("one selector");
        check_params("snapshot", Some(&json!({"frame": ["#outer", "#inner"]}))).expect("a chain");
        check_params("wait", Some(&json!({"url": {"source": "a", "flags": "i"}}))).expect("a pattern");
        check_params("click", Some(&json!({"x": 100.5, "y": 200}))).expect("a fractional point");
        check_params("select", Some(&json!({"selector": "#a", "values": []}))).expect("an empty list");
    }

    #[test]
    fn a_result_may_carry_more_than_it_declares_but_not_less() {
        check_result("ping", &json!({"status": "ok", "plugin_version": "1.0.0", "extra": true})).expect("more");
        assert_eq!(
            check_result("ping", &json!({"status": "ok"})).expect_err("less"),
            "ping: 'result.plugin_version' is required"
        );
        assert_eq!(check_result("url", &json!(5)).expect_err("type"), "url: 'result' must be a string");
        check_result("cookies.get", &json!([])).expect("an empty list");
    }

    #[test]
    fn a_sample_result_has_the_shape_its_method_declares() {
        for method in names() {
            check_result(method, &sample_result(method).expect("described")).expect(method);
        }
        assert_eq!(sample_result("nope"), None);
    }

    #[test]
    fn the_description_says_which_methods_need_no_window() {
        for method in ["ping", "windows.list", "event.emit", "downloads.wait", "clipboard.read", "record.start"] {
            assert!(is_application_wide(method), "{method}");
        }
        for method in ["click", "eval", "snapshot", "cookies.get", "window.state", "nativeDialog.handle"] {
            assert!(!is_application_wide(method), "{method}");
        }
        assert!(takes("snapshot", "frame") && !takes("url", "frame") && !takes("nope", "frame"));
        assert!(params("click").expect("click").contains(&("selector", true)));
        assert!(params("eval").expect("eval").contains(&("script", false)));
        assert!(names().count() > 80);
    }
}
