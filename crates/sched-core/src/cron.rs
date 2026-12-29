//! Разбор и вычисление cron-выражений (ровно 5 полей).
//!
//! Синтаксис: `*`, списки `,`, диапазоны `-`, шаги `/`, имена месяцев
//! `jan..dec`, дни недели `mon..sun`; `0` и `7` — воскресенье.
//! Шесть полей, `L`, `W`, `#`, `?` — ошибка (см. scheduler-package.md, §3.6).

use crate::protocol::RuleError;
use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use std::collections::BTreeSet;

/// Разобранное cron-выражение. Значения отсортированы и уникальны.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSpec {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    days_of_month: Vec<u32>,
    months: Vec<u32>,
    /// 0 = воскресенье … 6 = суббота (7 нормализуется в 0).
    days_of_week: Vec<u32>,
    dom_restricted: bool,
    dow_restricted: bool,
}

const MONTH_NAMES: &[(&str, u32)] = &[
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("may", 5),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
];

const DOW_NAMES: &[(&str, u32)] = &[
    ("sun", 0),
    ("mon", 1),
    ("tue", 2),
    ("wed", 3),
    ("thu", 4),
    ("fri", 5),
    ("sat", 6),
];

/// Разбирает cron-выражение из 5 полей.
pub fn parse(expr: &str) -> Result<CronSpec, RuleError> {
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(RuleError::InvalidCronSyntax(format!(
            "cron must have exactly 5 fields (minutes hours day-of-month month day-of-week), got {}",
            fields.len()
        )));
    }

    Ok(CronSpec {
        minutes: parse_field(fields[0], 0, 59, None, false)?,
        hours: parse_field(fields[1], 0, 23, None, false)?,
        days_of_month: parse_field(fields[2], 1, 31, None, false)?,
        months: parse_field(fields[3], 1, 12, Some(MONTH_NAMES), false)?,
        days_of_week: parse_field(fields[4], 0, 7, Some(DOW_NAMES), true)?,
        // Поле считается «звёздочкой», если начинается с `*` (включая `*/N`).
        dom_restricted: !fields[2].starts_with('*'),
        dow_restricted: !fields[4].starts_with('*'),
    })
}

fn parse_field(
    field: &str,
    min: u32,
    max: u32,
    names: Option<&[(&str, u32)]>,
    wrap_sunday: bool,
) -> Result<Vec<u32>, RuleError> {
    let mut values = BTreeSet::new();
    for part in field.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(RuleError::InvalidCronSyntax(format!(
                "empty item in field `{field}`"
            )));
        }

        let (base, step) = match part.split_once('/') {
            Some((base, step)) => {
                let step: u32 = step.parse().map_err(|_| {
                    RuleError::InvalidCronSyntax(format!("bad step `{step}` in `{field}`"))
                })?;
                if step == 0 {
                    return Err(RuleError::InvalidCronRange(format!(
                        "step must be greater than zero in `{field}`"
                    )));
                }
                (base.trim(), Some(step))
            }
            None => (part, None),
        };

        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((left, right)) = base.split_once('-') {
            (
                parse_value(left, min, max, names)?,
                parse_value(right, min, max, names)?,
            )
        } else {
            let value = parse_value(base, min, max, names)?;
            match step {
                // `5/2` — от значения до максимума с шагом
                Some(_) => (value, max),
                None => (value, value),
            }
        };

        if start > end {
            return Err(RuleError::InvalidCronRange(format!(
                "range `{base}` in `{field}` is empty"
            )));
        }

        let step = step.unwrap_or(1);
        let mut value = start;
        while value <= end {
            values.insert(if wrap_sunday && value == 7 { 0 } else { value });
            value += step;
        }
    }

    if values.is_empty() {
        return Err(RuleError::InvalidCronSyntax(format!(
            "field `{field}` is empty"
        )));
    }

    Ok(values.into_iter().collect())
}

fn parse_value(
    token: &str,
    min: u32,
    max: u32,
    names: Option<&[(&str, u32)]>,
) -> Result<u32, RuleError> {
    let token = token.trim();
    if let Some(names) = names {
        let lower = token.to_ascii_lowercase();
        if let Some((_, value)) = names.iter().find(|(name, _)| *name == lower) {
            return Ok(*value);
        }
    }
    let value: u32 = token
        .parse()
        .map_err(|_| RuleError::InvalidCronSyntax(format!("bad value `{token}`")))?;
    if !(min..=max).contains(&value) {
        return Err(RuleError::InvalidCronRange(format!(
            "value `{token}` is out of range {min}..={max}"
        )));
    }
    Ok(value)
}

impl CronSpec {
    /// Совпадает ли дата по полям «день месяца» / «день недели».
    ///
    /// Если ограничены оба поля — OR, иначе AND (как в классическом cron).
    pub fn matches_day(&self, date: NaiveDate) -> bool {
        let dom_ok = self.days_of_month.binary_search(&date.day()).is_ok();
        let dow_ok = self
            .days_of_week
            .binary_search(&date.weekday().num_days_from_sunday())
            .is_ok();
        match (self.dom_restricted, self.dow_restricted) {
            (true, true) => dom_ok || dow_ok,
            _ => dom_ok && dow_ok,
        }
    }

