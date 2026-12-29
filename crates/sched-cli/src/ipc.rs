//! `schedd ipc` — построчный JSON-протокол поверх stdin/stdout.
//!
//! Запрос — одна строка JSON:  `{"id":1,"op":"plan","rule":{...}}`
//! Ответ  — одна строка JSON:  `{"id":1,"ok":true,"result":{...}}`
//!                              `{"id":1,"ok":false,"error":{"code":"...","message":"..."}}`
//!
//! Состояние (расписания + контрольные точки) лежит в файле и переживает
//! перезапуск: новый процесс читает файл и продолжает отсчёт.
//!
//! Операции: `ping`, `len`, `list`, `get`, `plan`, `cancel`, `next_at`, `next`, `shutdown`.
//! `next` блокируется до ближайшего срабатывания и выполняется в отдельном
//! потоке, поэтому остальные запросы не ждут.

use chrono::{Duration, Local, NaiveDateTime};
use sched_core::{Rule, RuleError};
use sched_store::{MisfirePolicy, Schedule, Store};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration as StdDuration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Shared {
    store: Mutex<Store>,
    /// id расписаний, для которых уже кто-то ждёт `next`
    waiting: Mutex<HashSet<String>>,
    shutdown: AtomicBool,
}

/// Точка входа подкоманды `schedd ipc [--state <файл>]`.
pub fn run(state_path: PathBuf) -> ExitCode {
    let store = match Store::open(&state_path) {
        Ok(store) => store,
        Err(err) => {
            eprintln!(
                "schedd ipc: не удалось открыть {}: {err}",
                state_path.display()
            );
            return ExitCode::from(1);
        }
    };

    let shared = Arc::new(Shared {
        store: Mutex::new(store),
        waiting: Mutex::new(HashSet::new()),
        shutdown: AtomicBool::new(false),
    });

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => break,
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let request: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(err) => {
                fail(&Value::Null, "invalid_syntax", format!("bad json: {err}"));
                continue;
            }
        };

        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let op = request.get("op").and_then(Value::as_str).unwrap_or("");
        match op {
            "ping" => respond(&id, json!({ "pong": true, "version": VERSION })),
            "len" => {
                let store = shared.store.lock().unwrap();
                respond(&id, json!({ "len": store.len() }));
            }
            "list" => {
                let store = shared.store.lock().unwrap();
                let now = now();
                let items: Vec<Value> = store
                    .list()
                    .iter()
                    .map(|schedule| schedule_json(schedule, now))
                    .collect();
                respond(&id, json!({ "items": items }));
            }
            "get" => handle_get(&shared, id, &request),
            "plan" => handle_plan(&shared, id, &request),
            "cancel" => handle_cancel(&shared, id, &request),
            "next_at" => handle_next_at(&shared, id, &request),
            "validate" => handle_validate(id, &request),
            "rule_next" => handle_rule_next(id, &request),
            "between" => handle_between(id, &request),
            "prev" => handle_prev(id, &request),
            "count" => handle_count(id, &request),
            "analyze" => handle_analyze(id, &request),
            "next" => {
                let shared = Arc::clone(&shared);
                let id = id.clone();
                thread::spawn(move || handle_next(&shared, id, &request));
            }
            "shutdown" => {
                respond(&id, json!({ "bye": true }));
                shared.shutdown.store(true, Ordering::SeqCst);
                break;
            }
            other => fail(&id, "unsupported_op", format!("unknown op `{other}`")),
        }
    }

    shared.shutdown.store(true, Ordering::SeqCst);
    ExitCode::SUCCESS
}

fn now() -> NaiveDateTime {
    Local::now().naive_local()
}

fn parse_naive(text: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|date| date.and_hms_opt(0, 0, 0))
        })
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
        .map_err(|err| (rule_error_code(&err), err.to_string()))?;
    Ok(rule)
}

fn handle_validate(id: Value, request: &Value) {
    let Some(value) = request.get("rule").cloned() else {
        return respond(
            &id,
            json!({ "errors": [{ "code": "invalid_syntax", "path": "", "message": "missing `rule`" }] }),
        );
    };
    match serde_json::from_value::<Rule>(value) {
        Err(err) => {
            let message = err.to_string();
            let code = if message.contains("unknown variant") {
                "unsupported_kind"
            } else {
                "invalid_syntax"
            };
            respond(
                &id,
                json!({ "errors": [{ "code": code, "path": "", "message": message }] }),
            );
        }
        Ok(rule) => match rule.validate() {
            Ok(()) => respond(&id, json!({ "errors": [] })),
            Err(err) => respond(
                &id,
                json!({
                    "errors": [{ "code": err.code(), "path": "", "message": err.to_string() }]
                }),
            ),
        },
    }
}

