//! Узел `days`: выбранные дни (как клики в календаре) × времена суток.
//!
//! ```json
//! {
//!   "kind": "days",
//!   "days": ["2027-01-10..2027-01-14", "2027-01-16"],
//!   "times": ["09:00", "18:00"]
//! }
//! ```
//!
//! `days` — список `DateSpan` (`YYYY-MM-DD` или `YYYY-MM-DD..YYYY-MM-DD`,
//! включительно), `times` — список времён суток (`HH:MM` или `HH:MM:SS`).
//! Срабатывания — декартово произведение дат на времена, по возрастанию.

use crate::protocol::RuleError;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

/// Разобранный узел `days`: непересекающиеся отрезки дат и отсортированные времена.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaysSpec {
    ranges: Vec<(NaiveDate, NaiveDate)>,
    times: Vec<NaiveTime>,
}

/// Разбирает список дат-диапазонов и времён суток.
pub fn parse(days: &[String], times: &[String]) -> Result<DaysSpec, RuleError> {
    if days.is_empty() {
        return Err(RuleError::InvalidDaysSyntax(
            "days must contain at least one date or span".to_owned(),
        ));
    }
    if times.is_empty() {
        return Err(RuleError::InvalidDaysSyntax(
            "times must contain at least one time of day".to_owned(),
        ));
    }

    let mut ranges = Vec::with_capacity(days.len());
    for span in days {
        ranges.push(parse_span(span)?);
    }
    ranges.sort_unstable();

    // Склеиваем пересекающиеся и примыкающие отрезки
    let mut merged: Vec<(NaiveDate, NaiveDate)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= last.1.succ_opt().unwrap_or(last.1) => {
                if end > last.1 {
                    last.1 = end;
                }
            }
            _ => merged.push((start, end)),
        }
    }

    let mut times_parsed = Vec::with_capacity(times.len());
    for value in times {
        times_parsed.push(parse_time(value)?);
    }
    times_parsed.sort_unstable();
    times_parsed.dedup();

    Ok(DaysSpec {
        ranges: merged,
        times: times_parsed,
    })
}

fn parse_span(span: &str) -> Result<(NaiveDate, NaiveDate), RuleError> {
    let span = span.trim();
    let (left, right) = match span.split_once("..") {
        Some((left, right)) => (left.trim(), Some(right.trim())),
        None => (span, None),
    };
    let start = parse_date(left)?;
    let end = match right {
        Some(right) => parse_date(right)?,
        None => start,
    };
    if start > end {
        return Err(RuleError::InvalidDaysRange(format!(
            "span `{span}` starts after it ends"
        )));
    }
    Ok((start, end))
}

fn parse_date(value: &str) -> Result<NaiveDate, RuleError> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| RuleError::InvalidDaysSyntax(format!("bad date `{value}`")))
}

fn parse_time(value: &str) -> Result<NaiveTime, RuleError> {
    let value = value.trim();
    NaiveTime::parse_from_str(value, "%H:%M:%S")
        .or_else(|_| NaiveTime::parse_from_str(value, "%H:%M"))
        .map_err(|_| RuleError::InvalidDaysSyntax(format!("bad time of day `{value}`")))
}

impl DaysSpec {
    /// Ближайшее срабатывание строго после `after`.
    pub fn next_after(&self, after: NaiveDateTime) -> Option<NaiveDateTime> {
        let first_date = after.date();
        for (start, end) in &self.ranges {
            let mut date = *start.max(&first_date);
            if date > *end {
                continue;
            }
            loop {
                for time in &self.times {
                    let candidate = date.and_time(*time);
                    if candidate > after {
                        return Some(candidate);
                    }
                }
                match date.succ_opt() {
                    Some(next) if next <= *end => date = next,
                    _ => break,
                }
            }
        }
        None
    }

    /// Последнее срабатывание строго до `before`.
    pub fn prev_before(&self, before: NaiveDateTime) -> Option<NaiveDateTime> {
        let last_date = before.date();
        for (start, end) in self.ranges.iter().rev() {
            let mut date = *end.min(&last_date);
            if date < *start {
                continue;
            }
            loop {
                for time in self.times.iter().rev() {
                    let candidate = date.and_time(*time);
                    if candidate < before {
                        return Some(candidate);
                    }
                }
                match date.pred_opt() {
                    Some(prev) if prev >= *start => date = prev,
                    _ => break,
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn dt(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap()
    }

    #[test]
    fn picks_dates_and_times() {
        let spec = parse(
            &strings(&["2027-01-10..2027-01-12", "2027-01-15"]),
            &strings(&["09:00", "18:00"]),
        )
        .unwrap();

        assert_eq!(
            spec.next_after(dt(2027, 1, 10, 10, 0)),
            Some(dt(2027, 1, 10, 18, 0))
        );
        assert_eq!(
            spec.next_after(dt(2027, 1, 12, 18, 0)),
            Some(dt(2027, 1, 15, 9, 0))
        );
        assert_eq!(spec.next_after(dt(2027, 1, 15, 18, 0)), None);
    }

    #[test]
    fn prev_finds_last_pick() {
        let spec = parse(
            &strings(&["2027-01-10..2027-01-12", "2027-01-15"]),
            &strings(&["09:00", "18:00"]),
        )
        .unwrap();

        assert_eq!(
            spec.prev_before(dt(2027, 1, 15, 18, 0)),
            Some(dt(2027, 1, 15, 9, 0))
        );
        assert_eq!(
            spec.prev_before(dt(2027, 1, 15, 9, 0)),
            Some(dt(2027, 1, 12, 18, 0))
        );
        assert_eq!(spec.prev_before(dt(2027, 1, 10, 9, 0)), None);
    }

    #[test]
    fn overlapping_spans_are_merged_and_times_deduped() {
        let spec = parse(
            &strings(&["2027-01-10", "2027-01-10..2027-01-11", "2027-01-11"]),
            &strings(&["09:00", "09:00:00", "10:30"]),
        )
        .unwrap();
        assert_eq!(spec.ranges.len(), 1);
        assert_eq!(spec.times.len(), 2);
        assert_eq!(
            spec.next_after(dt(2027, 1, 10, 0, 0)),
            Some(dt(2027, 1, 10, 9, 0))
        );
    }

    #[test]
    fn time_with_seconds() {
        let spec = parse(&strings(&["2027-01-10"]), &strings(&["09:00:30"])).unwrap();
        assert_eq!(
            spec.next_after(dt(2027, 1, 9, 0, 0)),
            Some(
                NaiveDate::from_ymd_opt(2027, 1, 10)
                    .unwrap()
                    .and_hms_opt(9, 0, 30)
                    .unwrap()
            )
        );
    }

    #[test]
    fn invalid_input_is_rejected() {
        assert!(parse(&[], &strings(&["09:00"])).is_err());
        assert!(parse(&strings(&["2027-01-10"]), &[]).is_err());
        assert!(parse(&strings(&["10.01.2027"]), &strings(&["09:00"])).is_err());
        assert!(parse(&strings(&["2027-01-12..2027-01-10"]), &strings(&["09:00"])).is_err());
        assert!(parse(&strings(&["2027-01-10"]), &strings(&["25:00"])).is_err());
        assert!(parse(&strings(&["2027-01-10"]), &strings(&["9"])).is_err());
    }
}