    /// Ближайшее срабатывание строго после `after`; секунды всегда `00`.
    pub fn next_after(&self, after: NaiveDateTime) -> Option<NaiveDateTime> {
        // Начинаем с начала следующей минуты после `after`.
        let mut date = after.date();
        let mut hour = after.hour();
        let mut minute = after.minute() + 1;
        if minute >= 60 {
            minute = 0;
            hour += 1;
            if hour >= 24 {
                hour = 0;
                date = date.succ_opt()?;
            }
        }

        // Ограничение сверху по числу шагов: гарантирует завершение на
        // заведомо пустых расписаниях (например, `* * 31 2 *`).
        for _ in 0..1_000_000 {
            if self.months.binary_search(&date.month()).is_err() {
                let (year, month) = if date.month() == 12 {
                    (date.year() + 1, 1)
                } else {
                    (date.year(), date.month() + 1)
                };
                date = NaiveDate::from_ymd_opt(year, month, 1)?;
                hour = 0;
                minute = 0;
                continue;
            }

            if !self.matches_day(date) {
                date = date.succ_opt()?;
                hour = 0;
                minute = 0;
                continue;
            }

            match next_in(&self.hours, hour) {
                None => {
                    date = date.succ_opt()?;
                    hour = 0;
                    minute = 0;
                    continue;
                }
                Some(h) if h != hour => {
                    hour = h;
                    minute = 0;
                }
                Some(_) => {}
            }

            match next_in(&self.minutes, minute) {
                None => {
                    hour += 1;
                    if hour >= 24 {
                        hour = 0;
                        date = date.succ_opt()?;
                    }
                    minute = 0;
                    continue;
                }
                Some(m) => minute = m,
            }

            return date.and_hms_opt(hour, minute, 0);
        }
        None
    }
}

fn next_in(values: &[u32], value: u32) -> Option<u32> {
    values.iter().copied().find(|candidate| *candidate >= value)
}

fn prev_in(values: &[u32], value: u32) -> Option<u32> {
    values
        .iter()
        .rev()
        .copied()
        .find(|candidate| *candidate <= value)
}