fn handle_rule_next(id: Value, request: &Value) {
    let rule = match rule_from_request(request) {
        Ok(rule) => rule,
        Err((code, message)) => return fail(&id, code, message),
    };
    let after = match request.get("after") {
        None | Some(Value::Null) => now(),
        Some(_) => match parse_time_arg(request, "after") {
            Ok(value) => value,
            Err((code, message)) => return fail(&id, code, message),
        },
    };
    respond(
        &id,
        json!({ "occurrence": rule.next_after(after).map(iso) }),
    );
}

fn handle_prev(id: Value, request: &Value) {
    let rule = match rule_from_request(request) {
        Ok(rule) => rule,
        Err((code, message)) => return fail(&id, code, message),
    };
    let before = match request.get("before") {
        None | Some(Value::Null) => now(),
        Some(_) => match parse_time_arg(request, "before") {
            Ok(value) => value,
            Err((code, message)) => return fail(&id, code, message),
        },
    };
    respond(
        &id,
        json!({ "occurrence": rule.prev_before(before).map(iso) }),
    );
}

fn handle_between(id: Value, request: &Value) {
    let rule = match rule_from_request(request) {
        Ok(rule) => rule,
        Err((code, message)) => return fail(&id, code, message),
    };
    let from = match parse_time_arg(request, "from") {
        Ok(value) => value,
        Err((code, message)) => return fail(&id, code, message),
    };
    let to = match parse_time_arg(request, "to") {
        Ok(value) => value,
        Err((code, message)) => return fail(&id, code, message),
    };
    if from >= to {
        return fail(&id, "invalid_range", "`from` must be earlier than `to`");
    }
    let limit = request
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(100)
        .min(100_000) as usize;
    let (items, truncated) = rule.occurrences_between(from, to, limit);
    let occurrences: Vec<String> = items.into_iter().map(iso).collect();
    respond(
        &id,
        json!({ "occurrences": occurrences, "truncated": truncated }),
    );
}

fn handle_count(id: Value, request: &Value) {
    let rule = match rule_from_request(request) {
        Ok(rule) => rule,
        Err((code, message)) => return fail(&id, code, message),
    };
    let from = match parse_time_arg(request, "from") {
        Ok(value) => value,
        Err((code, message)) => return fail(&id, code, message),
    };
    let to = match parse_time_arg(request, "to") {
        Ok(value) => value,
        Err((code, message)) => return fail(&id, code, message),
    };
    if from >= to {
        return fail(&id, "invalid_range", "`from` must be earlier than `to`");
    }
    let cap = request
        .get("cap")
        .and_then(Value::as_u64)
        .unwrap_or(1_000_000)
        .min(1_000_000) as usize;
    let count = rule.count_between(from, to, cap);
    respond(&id, json!({ "count": count, "cap": cap }));
}

fn handle_analyze(id: Value, request: &Value) {
    let rule = match rule_from_request(request) {
        Ok(rule) => rule,
        Err((code, message)) => return fail(&id, code, message),
    };
    let from = match request.get("from") {
        None | Some(Value::Null) => now(),
        Some(_) => match parse_time_arg(request, "from") {
            Ok(value) => value,
            Err((code, message)) => return fail(&id, code, message),
        },
    };
    let to = match request.get("to") {
        None | Some(Value::Null) => from + Duration::days(366),
        Some(_) => match parse_time_arg(request, "to") {
            Ok(value) => value,
            Err((code, message)) => return fail(&id, code, message),
        },
    };
    if from >= to {
        return fail(&id, "invalid_range", "`from` must be earlier than `to`");
    }
    let limit = request
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(1000)
        .min(100_000) as usize;

    let (items, truncated) = rule.occurrences_between(from, to, limit);
    let analysis = match &rule {
        Rule::Interval(interval) => sched_core::declared_interval(interval),
        _ => sched_core::analyze_occurrences(&items),
    };
    let mut result = serde_json::to_value(&analysis).unwrap_or(Value::Null);
    if let Some(object) = result.as_object_mut() {
        object.insert("truncated".to_owned(), Value::Bool(truncated));
    }
    respond(&id, result);
}

