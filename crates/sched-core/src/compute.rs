//! Вычислительные операции по правилу — общие для `schedd ipc` и WASM-сборки.
//!
//! Запрос: `{"op": "...", ...}`; ответ: `{"ok": true, "result": {...}}`
//! либо `{"ok": false, "error": {"code": "...", "message": "..."}}`.
//!
//! Операции: `validate`, `rule_next`, `between`, `prev`, `count`, `analyze`.
//!
//! Время («сейчас») передаётся снаружи: в ядре нет часов, поэтому одна и та же
//! логика работает и на сервере, и в браузере (wasm), где время даёт хост.

use crate::protocol::Rule;
use chrono::{Duration, NaiveDateTime};
use serde_json::{Value, json};

fn ok(result: Value) -> Value {
    json!({ "ok": true, "result": result })
}

fn err(code: &str, message: impl Into<String>) -> Value {
    json!({ "ok": false, "error": { "code": code, "message": message.into() } })
}

/// Разбирает `YYYY-MM-DD`, `YYYY-MM-DDTHH:MM:SS` или с пробелом вместо `T`.
pub fn parse_naive(text: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|date| date.and_hms_opt(0, 0, 0))
        })
}

/// Обрабатывает вычислительный запрос.
///
/// `now` — «сейчас» в серверном локальном времени; нужен для операций,
/// у которых граница не задана явно (`rule_next` без `after`, `prev` без
/// `before`, `analyze` без `from`/`to`).
pub fn handle(request: &Value, now: Option<NaiveDateTime>) -> Value {
    let now = request
        .get("now")
        .and_then(Value::as_str)
        .and_then(parse_naive)
        .or(now);
    let op = request.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "validate" => validate(request),
        "rule_next" => rule_next(request, now),
        "between" => between(request),
        "prev" => prev(request, now),
        "count" => count(request),
        "analyze" => analyze(request, now),
        other => err("unsupported_op", format!("unknown op `{other}`")),
    }
}

fn iso(value: NaiveDateTime) -> String {
    value.format("%Y-%m-%dT%H:%M:%S").to_string()
}

fn parse_time_arg(request: &Value, name: &str) -> Result<NaiveDateTime, (&'static str, String)> {
    let value = request
        .get(name)
        .and_then(Value::as_str)
        .ok_or(("invalid_syntax", format!("`{name}` must be a string")))?;
    parse_naive(value).ok_or((
        "invalid_syntax",
        format!("bad `{name}`: `{value}` (waiting for YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS)"),
    ))
}

fn rule_from_request(request: &Value) -> Result<Rule, (&'static str, String)> {
    let value = request
        .get("rule")
        .cloned()
        .ok_or(("invalid_syntax", "missing `rule`".to_owned()))?;
    let rule: Rule = serde_json::from_value(value).map_err(|err| {
        let message = err.to_string();
        let code = if message.contains("unknown variant") {
            "unsupported_kind"
        } else {
            "invalid_syntax"
        };
        (code, message)
    })?;
    rule.validate()
        .map_err(|err| (err.code(), err.to_string()))?;
    Ok(rule)
}

fn require_now(now: Option<NaiveDateTime>) -> Result<NaiveDateTime, Value> {
    now.ok_or_else(|| err("invalid_syntax", "`now` is required for this operation"))
}

fn validate(request: &Value) -> Value {
    let Some(value) = request.get("rule").cloned() else {
        return ok(
            json!({ "errors": [{ "code": "invalid_syntax", "path": "", "message": "missing `rule`" }] }),
        );
    };
    match serde_json::from_value::<Rule>(value) {
        Err(error) => {
            let message = error.to_string();
            let code = if message.contains("unknown variant") {
                "unsupported_kind"
            } else {
                "invalid_syntax"
            };
            ok(json!({ "errors": [{ "code": code, "path": "", "message": message }] }))
        }
        Ok(rule) => match rule.validate() {
            Ok(()) => ok(json!({ "errors": [] })),
            Err(error) => ok(json!({
                "errors": [{ "code": error.code(), "path": "", "message": error.to_string() }]
            })),
        },
    }
}

fn rule_next(request: &Value, now: Option<NaiveDateTime>) -> Value {
    let rule = match rule_from_request(request) {
        Ok(rule) => rule,
        Err((code, message)) => return err(code, message),
    };
    let after = match request.get("after") {
        None | Some(Value::Null) => match require_now(now) {
            Ok(value) => value,
            Err(response) => return response,
        },
        Some(_) => match parse_time_arg(request, "after") {
            Ok(value) => value,
            Err((code, message)) => return err(code, message),
        },
    };
    ok(json!({ "occurrence": rule.next_after(after).map(iso) }))
}

fn prev(request: &Value, now: Option<NaiveDateTime>) -> Value {
    let rule = match rule_from_request(request) {
        Ok(rule) => rule,
        Err((code, message)) => return err(code, message),
    };
    let before = match request.get("before") {
        None | Some(Value::Null) => match require_now(now) {
            Ok(value) => value,
            Err(response) => return response,
        },
        Some(_) => match parse_time_arg(request, "before") {
            Ok(value) => value,
            Err((code, message)) => return err(code, message),
        },
    };
    ok(json!({ "occurrence": rule.prev_before(before).map(iso) }))
}