fn last_day_of_month(year: i32, month: u32) -> Option<NaiveDate> {
    let (year, month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(year, month, 1)?.pred_opt()
}

impl CronSpec {
    /// Последнее срабатывание строго до `before`.
    pub fn prev_before(&self, before: NaiveDateTime) -> Option<NaiveDateTime> {
        let mut date = before.date();
        let mut hour = before.hour();
        let mut minute = before.minute();

        // Секунды всегда `00`: если `before` попал точно на минуту,
        // стартуем с предыдущей минуты.
        if before.second() == 0 && before.nanosecond() == 0 {
            if minute == 0 {
                if hour == 0 {
                    date = date.pred_opt()?;
                    hour = 23;
                } else {
                    hour -= 1;
                }
                minute = 59;
            } else {
                minute -= 1;
            }
        }

        for _ in 0..1_000_000 {
            if self.months.binary_search(&date.month()).is_err() {
                let (year, month) = if date.month() == 1 {
                    (date.year() - 1, 12)
                } else {
                    (date.year(), date.month() - 1)
                };
                date = last_day_of_month(year, month)?;
                hour = 23;
                minute = 59;
                continue;
            }

            if !self.matches_day(date) {
                date = date.pred_opt()?;
                hour = 23;
                minute = 59;
                continue;
            }

            match prev_in(&self.hours, hour) {
                None => {
                    date = date.pred_opt()?;
                    hour = 23;
                    minute = 59;
                    continue;
                }
                Some(h) if h != hour => {
                    hour = h;
                    minute = 59;
                }
                Some(_) => {}
            }

            match prev_in(&self.minutes, minute) {
                None => {
                    if hour == 0 {
                        date = date.pred_opt()?;
                        hour = 23;
                    } else {
                        hour -= 1;
                    }
                    minute = 59;
                    continue;
                }
                Some(m) => minute = m,
            }

            return date.and_hms_opt(hour, minute, 0);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn dt(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap()
    }

    fn next(expr: &str, after: NaiveDateTime) -> Option<NaiveDateTime> {
        parse(expr).unwrap().next_after(after)
    }

    #[test]
    fn daily_at_seven() {
        assert_eq!(
            next("0 7 * * *", dt(2027, 1, 5, 7, 0)),
            Some(dt(2027, 1, 6, 7, 0))
        );
        assert_eq!(
            next("0 7 * * *", dt(2027, 1, 5, 6, 59)),
            Some(dt(2027, 1, 5, 7, 0))
        );
    }

    #[test]
    fn weekdays_only() {
        // 2027-01-08 — пятница, дальше понедельник 11-е
        assert_eq!(
            next("0 9 * * mon-fri", dt(2027, 1, 8, 9, 30)),
            Some(dt(2027, 1, 11, 9, 0))
        );
    }

    #[test]
    fn sunday_is_zero_and_seven() {
        // 2027-01-10 — воскресенье
        assert_eq!(
            next("0 10 * * 0", dt(2027, 1, 8, 0, 0)),
            Some(dt(2027, 1, 10, 10, 0))
        );
        assert_eq!(
            next("0 10 * * 7", dt(2027, 1, 8, 0, 0)),
            Some(dt(2027, 1, 10, 10, 0))
        );
    }

    #[test]
    fn list_and_range() {
        assert_eq!(
            next("0 9 * * mon,wed,fri", dt(2027, 1, 11, 10, 0)),
            Some(dt(2027, 1, 13, 9, 0))
        );
        assert_eq!(
            next("0 10 * * sat,sun", dt(2027, 1, 8, 0, 0)),
            Some(dt(2027, 1, 9, 10, 0))
        );
    }

    #[test]
    fn steps() {
        // */5 в минутах
        assert_eq!(
            next("*/5 * * * *", dt(2027, 1, 1, 0, 3)),
            Some(dt(2027, 1, 1, 0, 5))
        );
        // 0 */2 — каждый второй час
        assert_eq!(
            next("0 */2 * * *", dt(2027, 1, 1, 3, 0)),
            Some(dt(2027, 1, 1, 4, 0))
        );
        // 0 9 */3 — каждое третье число от начала месяца: 1, 4, 7, 10…
        assert_eq!(
            next("0 9 */3 * *", dt(2027, 1, 2, 0, 0)),
            Some(dt(2027, 1, 4, 9, 0))
        );
    }

    #[test]
    fn dom_and_dow_are_ored_when_both_restricted() {
        // 15-е ИЛИ понедельник; после 2027-01-11 09:00 (пн) — дата 15-е раньше пн 18-го
        assert_eq!(
            next("0 9 15 * mon", dt(2027, 1, 11, 9, 0)),
            Some(dt(2027, 1, 15, 9, 0))
        );
        // только dom
        assert_eq!(
            next("0 9 15 * *", dt(2027, 1, 15, 9, 0)),
            Some(dt(2027, 2, 15, 9, 0))
        );
        // только dow
        assert_eq!(
            next("0 9 * * mon", dt(2027, 1, 11, 9, 0)),
            Some(dt(2027, 1, 18, 9, 0))
        );
    }

    #[test]
    fn leap_day_is_found() {
        // 29 февраля существует только в 2028-м
        assert_eq!(
            next("0 0 29 2 *", dt(2027, 1, 1, 0, 0)),
            Some(dt(2028, 2, 29, 0, 0))
        );
    }

    #[test]
    fn impossible_date_returns_none() {
        assert_eq!(next("0 0 31 2 *", dt(2027, 1, 1, 0, 0)), None);
    }

    #[test]
    fn invalid_expressions_are_rejected() {
        assert!(parse("0 9 * * * *").is_err()); // 6 полей
        assert!(parse("0 9 * *").is_err()); // 4 поля
        assert!(parse("0 9 L * *").is_err()); // L не поддерживается
        assert!(parse("0 9 * * mon#2").is_err()); // # не поддерживается
        assert!(parse("0 9 ? * *").is_err()); // ? не поддерживается
        assert!(parse("60 * * * *").is_err()); // минуты 0..59
        assert!(parse("* 24 * * *").is_err()); // часы 0..23
        assert!(parse("* * 32 * *").is_err()); // день 1..31
        assert!(parse("* * * 13 *").is_err()); // месяц 1..12
        assert!(parse("* * * * 8").is_err()); // день недели 0..7
        assert!(parse("*/0 * * * *").is_err()); // шаг > 0
    }

    #[test]
    fn names_are_case_insensitive() {
        assert_eq!(
            next("0 9 * JAN-MAR MON", dt(2027, 1, 4, 0, 0)),
            Some(dt(2027, 1, 4, 9, 0))
        );
    }

    #[test]
    fn prev_before_finds_previous_occurrence() {
        let spec = parse("0 7 * * *").unwrap();
        assert_eq!(
            spec.prev_before(dt(2027, 1, 5, 7, 0)),
            Some(dt(2027, 1, 4, 7, 0))
        );
        assert_eq!(
            spec.prev_before(dt(2027, 1, 5, 6, 59)),
            Some(dt(2027, 1, 4, 7, 0))
        );
        assert_eq!(
            spec.prev_before(dt(2027, 1, 5, 7, 1)),
            Some(dt(2027, 1, 5, 7, 0))
        );
    }

    #[test]
    fn prev_before_skips_weekend() {
        // 2027-01-11 — понедельник; до него — пятница 8 января
        let spec = parse("0 9 * * mon-fri").unwrap();
        assert_eq!(
            spec.prev_before(dt(2027, 1, 11, 9, 0)),
            Some(dt(2027, 1, 8, 9, 0))
        );
    }
}
