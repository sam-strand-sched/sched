//! Интеграционные сценарии `schedd ipc`: состояние, перезапуск, политики
//! misfire, одновременные ожидания и отмена.

use chrono::{Duration, Local, NaiveDateTime, Timelike};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Ipc {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Ipc {
    fn spawn(state: &PathBuf) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_schedd"))
            .arg("ipc")
            .arg("--state")
            .arg(state)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("не удалось запустить schedd ipc");
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().expect("stdout должен быть открыт"));
        Self {
            child,
            stdin,
            stdout,
            next_id: 0,
        }
    }

    fn send(&mut self, mut request: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        request["id"] = json!(id);
        let line = request.to_string();
        let stdin = self.stdin.as_mut().expect("stdin");
        writeln!(stdin, "{line}").expect("запись запроса");
        stdin.flush().expect("flush");
        id
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("чтение ответа");
        serde_json::from_str(&line).unwrap_or_else(|err| panic!("плохой ответ `{line}`: {err}"))
    }

    fn call(&mut self, request: Value) -> Value {
        let id = self.send(request);
        let response = self.recv();
        assert_eq!(
            response["id"],
            json!(id),
            "ответ не на тот запрос: {response}"
        );
        response
    }

    fn ok(&mut self, request: Value) -> Value {
        let response = self.call(request);
        assert_eq!(response["ok"], json!(true), "ожидался успех: {response}");
        response["result"].clone()
    }

    fn error_code(&mut self, request: Value) -> String {
        let response = self.call(request);
        assert_eq!(response["ok"], json!(false), "ожидалась ошибка: {response}");
        response["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    fn shutdown(mut self) {
        let _ = self.ok(json!({"op": "shutdown"}));
        drop(self.stdin.take());
        let status = self.child.wait().expect("ожидание schedd");
        assert!(status.success(), "schedd завершился неуспешно: {status}");
    }
}

