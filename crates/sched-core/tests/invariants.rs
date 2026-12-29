//! Свойства-инварианты на случайных правилах.
//!
//! Генератор детерминированный (LCG), так что падение воспроизводимо.
//! Проверяем не отдельные ответы (это делают conformance-векторы), а законы
//! поведения ядра: монотонность, согласованность операций, границы, union.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use sched_core::{CronRule, DateRule, DaysRule, IntervalRule, Rule, UnionRule};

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
    base(1, 0) + Duration::hours(rng.below(24 * 90) as i64)
}

fn random_cron(rng: &mut Rng) -> Rule {
    let minutes = ["0", "*/5", "0,30", "15-45/10", "*/13"];
    let hours = ["*", "*/3", "7", "8-18", "0,12"];
    let dom = ["*", "1", "15", "*/3", "29"];
    let months = ["*", "1-3", "6,12", "2"];
    let dow = ["*", "mon-fri", "mon,wed,fri", "sat,sun", "0", "7"];
    let expr = format!(
        "{} {} {} {} {}",
        rng.pick(&minutes),
        rng.pick(&hours),
        rng.pick(&dom),
        rng.pick(&months),
        rng.pick(&dow)
    );
    Rule::Cron(CronRule {
        expr,
        from: None,
        until: None,
    })
}

fn random_days(rng: &mut Rng) -> Rule {
    let days = [
        "2027-01-10",
        "2027-01-10..2027-01-12",
        "2027-02-01..2027-02-05",
        "2027-03-08",
    ];
    let times = ["09:00", "18:00", "00:30:15", "23:59"];
    let mut picked_times = vec![rng.pick(&times).to_owned(), rng.pick(&times).to_owned()];
    picked_times.sort();
    Rule::Days(DaysRule {
        days: vec![rng.pick(&days).to_owned()],
        times: picked_times,
        from: None,
        until: None,
    })
}

fn random_interval(rng: &mut Rng) -> Rule {
    let every = [60u64, 900, 3600, 86_400, 604_800][rng.below(5)];
    Rule::Interval(IntervalRule {
        every_seconds: every,
        anchor: random_moment(rng),
        count: None,
        from: None,
        until: None,
    })
}

fn random_dates(rng: &mut Rng) -> Rule {
    Rule::Dates(DateRule {
        at: vec![random_moment(rng), random_moment(rng), random_moment(rng)],
        from: None,
        until: None,
    })
}

fn random_rule(rng: &mut Rng) -> Rule {
    match rng.below(5) {
        0 => random_cron(rng),
        1 => random_days(rng),
        2 => random_interval(rng),
        3 => random_dates(rng),
        _ => Rule::Union(UnionRule {
            children: vec![random_cron(rng), random_days(rng), random_interval(rng)],
            from: None,
            until: None,
        }),
    }
}

#[test]
fn generated_rules_are_valid_and_next_is_strictly_increasing() {
    let mut rng = Rng::new(0x00C0_FFEE);
    for iteration in 0..300 {
        let rule = random_rule(&mut rng);
        rule.validate().unwrap_or_else(|err| {
            panic!("итерация {iteration}: правило {rule:?} невалидно: {err}")
        });

        let mut cursor = random_moment(&mut rng);
        for step in 0..8 {
            match rule.next_after(cursor) {
                Some(next) => {
                    assert!(
                        next > cursor,
                        "итерация {iteration}, шаг {step}: next_after({cursor}) = {next} ≤ курсора"
                    );
                    cursor = next;
                }
                None => break,
            }
        }
    }
}

#[test]
fn occurrences_between_matches_iterated_next() {
    let mut rng = Rng::new(0xDEAD_BEEF);
    for _ in 0..300 {
        let rule = random_rule(&mut rng);
        let from = random_moment(&mut rng);
        let to = from + Duration::days(30);

        // Окно в 30 дней для минутного интервала даёт 43 200 срабатываний,
        // поэтому сравниваем ровно столько, сколько вернул вызов.
        let (items, truncated) = rule.occurrences_between(from, to, 10_000);

        let mut manual = Vec::new();
        let mut cursor = from - Duration::seconds(1);
        while let Some(next) = rule.next_after(cursor) {
            if next >= to {
                break;
            }
            manual.push(next);
            cursor = next;
            if manual.len() > items.len() {
                break; // дальше уже неинтересно: либо лимит, либо расхождение
            }
        }

        let compared = items.len().min(manual.len());
        assert_eq!(
            &items[..compared],
            &manual[..compared],
            "between и ручной обход разошлись"
        );
        if truncated {
            assert_eq!(
                items.len(),
                10_000,
                "при усечении возвращается ровно ёмкость"
            );
            assert!(
                manual.len() > items.len(),
                "усечение обязано отбрасывать хвост"
            );
        } else {
            assert_eq!(manual.len(), items.len(), "без усечения длины совпадают");
        }
    }
}

