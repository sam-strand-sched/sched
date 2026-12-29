//! `schedd` — консольная утилита и демон планировщика.
//!
//! Сейчас умеет: версия, валидация документа расписания, заглушка цикла
//! рантайма и главное — `ipc`: построчный JSON-протокол через stdin/stdout,
//! который использует питоновский модуль `sched`.

mod ipc;

use sched_core::{Rule, RuleError};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("version") | Some("--version") | Some("-V") => {
            println!("schedd {VERSION}");
            ExitCode::SUCCESS
        }
        Some("validate") => cmd_validate(args.get(1).map(String::as_str)),
        Some("run") => cmd_run(&args[1..]),
        Some("ipc") => cmd_ipc(&args[1..]),
        Some("help") | Some("--help") | Some("-h") | None => {
            print_help();
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("неизвестная команда: {other}");
            print_help();
            ExitCode::from(2)
        }
    }
}

fn print_help() {
    println!(
        "schedd {VERSION}

Использование:
  schedd version                     версия сборки
  schedd validate <файл | ->         проверить документ расписания (JSON, '-' = stdin)
  schedd ipc [--state <файл>]        JSON-строки через stdin/stdout (для питоновского модуля sched)
  schedd run [--tick-seconds N]      заглушка цикла рантайма (демо для docker)
  schedd help                        эта справка"
    );
}

fn cmd_ipc(args: &[String]) -> ExitCode {
    let state = flag_value(args, "--state")
        .map(str::to_owned)
        .or_else(|| std::env::var("SCHED_STATE").ok())
        .unwrap_or_else(default_state_path);
    ipc::run(PathBuf::from(state))
}

fn default_state_path() -> String {
    if let Ok(xdg) = std::env::var("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        return format!("{xdg}/sched/state.json");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
    format!("{home}/.local/state/sched/state.json")
}

/// Ошибка протокола в форме §3.4: `{ code, path, message }`.
struct ErrorItem {
    code: &'static str,
    path: String,
    message: String,
}

fn cmd_validate(source: Option<&str>) -> ExitCode {
    let input = match read_input(source) {
        Ok(text) => text,
        Err(message) => {
            let item = ErrorItem {
                code: "invalid_syntax",
                path: String::new(),
                message,
            };
            println!("{}", report(&[item]));
            return ExitCode::from(1);
        }
    };

    let rule: Rule = match serde_json::from_str(&input) {
        Ok(rule) => rule,
        Err(err) => {
            let message = err.to_string();
            // serde сообщает про неизвестный вид правила как "unknown variant"
            let code = if message.contains("unknown variant") {
                "unsupported_kind"
            } else {
                "invalid_syntax"
            };
            let item = ErrorItem {
                code,
                path: String::new(),
                message,
            };
            println!("{}", report(&[item]));
            return ExitCode::from(1);
        }
    };

    let mut errors = Vec::new();
    collect_errors(&rule, "", &mut errors);
    println!("{}", report(&errors));
    if errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn read_input(source: Option<&str>) -> Result<String, String> {
    match source {
        None | Some("-") => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|err| format!("не удалось прочитать stdin: {err}"))?;
            Ok(buf)
        }
        Some(path) => std::fs::read_to_string(path)
            .map_err(|err| format!("не удалось прочитать {path}: {err}")),
    }
}

/// Рекурсивный обход правила; путь ошибки — как в документе (`children[0]`).
fn collect_errors(rule: &Rule, path: &str, out: &mut Vec<ErrorItem>) {
    match rule {
        Rule::Cron(rule) => push_rule_error(rule.validate().err(), path, out),
        Rule::Days(rule) => push_rule_error(rule.validate().err(), path, out),
        Rule::Interval(rule) => push_rule_error(rule.validate().err(), path, out),
        Rule::Dates(rule) => push_rule_error(rule.validate().err(), path, out),
        Rule::Union(rule) => {
            push_rule_error(rule.validate().err(), path, out);
            for (index, child) in rule.children.iter().enumerate() {
                let child_path = if path.is_empty() {
                    format!("children[{index}]")
                } else {
                    format!("{path}.children[{index}]")
                };
                collect_errors(child, &child_path, out);
            }
        }
    }
}

fn push_rule_error(err: Option<RuleError>, path: &str, out: &mut Vec<ErrorItem>) {
    if let Some(err) = err {
        out.push(ErrorItem {
            code: err.code(),
            path: path.to_owned(),
            message: err.to_string(),
        });
    }
}

fn report(errors: &[ErrorItem]) -> String {
    let items: Vec<serde_json::Value> = errors
        .iter()
        .map(
            |err| serde_json::json!({ "code": err.code, "path": err.path, "message": err.message }),
        )
        .collect();
    serde_json::json!({ "errors": items }).to_string()
}

fn cmd_run(args: &[String]) -> ExitCode {
    // Заглушка рантайма: настоящий цикл (heap, wait_next, ретраи) — в sched-runtime.
    let tick_seconds = flag_value(args, "--tick-seconds")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(5)
        .max(1);
    log(&format!(
        "schedd {VERSION}: runtime stub, tick every {tick_seconds}s (store/API not implemented yet)"
    ));
    loop {
        std::thread::sleep(Duration::from_secs(tick_seconds));
        log("schedd: tick");
    }
}

/// stdout в контейнере буферизуется, поэтому сбрасываем вручную.
fn log(line: &str) {
    println!("{line}");
    let _ = std::io::stdout().flush();
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|index| args.get(index + 1))
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors_for(json: &str) -> Vec<ErrorItem> {
        let rule: Rule = serde_json::from_str(json).expect("документ должен разбираться");
        let mut errors = Vec::new();
        collect_errors(&rule, "", &mut errors);
        errors
    }

    #[test]
    fn valid_example_has_no_errors() {
        let rule: Rule = serde_json::from_str(
            r#"{"kind":"interval","every_seconds":21600,"anchor":"2027-01-01T00:00:00"}"#,
        )
        .unwrap();
        let mut errors = Vec::new();
        collect_errors(&rule, "", &mut errors);
        assert!(errors.is_empty());
    }

    #[test]
    fn zero_interval_reports_invalid_range() {
        let errors =
            errors_for(r#"{"kind":"interval","every_seconds":0,"anchor":"2027-01-01T00:00:00"}"#);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].code, "invalid_range");
    }

    #[test]
    fn nested_error_has_indexed_path() {
        let errors = errors_for(
            r#"{"kind":"union","children":[{"kind":"interval","every_seconds":0,"anchor":"2027-01-01T00:00:00"}]}"#,
        );
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].path, "children[0]");
    }

    #[test]
    fn empty_union_is_invalid_syntax() {
        let errors = errors_for(r#"{"kind":"union","children":[]}"#);
        assert_eq!(errors[0].code, "invalid_syntax");
    }
}