fn state_file(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("schedd-ipc-{}-{name}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}

fn iso(value: NaiveDateTime) -> String {
    value.format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// Правило с двумя датами в прошлом и `from` в начале: удобно для misfire.
fn past_dates(now: NaiveDateTime) -> (String, String, Value) {
    let first = now - Duration::seconds(5);
    let second = now - Duration::seconds(3);
    let rule = json!({
        "kind": "dates",
        "at": [iso(first), iso(second)],
        "from": iso(first)
    });
    (iso(first), iso(second), rule)
}

#[test]
fn plan_list_cancel_and_state_survives_restart() {
    let state = state_file("state");
    let mut ipc = Ipc::spawn(&state);

    assert_eq!(ipc.ok(json!({"op": "len"}))["len"], 0);

    let planned = ipc.ok(json!({
        "op": "plan",
        "rule": {"kind": "cron", "expr": "0 7 * * *", "from": "2027-01-05T00:00:00"},
        "name": "утренний"
    }));
    assert_eq!(planned["id"], "sched_0001");
    assert_eq!(planned["next_at"], "2027-01-05T07:00:00");

    let items = ipc.ok(json!({"op": "list"}))["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["name"], "утренний");
    assert_eq!(items[0]["misfire"], "skip");
    assert_eq!(items[0]["checkpoint"], Value::Null);

    let second = ipc.ok(json!({
        "op": "plan",
        "rule": {"kind": "interval", "every_seconds": 3600, "anchor": "2027-01-01T00:00:00"}
    }));
    assert_eq!(second["id"], "sched_0002");
    assert_eq!(ipc.ok(json!({"op": "len"}))["len"], 2);

    assert_eq!(
        ipc.ok(json!({"op": "cancel", "schedule_id": "sched_0001"}))["removed"],
        true
    );
    assert_eq!(
        ipc.ok(json!({"op": "cancel", "schedule_id": "sched_0001"}))["removed"],
        false
    );
    assert_eq!(
        ipc.error_code(json!({"op": "get", "schedule_id": "sched_0001"})),
        "not_found"
    );

    ipc.shutdown();

    // Перезапуск: состояние читается с диска, id не переиспользуются
    let mut ipc = Ipc::spawn(&state);
    assert_eq!(ipc.ok(json!({"op": "len"}))["len"], 1);
    let items = ipc.ok(json!({"op": "list"}))["items"].clone();
    assert_eq!(items[0]["id"], "sched_0002");

    let third = ipc.ok(json!({
        "op": "plan",
        "rule": {"kind": "interval", "every_seconds": 60, "anchor": "2027-01-01T00:00:00"}
    }));
    assert_eq!(third["id"], "sched_0003");

    ipc.shutdown();
    let _ = std::fs::remove_file(&state);
}

#[test]
fn next_advances_checkpoint_and_continues_after_restart() {
    let state = state_file("next");
    let mut ipc = Ipc::spawn(&state);

    let planned = ipc.ok(json!({
        "op": "plan",
        "rule": {"kind": "interval", "every_seconds": 1, "anchor": "2020-01-01T00:00:00"}
    }));
    let schedule_id = planned["id"].as_str().unwrap().to_owned();

    let first = ipc.ok(json!({"op": "next", "schedule_id": schedule_id}));
    assert_eq!(first["missed"], false);
    let first_at = first["planned_at"].as_str().unwrap().to_owned();
    assert_eq!(
        ipc.ok(json!({"op": "get", "schedule_id": schedule_id}))["checkpoint"],
        json!(first_at)
    );

    let second = ipc.ok(json!({"op": "next", "schedule_id": schedule_id}));
    let second_at = second["planned_at"].as_str().unwrap().to_owned();
    assert!(
        second_at > first_at,
        "второе срабатывание должно быть позже: {first_at} -> {second_at}"
    );

    ipc.shutdown();

    // После перезапуска отсчёт продолжается с сохранённой точки
    let mut ipc = Ipc::spawn(&state);
    let third = ipc.ok(json!({"op": "next", "schedule_id": schedule_id}));
    let third_at = third["planned_at"].as_str().unwrap().to_owned();
    assert!(
        third_at > second_at,
        "после перезапуска срабатывание должно быть позже: {second_at} -> {third_at}"
    );

    ipc.shutdown();
    let _ = std::fs::remove_file(&state);
}

#[test]
fn second_next_is_rejected_and_cancel_wakes_the_waiter() {
    let state = state_file("waiting");
    let mut ipc = Ipc::spawn(&state);

    let schedule_id = ipc.ok(json!({
        "op": "plan",
        "rule": {"kind": "cron", "expr": "0 0 1 1 *", "from": "2030-01-01T00:00:00"}
    }))["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let first_id = ipc.send(json!({"op": "next", "schedule_id": schedule_id}));
    let second_id = ipc.send(json!({"op": "next", "schedule_id": schedule_id}));

    // Кто именно из двух запросов занял ожидание — гонка потоков, поэтому
    // ждём ровно один ответ-отказ и запоминаем, кто остался ждать.
    let rejected = ipc.recv();
    let rejected_id = rejected["id"].as_u64().unwrap();
    assert!(
        rejected_id == first_id || rejected_id == second_id,
        "ответ не на наш запрос: {rejected}"
    );
    assert_eq!(rejected["ok"], json!(false));
    assert_eq!(rejected["error"]["code"], "already_waiting");
    let waiter_id = if rejected_id == first_id {
        second_id
    } else {
        first_id
    };

    let mut responses: HashMap<u64, Value> = HashMap::new();
    responses.insert(rejected_id, rejected);

    // Отмена должна разбудить повисшее ожидание
    let cancel_id = ipc.send(json!({"op": "cancel", "schedule_id": schedule_id}));
    while responses.len() < 3 {
        let response = ipc.recv();
        responses.insert(response["id"].as_u64().unwrap(), response);
    }
    assert_eq!(responses[&cancel_id]["result"]["removed"], true);
    assert_eq!(responses[&waiter_id]["ok"], json!(false));
    assert_eq!(responses[&waiter_id]["error"]["code"], "not_found");

    ipc.shutdown();
    let _ = std::fs::remove_file(&state);
}

#[test]
fn misfire_skip_ignores_missed_occurrences() {
    let state = state_file("misfire-skip");
    let mut ipc = Ipc::spawn(&state);
    let now = Local::now().naive_local().with_nanosecond(0).unwrap();
    let (_, _, rule) = past_dates(now);

    let schedule_id = ipc.ok(json!({"op": "plan", "misfire": "skip", "rule": rule}))["id"]
        .as_str()
        .unwrap()
        .to_owned();

    assert_eq!(
        ipc.error_code(json!({"op": "next", "schedule_id": schedule_id})),
        "exhausted"
    );

    ipc.shutdown();
    let _ = std::fs::remove_file(&state);
}

#[test]
fn misfire_run_all_delivers_every_missed_occurrence() {
    let state = state_file("misfire-all");
    let mut ipc = Ipc::spawn(&state);
    let now = Local::now().naive_local().with_nanosecond(0).unwrap();
    let (first_at, second_at, rule) = past_dates(now);

    let schedule_id = ipc.ok(json!({"op": "plan", "misfire": "run_all", "rule": rule}))["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let first = ipc.ok(json!({"op": "next", "schedule_id": schedule_id}));
    assert_eq!(first["planned_at"], json!(first_at));
    assert_eq!(first["missed"], true);

    let second = ipc.ok(json!({"op": "next", "schedule_id": schedule_id}));
    assert_eq!(second["planned_at"], json!(second_at));
    assert_eq!(second["missed"], true);

    assert_eq!(
        ipc.error_code(json!({"op": "next", "schedule_id": schedule_id})),
        "exhausted"
    );

    ipc.shutdown();
    let _ = std::fs::remove_file(&state);
}

#[test]
fn misfire_run_once_delivers_one_then_skips_to_now() {
    let state = state_file("misfire-once");
    let mut ipc = Ipc::spawn(&state);
    let now = Local::now().naive_local().with_nanosecond(0).unwrap();
    let (first_at, _, rule) = past_dates(now);

    let schedule_id = ipc.ok(json!({"op": "plan", "misfire": "run_once", "rule": rule}))["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let first = ipc.ok(json!({"op": "next", "schedule_id": schedule_id}));
    assert_eq!(first["planned_at"], json!(first_at));
    assert_eq!(first["missed"], true);

    // второе пропущенное не выдаётся — перескочили на «сейчас»
    assert_eq!(
        ipc.error_code(json!({"op": "next", "schedule_id": schedule_id})),
        "exhausted"
    );

    ipc.shutdown();
    let _ = std::fs::remove_file(&state);
}

#[test]
fn compute_ops_work_over_ipc() {
    let state = state_file("compute");
    let mut ipc = Ipc::spawn(&state);

    assert_eq!(
        ipc.ok(json!({"op": "validate", "rule": {"kind": "cron", "expr": "0 7 * * *"}}))["errors"],
        json!([])
    );

    let next = ipc.ok(json!({
        "op": "rule_next",
        "rule": {"kind": "cron", "expr": "0 7 * * *"},
        "after": "2027-01-05T07:00:00"
    }));
    assert_eq!(next["occurrence"], "2027-01-06T07:00:00");

    let between = ipc.ok(json!({
        "op": "between",
        "rule": {"kind": "days", "days": ["2027-01-10"], "times": ["09:00", "18:00"]},
        "from": "2027-01-10T00:00:00",
        "to": "2027-01-11T00:00:00"
    }));
    assert_eq!(between["occurrences"].as_array().unwrap().len(), 2);

    let analysis = ipc.ok(json!({
        "op": "analyze",
        "rule": {"kind": "cron", "expr": "0 7 * * *"},
        "from": "2027-01-01T00:00:00",
        "to": "2027-01-05T00:00:00"
    }));
    assert_eq!(analysis["cadence"]["kind"], "fixed");
    assert_eq!(analysis["cadence"]["seconds"], 86400);

    ipc.shutdown();
    let _ = std::fs::remove_file(&state);
}