#[test]
fn count_matches_occurrences_and_respects_cap() {
    let mut rng = Rng::new(7);
    for _ in 0..300 {
        let rule = random_rule(&mut rng);
        let from = random_moment(&mut rng);
        let to = from + Duration::days(14);

        let cap = 500;
        let (items, truncated) = rule.occurrences_between(from, to, cap);
        let count = rule.count_between(from, to, cap);

        if truncated {
            assert_eq!(count, None, "при усечении count должен быть None");
        } else {
            assert_eq!(
                count,
                Some(items.len()),
                "count должен совпадать с числом срабатываний"
            );
        }
    }
}

#[test]
fn prev_of_next_is_next_again() {
    let mut rng = Rng::new(1234567);
    let mut checked = 0;
    for _ in 0..300 {
        let rule = random_rule(&mut rng);
        let start = random_moment(&mut rng);
        let Some(next) = rule.next_after(start) else {
            continue;
        };
        if let Some(prev) = rule.prev_before(next) {
            assert!(prev < next, "prev должен быть строго раньше next");
            assert_eq!(
                rule.next_after(prev),
                Some(next),
                "next_after(prev_before(next)) должен возвращать next"
            );
            checked += 1;
        }
    }
    assert!(checked > 50, "мало проверок roundtrip: {checked}");
}

#[test]
fn union_next_is_minimum_of_children() {
    let mut rng = Rng::new(987654321);
    for _ in 0..200 {
        let children = vec![
            random_cron(&mut rng),
            random_days(&mut rng),
            random_interval(&mut rng),
        ];
        let union = Rule::Union(UnionRule {
            children: children.clone(),
            from: None,
            until: None,
        });
        let moment = random_moment(&mut rng);

        let expected = children
            .iter()
            .filter_map(|child| child.next_after(moment))
            .min();
        assert_eq!(
            union.next_after(moment),
            expected,
            "union должен брать минимум детей"
        );
    }
}

#[test]
fn bounds_narrow_the_base_rule() {
    let mut rng = Rng::new(5150);
    for _ in 0..200 {
        let Rule::Cron(base_cron) = random_cron(&mut rng) else {
            unreachable!()
        };
        let base = Rule::Cron(base_cron.clone());

        let from = random_moment(&mut rng);
        let until = from + Duration::days(10);
        let bounded = Rule::Cron(CronRule {
            expr: base_cron.expr.clone(),
            from: Some(from),
            until: Some(until),
        });
        bounded.validate().unwrap();

        for _ in 0..5 {
            let moment = random_moment(&mut rng);
            let cursor = moment.max(from - Duration::seconds(1));
            let expected = base.next_after(cursor).filter(|value| *value < until);
            assert_eq!(
                bounded.next_after(moment),
                expected,
                "границы from/until должны просто отсекать срабатывания базового правила"
            );
        }
    }
}

#[test]
fn interval_lands_on_the_anchor_grid() {
    let mut rng = Rng::new(24 * 60 * 60);
    for _ in 0..200 {
        let Rule::Interval(interval) = random_interval(&mut rng) else {
            unreachable!()
        };
        let rule = Rule::Interval(interval.clone());
        let moment = random_moment(&mut rng);

        if let Some(next) = rule.next_after(moment) {
            let diff = (next - interval.anchor).num_seconds();
            assert!(diff >= 0, "срабатывание не может быть раньше anchor");
            assert_eq!(
                diff % interval.every_seconds as i64,
                0,
                "срабатывание должно лежать на сетке anchor + k * every"
            );
            if moment >= interval.anchor {
                assert!(
                    next - moment <= Duration::seconds(interval.every_seconds as i64),
                    "после anchor ближайшее срабатывание не дальше одного шага"
                );
            }
        }
    }
}
