//! Генератор золотого корпуса для репозитория `sched-spec`.
//!
//! Один раз прогоняется по эталонному ядру и даёт детерминированный набор
//! «запрос → полный ответ», по которому потом проверяются реализации на других
//! языках. Генератор исторический: после отказа от Rust корпус живёт в
//! `sched-spec/golden/*.jsonl`, а этот файл остаётся только как след того,
//! откуда он взялся.
//!
//! Запуск:
//!   cargo run -p sched-core --example gen_golden -- 2000 > golden.jsonl
//!
//! Каждая строка — `{"request": {...}, "expect": {...}}`; запрос всегда несёт
//! `now`, поэтому ответ не зависит от часов машины.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use sched_core::compute::handle;
use serde_json::{Value, json};

const SEED: u64 = 0x5EED_2027;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() as usize) % limit
    }

    fn pick<'a>(&mut self, items: &'a [&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

fn base(day: u32, hour: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2027, 1, day)
        .unwrap()
        .and_hms_opt(hour, 0, 0)
        .unwrap()
}

fn random_moment(rng: &mut Rng) -> NaiveDateTime {
    base(1, 0) + Duration::hours(rng.below(24 * 120) as i64)
}

fn iso(value: NaiveDateTime) -> String {
    value.format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// Иногда добавляет к правилу границы from/until.
fn apply_bounds(rng: &mut Rng, rule: &mut Value) {
    if rng.below(4) != 0 {
        return;
    }
    let from = random_moment(rng);
    let until = from + Duration::hours(1 + rng.below(24 * 60) as i64);
    if let Some(object) = rule.as_object_mut() {
        object.insert("from".to_owned(), json!(iso(from)));
        object.insert("until".to_owned(), json!(iso(until)));
    }
}

fn random_cron(rng: &mut Rng) -> Value {
    let minutes = ["0", "*/5", "0,30", "15-45/10", "*/13", "7"];
    let hours = ["*", "*/3", "7", "8-18", "0,12", "23"];
    let dom = ["*", "1", "15", "*/3", "29", "31"];
    let months = ["*", "1-3", "6,12", "2", "jan-mar"];
    let dow = ["*", "mon-fri", "mon,wed,fri", "sat,sun", "0", "7"];
    let expr = format!(
        "{} {} {} {} {}",
        rng.pick(&minutes),
        rng.pick(&hours),
        rng.pick(&dom),
        rng.pick(&months),
        rng.pick(&dow)
    );
    json!({ "kind": "cron", "expr": expr })
}

fn random_days(rng: &mut Rng) -> Value {
    let days = [
        "2027-01-10",
        "2027-01-10..2027-01-12",
        "2027-02-01..2027-02-05",
        "2027-03-08",
        "2027-01-10,2027-01-11",
    ];
    let times = ["09:00", "18:00", "00:30:15", "23:59"];
    let mut picked = vec![rng.pick(&times), rng.pick(&times)];
    picked.sort_unstable();
    json!({ "kind": "days", "days": [rng.pick(&days)], "times": picked })
}

fn random_interval(rng: &mut Rng) -> Value {
    let every = [1u64, 45, 60, 900, 3600, 86_400, 604_800][rng.below(7)];
    let mut object = serde_json::Map::new();
    object.insert("kind".to_owned(), json!("interval"));
    object.insert("every_seconds".to_owned(), json!(every));
    object.insert("anchor".to_owned(), json!(iso(random_moment(rng))));
    if rng.below(4) == 0 {
        object.insert("count".to_owned(), json!(1 + rng.below(5)));
    }
    Value::Object(object)
}

fn random_dates(rng: &mut Rng) -> Value {
    let count = 1 + rng.below(3);
    let mut at: Vec<String> = (0..count).map(|_| iso(random_moment(rng))).collect();
    at.sort();
    json!({ "kind": "dates", "at": at })
}

fn random_rule(rng: &mut Rng) -> Value {
    let mut rule = match rng.below(5) {
        0 => random_cron(rng),
        1 => random_days(rng),
        2 => random_interval(rng),
        3 => random_dates(rng),
        _ => {
            let children = vec![
                random_cron(rng),
                random_interval(rng),
                if rng.below(2) == 0 {
                    random_days(rng)
                } else {
                    random_dates(rng)
                },
            ];
            json!({ "kind": "union", "children": children })
        }
    };
    apply_bounds(rng, &mut rule);
    rule
}

/// Заведомо битые правила — проверяем коды ошибок.
fn broken_rule(rng: &mut Rng) -> Value {
    match rng.below(14) {
        0 => json!({ "kind": "cron", "expr": "0 9 * * * *" }),
        1 => json!({ "kind": "cron", "expr": "61 * * * *" }),
        2 => json!({ "kind": "cron", "expr": "0 25 * * *" }),
        3 => json!({ "kind": "cron", "expr": "*/0 * * * *" }),
        4 => json!({ "kind": "cron", "expr": "0 0 32 * *" }),
        5 => json!({ "kind": "cron", "expr": "0 0 * 13 *" }),
        6 => json!({ "kind": "cron", "expr": "0 0 * * 8" }),
        7 => json!({ "kind": "interval", "every_seconds": 0, "anchor": "2027-01-01T00:00:00" }),
        8 => json!({ "kind": "interval", "every_seconds": 60, "anchor": "2027-01-01T00:00:00", "count": 0 }),
        9 => json!({ "kind": "union", "children": [] }),
        10 => json!({ "kind": "days", "days": [], "times": ["09:00"] }),
        11 => json!({ "kind": "days", "days": ["2027-01-05"], "times": ["25:00"] }),
        12 => json!({ "kind": "days", "days": ["2027-01-05..2027-01-01"], "times": ["09:00"] }),
        _ => json!({ "kind": "cron", "expr": "0 7 * * *", "from": "2027-01-05T00:00:00", "until": "2027-01-05T00:00:00" }),
    }
}

fn main() {
    let total: usize = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(2000);
    let mut rng = Rng::new(SEED);
    let mut printed = 0usize;

    while printed < total {
        let now = random_moment(&mut rng);
        let rule = if rng.below(8) == 0 {
            broken_rule(&mut rng)
        } else {
            random_rule(&mut rng)
        };
        let from = random_moment(&mut rng);
        let to = from + Duration::hours(1 + rng.below(24 * 30) as i64);

        let request: Value = match rng.below(6) {
            0 => json!({ "op": "validate", "rule": rule }),
            1 => {
                if rng.below(2) == 0 {
                    json!({ "op": "rule_next", "rule": rule, "now": iso(now) })
                } else {
                    json!({
                        "op": "rule_next",
                        "rule": rule,
                        "now": iso(now),
                        "after": iso(random_moment(&mut rng)),
                    })
                }
            }
            2 => {
                if rng.below(2) == 0 {
                    json!({ "op": "prev", "rule": rule, "now": iso(now) })
                } else {
                    json!({
                        "op": "prev",
                        "rule": rule,
                        "now": iso(now),
                        "before": iso(random_moment(&mut rng)),
                    })
                }
            }
            3 => json!({
                "op": "between",
                "rule": rule,
                "now": iso(now),
                "from": iso(from),
                "to": iso(to),
                "limit": 1 + rng.below(50),
            }),
            4 => json!({
                "op": "count",
                "rule": rule,
                "now": iso(now),
                "from": iso(from),
                "to": iso(to),
                "cap": 1 + rng.below(50),
            }),
            _ => {
                let mut request = serde_json::Map::new();
                request.insert("op".to_owned(), json!("analyze"));
                request.insert("rule".to_owned(), rule);
                request.insert("now".to_owned(), json!(iso(now)));
                request.insert("limit".to_owned(), json!(1 + rng.below(20)));
                if rng.below(2) == 0 {
                    request.insert("from".to_owned(), json!(iso(from)));
                    request.insert("to".to_owned(), json!(iso(to)));
                }
                Value::Object(request)
            }
        };

        // Ответ считаем без часов: `now` уже внутри запроса
        let expect = handle(&request, None);
        let line = json!({ "request": request, "expect": expect });
        println!("{line}");
        printed += 1;
    }
}
