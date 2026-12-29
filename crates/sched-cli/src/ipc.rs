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
            "validate" | "rule_next" | "between" | "prev" | "count" | "analyze" => {
                respond_compute(id, &request)
            }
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

/// Вычислительные операции обрабатывает `sched_core::compute` (тот же код,
/// что и в WASM-сборке); здесь только добавляем `id` к ответу.
fn respond_compute(id: Value, request: &Value) {
    let mut response = sched_core::compute::handle(request, Some(now()));
    if let Some(object) = response.as_object_mut() {
        object.insert("id".to_owned(), id);
    }
    write_line(&response);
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
            // Если контрольной точки ещё нет — догоняем с начала правила
            // (если оно задано через from), иначе — с текущего момента.
            let after = checkpoint.unwrap_or_else(|| {
                rule.lower_bound()
                    .map(|from| from - Duration::seconds(1))
                    .unwrap_or_else(|| now - Duration::seconds(1))
            });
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