fn iso(value: NaiveDateTime) -> String {
    value.format("%Y-%m-%dT%H:%M:%S").to_string()
}

fn schedule_json(schedule: &Schedule, now: NaiveDateTime) -> Value {
    json!({
        "id": schedule.id,
        "name": schedule.name,
        "rule": schedule.rule,
        "misfire": schedule.misfire,
        "checkpoint": schedule.checkpoint.map(iso),
        "next_at": schedule.rule.next_after(now).map(iso),
        "created_at": iso(schedule.created_at),
    })
}

fn respond(id: &Value, result: Value) {
    write_line(&json!({ "id": id, "ok": true, "result": result }));
}

fn fail(id: &Value, code: &str, message: impl Into<String>) {
    write_line(&json!({
        "id": id,
        "ok": false,
        "error": { "code": code, "message": message.into() },
    }));
}

fn write_line(value: &Value) {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = writeln!(lock, "{value}");
    let _ = lock.flush();
}

fn schedule_id_of(request: &Value) -> Result<String, String> {
    request
        .get("schedule_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "missing `schedule_id`".to_owned())
}

fn handle_get(shared: &Shared, id: Value, request: &Value) {
    let schedule_id = match schedule_id_of(request) {
        Ok(value) => value,
        Err(message) => return fail(&id, "invalid_syntax", message),
    };
    let store = shared.store.lock().unwrap();
    let now = now();
    match store.get(&schedule_id) {
        Some(schedule) => respond(&id, schedule_json(schedule, now)),
        None => fail(
            &id,
            "not_found",
            format!("schedule `{schedule_id}` not found"),
        ),
    }
}

fn handle_plan(shared: &Shared, id: Value, request: &Value) {
    let rule_value = match request.get("rule") {
        Some(value) => value.clone(),
        None => return fail(&id, "invalid_syntax", "missing `rule`"),
    };

    let rule: Rule = match serde_json::from_value(rule_value) {
        Ok(rule) => rule,
        Err(err) => {
            let message = err.to_string();
            let code = if message.contains("unknown variant") {
                "unsupported_kind"
            } else {
                "invalid_syntax"
            };
            return fail(&id, code, message);
        }
    };

    if let Err(err) = rule.validate() {
        return fail(&id, rule_error_code(&err), err.to_string());
    }

    let misfire = match request.get("misfire") {
        None | Some(Value::Null) => MisfirePolicy::Skip,
        Some(value) => match serde_json::from_value::<MisfirePolicy>(value.clone()) {
            Ok(misfire) => misfire,
            Err(err) => return fail(&id, "invalid_syntax", format!("bad `misfire`: {err}")),
        },
    };

    let name = request
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let now = now();

    let mut store = shared.store.lock().unwrap();
    let schedule = store.plan(rule, name, misfire, now);
    let entry_id = schedule.id.clone();
    let next_at = schedule.rule.next_after(now).map(iso);
    if let Err(err) = store.save() {
        return fail(&id, "io_error", format!("save failed: {err}"));
    }
    drop(store);

    respond(&id, json!({ "id": entry_id, "next_at": next_at }));
}

fn handle_cancel(shared: &Shared, id: Value, request: &Value) {
    let schedule_id = match schedule_id_of(request) {
        Ok(value) => value,
        Err(message) => return fail(&id, "invalid_syntax", message),
    };
    let mut store = shared.store.lock().unwrap();
    let removed = store.cancel(&schedule_id);
    if removed && let Err(err) = store.save() {
        return fail(&id, "io_error", format!("save failed: {err}"));
    }
    drop(store);
    respond(&id, json!({ "removed": removed }));
}

fn handle_next_at(shared: &Shared, id: Value, request: &Value) {
    let schedule_id = match schedule_id_of(request) {
        Ok(value) => value,
        Err(message) => return fail(&id, "invalid_syntax", message),
    };
    let store = shared.store.lock().unwrap();
    let Some(schedule) = store.get(&schedule_id) else {
        return fail(
            &id,
            "not_found",
            format!("schedule `{schedule_id}` not found"),
        );
    };
    let occurrence =
        compute_candidate(&schedule.rule, schedule.checkpoint, schedule.misfire, now())
            .map(|(when, _)| iso(when));
    drop(store);
    respond(&id, json!({ "occurrence": occurrence }));
}

/// Ближайшее срабатывание с учётом контрольной точки и политики пропусков.
/// Возвращает (время, было ли это пропущенное срабатывание).
fn compute_candidate(
    rule: &Rule,
    checkpoint: Option<NaiveDateTime>,
    misfire: MisfirePolicy,
    now: NaiveDateTime,
) -> Option<(NaiveDateTime, bool)> {
    match misfire {
        MisfirePolicy::Skip => {
            let after = match checkpoint {
                Some(checkpoint) if checkpoint > now => checkpoint,
                _ => now,
            };
            rule.next_after(after).map(|when| (when, false))
        }
        MisfirePolicy::RunOnce | MisfirePolicy::RunAll => {
            let after = checkpoint.unwrap_or_else(|| now - Duration::seconds(1));
            rule.next_after(after).map(|when| (when, when < now))
        }
    }
}

fn handle_next(shared: &Shared, id: Value, request: &Value) {
    let schedule_id = match schedule_id_of(request) {
        Ok(value) => value,
        Err(message) => return fail(&id, "invalid_syntax", message),
    };

    // Один ожидающий на расписание
    {
        let mut waiting = shared.waiting.lock().unwrap();
        if !waiting.insert(schedule_id.clone()) {
            return fail(
                &id,
                "already_waiting",
                format!("schedule `{schedule_id}` is already awaited"),
            );
        }
    }

    // Расчёт кандидата
    let candidate = {
        let store = shared.store.lock().unwrap();
        match store.get(&schedule_id) {
            Some(schedule) => {
                let now = now();
                compute_candidate(&schedule.rule, schedule.checkpoint, schedule.misfire, now)
                    .map(|(when, missed)| (when, missed, now))
            }
            None => None,
        }
    };

    let Some((when, missed, now0)) = candidate else {
        let exists = shared.store.lock().unwrap().get(&schedule_id).is_some();
        shared.waiting.lock().unwrap().remove(&schedule_id);
        if exists {
            return fail(&id, "exhausted", "у расписания больше нет срабатываний");
        }
        return fail(
            &id,
            "not_found",
            format!("schedule `{schedule_id}` not found"),
        );
    };

    // Ожидание
    if when > now0 {
        let mut remaining = (when - now0).to_std().unwrap_or_default();
        while !remaining.is_zero() {
            if shared.shutdown.load(Ordering::SeqCst) {
                return;
            }
            let step = remaining.min(StdDuration::from_millis(100));
            thread::sleep(step);
            remaining -= step;
            if shared.store.lock().unwrap().get(&schedule_id).is_none() {
                shared.waiting.lock().unwrap().remove(&schedule_id);
                return fail(
                    &id,
                    "not_found",
                    format!("schedule `{schedule_id}` was cancelled while waiting"),
                );
            }
        }
    }

    // Срабатывание наступило: сдвигаем контрольную точку и сохраняем состояние
    let outcome: Result<(), &'static str> = {
        let mut store = shared.store.lock().unwrap();
        match store.get_mut(&schedule_id) {
            None => Err("cancelled"),
            Some(schedule) => {
                let misfire = schedule.misfire;
                // Для run_once после догоняющего срабатывания перескакиваем
                // на текущий момент, чтобы не выдать остальные пропуски.
                let checkpoint = if missed && misfire == MisfirePolicy::RunOnce {
                    now0.max(when)
                } else {
                    when
                };
                schedule.checkpoint = Some(checkpoint);
                store.save().map_err(|_| "save_failed")
            }
        }
    };
    shared.waiting.lock().unwrap().remove(&schedule_id);

    match outcome {
        Ok(()) => respond(
            &id,
            json!({
                "schedule_id": schedule_id,
                "planned_at": iso(when),
                "missed": missed,
            }),
        ),
        Err(kind) => fail(
            &id,
            if kind == "cancelled" {
                "not_found"
            } else {
                "io_error"
            },
            format!("cannot deliver occurrence for `{schedule_id}`: {kind}"),
        ),
    }
}

fn rule_error_code(err: &RuleError) -> &'static str {
    err.code()
}