fn between(request: &Value) -> Value {
    let rule = match rule_from_request(request) {
        Ok(rule) => rule,
        Err((code, message)) => return err(code, message),
    };
    let from = match parse_time_arg(request, "from") {
        Ok(value) => value,
        Err((code, message)) => return err(code, message),
    };
    let to = match parse_time_arg(request, "to") {
        Ok(value) => value,
        Err((code, message)) => return err(code, message),
    };
    if from >= to {
        return err("invalid_range", "`from` must be earlier than `to`");
    }
    let limit = request
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(100)
        .min(100_000) as usize;
    let (items, truncated) = rule.occurrences_between(from, to, limit);
    let occurrences: Vec<String> = items.into_iter().map(iso).collect();
    ok(json!({ "occurrences": occurrences, "truncated": truncated }))
}

fn count(request: &Value) -> Value {
    let rule = match rule_from_request(request) {
        Ok(rule) => rule,
        Err((code, message)) => return err(code, message),
    };
    let from = match parse_time_arg(request, "from") {
        Ok(value) => value,
        Err((code, message)) => return err(code, message),
    };
    let to = match parse_time_arg(request, "to") {
        Ok(value) => value,
        Err((code, message)) => return err(code, message),
    };
    if from >= to {
        return err("invalid_range", "`from` must be earlier than `to`");
    }
    let cap = request
        .get("cap")
        .and_then(Value::as_u64)
        .unwrap_or(1_000_000)
        .min(1_000_000) as usize;
    let count = rule.count_between(from, to, cap);
    ok(json!({ "count": count, "cap": cap }))
}

fn analyze(request: &Value, now: Option<NaiveDateTime>) -> Value {
    let rule = match rule_from_request(request) {
        Ok(rule) => rule,
        Err((code, message)) => return err(code, message),
    };
    let from = match request.get("from") {
        None | Some(Value::Null) => match require_now(now) {
            Ok(value) => value,
            Err(response) => return response,
        },
        Some(_) => match parse_time_arg(request, "from") {
            Ok(value) => value,
            Err((code, message)) => return err(code, message),
        },
    };
    let to = match request.get("to") {
        None | Some(Value::Null) => from + Duration::days(366),
        Some(_) => match parse_time_arg(request, "to") {
            Ok(value) => value,
            Err((code, message)) => return err(code, message),
        },
    };
    if from >= to {
        return err("invalid_range", "`from` must be earlier than `to`");
    }
    let limit = request
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(1000)
        .min(100_000) as usize;

    let (items, truncated) = rule.occurrences_between(from, to, limit);
    let analysis = match &rule {
        Rule::Interval(interval) => crate::declared_interval(interval),
        _ => crate::analyze_occurrences(&items),
    };
    let mut result = serde_json::to_value(&analysis).unwrap_or(Value::Null);
    if let Some(object) = result.as_object_mut() {
        object.insert("truncated".to_owned(), Value::Bool(truncated));
    }
    ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2027, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
    }

    fn call(request: Value) -> Value {
        handle(&request, Some(now()))
    }

    #[test]
    fn validate_ok_and_error() {
        let response =
            call(json!({"op": "validate", "rule": {"kind": "cron", "expr": "0 7 * * *"}}));
        assert_eq!(response["result"]["errors"], json!([]));

        let response = call(json!({"op": "validate", "rule": {"kind": "nope"}}));
        assert_eq!(response["result"]["errors"][0]["code"], "unsupported_kind");
    }

    #[test]
    fn next_uses_now_when_missing() {
        let response =
            call(json!({"op": "rule_next", "rule": {"kind": "cron", "expr": "0 7 * * *"}}));
        assert_eq!(response["result"]["occurrence"], "2027-01-01T07:00:00");
    }

    #[test]
    fn next_without_now_is_an_error() {
        let response = handle(
            &json!({"op": "rule_next", "rule": {"kind": "cron", "expr": "0 7 * * *"}}),
            None,
        );
        assert_eq!(response["ok"], false);
        assert_eq!(response["error"]["code"], "invalid_syntax");
    }

    #[test]
    fn days_between_prev_count_analyze() {
        let rule = json!({
            "kind": "days",
            "days": ["2027-01-10..2027-01-12"],
            "times": ["09:00", "18:00"]
        });

        let between =
            call(json!({"op": "between", "rule": rule, "from": "2027-01-10", "to": "2027-01-11"}));
        assert_eq!(
            between["result"]["occurrences"].as_array().unwrap().len(),
            2
        );
        assert_eq!(between["result"]["truncated"], false);

        let prev = call(json!({"op": "prev", "rule": rule, "before": "2027-01-13"}));
        assert_eq!(prev["result"]["occurrence"], "2027-01-12T18:00:00");

        let count =
            call(json!({"op": "count", "rule": rule, "from": "2027-01-10", "to": "2027-01-13"}));
        assert_eq!(count["result"]["count"], 6);

        let analysis =
            call(json!({"op": "analyze", "rule": rule, "from": "2027-01-10", "to": "2027-01-13"}));
        assert_eq!(analysis["result"]["cadence"]["kind"], "variable");
        assert_eq!(
            analysis["result"]["deltas_seconds"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
    }
}
