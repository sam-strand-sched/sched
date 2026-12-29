//! Прогон conformance-векторов (`protocol/conformance/*.json`) через ядро.
//!
//! Формат вектора:
//!
//! ```json
//! {
//!   "name": "человеческое описание",
//!   "now": "2027-01-01T00:00:00",            // необязательно
//!   "request": { "op": "between", "rule": { ... }, "from": "...", "to": "..." },
//!   "expect": {
//!     "ok": true,
//!     "result": { ... }                       // частичное совпадение (подмножество)
//!     // или "error_codes": ["invalid_syntax"]  — только коды ошибок validate
//!     // или "ok": false, "error": { "code": "invalid_range" }
//!   },
//!   "core_only": true                         // необязательно
//! }
//! ```
//!
//! `core_only` помечает векторы про ядро без часов (запрос без `now` и без
//! явной границы): их прогоняют Rust и WASM, а IPC-клиент с часами сервера
//! такой запрос выполнить не может и пропускает вектор.
//!
//! Тот же набор читают раннеры WASM (`crates/sched-wasm/tests/conformance.mjs`)
//! и Python (`sched-python/tests/test_conformance.py`), поэтому новый сценарий
//! достаточно дописать в JSON — его проверят все реализации.

use sched_core::compute::{handle, parse_naive};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

fn conformance_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../protocol/conformance")
}

fn vector_files() -> Vec<PathBuf> {
    let dir = conformance_dir();
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("нет каталога {}: {err}", dir.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
}

#[test]
fn conformance_vectors() {
    let files = vector_files();
    assert!(!files.is_empty(), "в protocol/conformance нет файлов");

    let mut total = 0usize;
    let mut failures = Vec::new();

    for file in &files {
        let file_name = file.file_name().unwrap_or_default().to_string_lossy();
        let text = fs::read_to_string(file).unwrap();
        let vectors: Vec<Value> =
            serde_json::from_str(&text).unwrap_or_else(|err| panic!("{file_name}: {err}"));
        for vector in &vectors {
            total += 1;
            if let Err(message) = run_vector(vector) {
                let name = vector["name"].as_str().unwrap_or("без имени");
                failures.push(format!("{file_name} / {name}: {message}"));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "провалено {} из {total} векторов:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // Защита от вырождения набора: сценариев должно быть много
    assert!(total >= 80, "ожидалось ≥ 80 векторов, а их {total}");
}

fn run_vector(vector: &Value) -> Result<(), String> {
    let mut request = vector["request"].clone();
    if let Some(now) = vector.get("now").and_then(Value::as_str)
        && request.get("now").is_none()
    {
        request["now"] = Value::String(now.to_owned());
    }
    let now = vector
        .get("now")
        .and_then(Value::as_str)
        .and_then(parse_naive);

    let response = handle(&request, now);
    let expect = &vector["expect"];
    let expect_ok = expect.get("ok").and_then(Value::as_bool).unwrap_or(true);
    let actual_ok = response["ok"].as_bool().unwrap_or(false);

    if actual_ok != expect_ok {
        return Err(format!(
            "ok: ожидалось {expect_ok}, получено {}",
            compact(&response)
        ));
    }

    if !expect_ok {
        let expected_code = expect["error"]["code"].as_str().unwrap_or("");
        let actual_code = response["error"]["code"].as_str().unwrap_or("");
        if expected_code != actual_code {
            return Err(format!(
                "error.code: ожидалось `{expected_code}`, получено `{actual_code}` ({})",
                compact(&response)
            ));
        }
        return Ok(());
    }

    if let Some(codes) = expect.get("error_codes") {
        let expected: Vec<&str> = codes
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let actual: Vec<&str> = response["result"]["errors"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item["code"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        if expected != actual {
            return Err(format!(
                "error_codes: ожидалось {expected:?}, получено {actual:?}"
            ));
        }
        return Ok(());
    }

    if let Some(expected) = expect.get("result") {
        assert_subset(&response["result"], expected, "result")?;
    }
    Ok(())
}

/// Частичное сравнение: объекты — по присутствующим ключам, остальное — навылет.
fn assert_subset(actual: &Value, expected: &Value, path: &str) -> Result<(), String> {
    match (actual, expected) {
        (Value::Object(actual_map), Value::Object(expected_map)) => {
            for (key, expected_value) in expected_map {
                let Some(actual_value) = actual_map.get(key) else {
                    return Err(format!("{path}.{key}: ключа нет в ответе"));
                };
                assert_subset(actual_value, expected_value, &format!("{path}.{key}"))?;
            }
            Ok(())
        }
        _ => {
            if actual == expected {
                Ok(())
            } else {
                Err(format!("{path}: ожидалось {expected}, получено {actual}"))
            }
        }
    }
}

fn compact(value: &Value) -> String {
    value.to_string()
}
