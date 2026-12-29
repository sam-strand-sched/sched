use crate::time::ServerDateTime;
use chrono::Duration;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Rule {
    Cron(CronRule),
    Days(DaysRule),
    Interval(IntervalRule),
    Dates(DateRule),
    Union(UnionRule),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuleBounds {
    #[serde(default)]
    pub from: Option<ServerDateTime>,
    #[serde(default)]
    pub until: Option<ServerDateTime>,
}

impl RuleBounds {
    pub fn validate(&self) -> Result<(), RuleError> {
        if let (Some(from), Some(until)) = (self.from, self.until)
            && from >= until
        {
            return Err(RuleError::InvalidBounds);
        }
        Ok(())
    }

    pub fn contains(&self, value: ServerDateTime) -> bool {
        self.from.is_none_or(|from| value >= from) && self.until.is_none_or(|until| value < until)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CronRule {
    pub expr: String,
    #[serde(default)]
    pub from: Option<ServerDateTime>,
    #[serde(default)]
    pub until: Option<ServerDateTime>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DaysRule {
    /// Даты и отрезки `YYYY-MM-DD` / `YYYY-MM-DD..YYYY-MM-DD` (включительно).
    pub days: Vec<String>,
    /// Времена суток `HH:MM` или `HH:MM:SS`.
    pub times: Vec<String>,
    #[serde(default)]
    pub from: Option<ServerDateTime>,
    #[serde(default)]
    pub until: Option<ServerDateTime>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct IntervalRule {
    pub every_seconds: u64,
    pub anchor: ServerDateTime,
    #[serde(default)]
    pub count: Option<u64>,
    #[serde(default)]
    pub from: Option<ServerDateTime>,
    #[serde(default)]
    pub until: Option<ServerDateTime>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DateRule {
    pub at: Vec<ServerDateTime>,
    #[serde(default)]
    pub from: Option<ServerDateTime>,
    #[serde(default)]
    pub until: Option<ServerDateTime>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UnionRule {
    pub children: Vec<Rule>,
    #[serde(default)]
    pub from: Option<ServerDateTime>,
    #[serde(default)]
    pub until: Option<ServerDateTime>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RuleError {
    #[error("every_seconds must be greater than zero")]
    InvalidInterval,
    #[error("count must be greater than zero")]
    InvalidCount,
    #[error("from must be earlier than until")]
    InvalidBounds,
    #[error("union must contain at least one child")]
    EmptyUnion,
    #[error("invalid cron expression: {0}")]
    InvalidCronSyntax(String),
    #[error("cron value out of range: {0}")]
    InvalidCronRange(String),
    #[error("invalid days rule: {0}")]
    InvalidDaysSyntax(String),
    #[error("days range is empty: {0}")]
    InvalidDaysRange(String),
}

impl DaysRule {
    pub fn validate(&self) -> Result<(), RuleError> {
        crate::days::parse(&self.days, &self.times)?;
        RuleBounds {
            from: self.from,
            until: self.until,
        }
        .validate()
    }
}

impl CronRule {
    pub fn validate(&self) -> Result<(), RuleError> {
        crate::cron::parse(&self.expr)?;
        RuleBounds {
            from: self.from,
            until: self.until,
        }
        .validate()
    }
}

impl IntervalRule {
    pub fn validate(&self) -> Result<(), RuleError> {
        if self.every_seconds == 0 {
            return Err(RuleError::InvalidInterval);
        }
        if self.count == Some(0) {
            return Err(RuleError::InvalidCount);
        }
        RuleBounds {
            from: self.from,
            until: self.until,
        }
        .validate()
    }
}

impl DateRule {
    pub fn validate(&self) -> Result<(), RuleError> {
        RuleBounds {
            from: self.from,
            until: self.until,
        }
        .validate()
    }
}

impl UnionRule {
    pub fn validate(&self) -> Result<(), RuleError> {
        if self.children.is_empty() {
            return Err(RuleError::EmptyUnion);
        }
        RuleBounds {
            from: self.from,
            until: self.until,
        }
        .validate()
    }
}

impl Rule {
    /// Нижняя граница узла (`from`, включительно).
    pub fn lower_bound(&self) -> Option<ServerDateTime> {
        match self {
            Rule::Cron(rule) => rule.from,
            Rule::Days(rule) => rule.from,
            Rule::Interval(rule) => rule.from,
            Rule::Dates(rule) => rule.from,
            Rule::Union(rule) => rule.from,
        }
    }

    /// Верхняя граница узла (`until`, не включительно).
    pub fn upper_bound(&self) -> Option<ServerDateTime> {
        match self {
            Rule::Cron(rule) => rule.until,
            Rule::Days(rule) => rule.until,
            Rule::Interval(rule) => rule.until,
            Rule::Dates(rule) => rule.until,
            Rule::Union(rule) => rule.until,
        }
    }

    /// Валидация всего правила, включая вложенные узлы `union`.
    pub fn validate(&self) -> Result<(), RuleError> {
        match self {
            Rule::Cron(rule) => rule.validate(),
            Rule::Days(rule) => rule.validate(),
            Rule::Interval(rule) => rule.validate(),
            Rule::Dates(rule) => rule.validate(),
            Rule::Union(rule) => {
                rule.validate()?;
                rule.children.iter().try_for_each(Rule::validate)
            }
        }
    }

    /// Ближайшее срабатывание строго после `after`.
    pub fn next_after(&self, after: ServerDateTime) -> Option<ServerDateTime> {
        match self {
            Rule::Cron(rule) => bounded(rule.from, rule.until, after, |cursor| {
                cron_next(rule, cursor)
            }),
            Rule::Days(rule) => bounded(rule.from, rule.until, after, |cursor| {
                days_next(rule, cursor)
            }),
            Rule::Interval(rule) => bounded(rule.from, rule.until, after, |cursor| {
                interval_next(rule, cursor)
            }),
            Rule::Dates(rule) => bounded(rule.from, rule.until, after, |cursor| {
                dates_next(rule, cursor)
            }),
            Rule::Union(rule) => bounded(rule.from, rule.until, after, |cursor| {
                rule.children
                    .iter()
                    .filter_map(|child| child.next_after(cursor))
                    .min()
            }),
        }
    }

    /// Срабатывания в полуинтервале [from, to) не более `limit` штук.
    /// Возвращает (срабатывания, truncated).
    pub fn occurrences_between(
        &self,
        from: ServerDateTime,
        to: ServerDateTime,
        limit: usize,
    ) -> (Vec<ServerDateTime>, bool) {
        let mut out = Vec::new();
        let mut cursor = from - Duration::seconds(1);
        while out.len() < limit {
            match self.next_after(cursor) {
                Some(value) if value < to => {
                    out.push(value);
                    cursor = value;
                }
                _ => return (out, false),
            }
        }
        let truncated = self.next_after(cursor).is_some_and(|t| t < to);
        (out, truncated)
    }

    /// Последнее срабатывание строго до `before`.
    pub fn prev_before(&self, before: ServerDateTime) -> Option<ServerDateTime> {
        match self {
            Rule::Cron(rule) => bounded_prev(rule.from, rule.until, before, |cursor| {
                crate::cron::parse(&rule.expr).ok()?.prev_before(cursor)
            }),
            Rule::Days(rule) => bounded_prev(rule.from, rule.until, before, |cursor| {
                crate::days::parse(&rule.days, &rule.times)
                    .ok()?
                    .prev_before(cursor)
            }),
            Rule::Interval(rule) => bounded_prev(rule.from, rule.until, before, |cursor| {
                interval_prev(rule, cursor)
            }),
            Rule::Dates(rule) => bounded_prev(rule.from, rule.until, before, |cursor| {
                dates_prev(rule, cursor)
            }),
            Rule::Union(rule) => bounded_prev(rule.from, rule.until, before, |cursor| {
                rule.children
                    .iter()
                    .filter_map(|child| child.prev_before(cursor))
                    .max()
            }),
        }
    }

    /// Сколько срабатываний в [from, to). `None`, если больше `cap`.
    pub fn count_between(
        &self,
        from: ServerDateTime,
        to: ServerDateTime,
        cap: usize,
    ) -> Option<usize> {
        let (items, truncated) = self.occurrences_between(from, to, cap);
        if truncated { None } else { Some(items.len()) }
    }
}

/// Применяет границы узла (`from` включительно, `until` не включительно).
fn bounded(
    from: Option<ServerDateTime>,
    until: Option<ServerDateTime>,
    after: ServerDateTime,
    inner: impl FnOnce(ServerDateTime) -> Option<ServerDateTime>,
) -> Option<ServerDateTime> {
    let mut cursor = after;
    if let Some(from) = from
        && from > cursor
    {
        // `from` включительное, а поиск — строго после курсора
        cursor = from - Duration::seconds(1);
    }
    let candidate = inner(cursor)?;
    if let Some(until) = until
        && candidate >= until
    {
        return None;
    }
    Some(candidate)
}

fn cron_next(rule: &CronRule, cursor: ServerDateTime) -> Option<ServerDateTime> {
    crate::cron::parse(&rule.expr).ok()?.next_after(cursor)
}

fn interval_next(rule: &IntervalRule, cursor: ServerDateTime) -> Option<ServerDateTime> {
    let every = i64::try_from(rule.every_seconds).ok()?;
    if every <= 0 {
        return None;
    }
    // anchor + k * every, k >= 0, строго после курсора
    let k = if cursor < rule.anchor {
        0
    } else {
        (cursor - rule.anchor).num_seconds() / every + 1
    };
    if let Some(count) = rule.count
        && u64::try_from(k).ok()? >= count
    {
        return None;
    }
    rule.anchor
        .checked_add_signed(Duration::seconds(k.checked_mul(every)?))
}

fn dates_next(rule: &DateRule, cursor: ServerDateTime) -> Option<ServerDateTime> {
    rule.at
        .iter()
        .copied()
        .filter(|value| *value > cursor)
        .min()
}

fn days_next(rule: &DaysRule, cursor: ServerDateTime) -> Option<ServerDateTime> {
    crate::days::parse(&rule.days, &rule.times)
        .ok()?
        .next_after(cursor)
}

fn dates_prev(rule: &DateRule, cursor: ServerDateTime) -> Option<ServerDateTime> {
    rule.at
        .iter()
        .copied()
        .filter(|value| *value < cursor)
        .max()
}

fn interval_prev(rule: &IntervalRule, before: ServerDateTime) -> Option<ServerDateTime> {
    let every = i64::try_from(rule.every_seconds).ok()?;
    if every <= 0 || before <= rule.anchor {
        return None;
    }
    let diff = (before - rule.anchor).num_seconds();
    let mut k = diff / every;
    // `before` точно на срабатывании — берём предыдущее
    if diff % every == 0 {
        k -= 1;
    }
    if k < 0 {
        return None;
    }
    if let Some(count) = rule.count
        && u64::try_from(k).ok()? >= count
    {
        k = i64::try_from(count - 1).ok()?;
    }
    rule.anchor
        .checked_add_signed(Duration::seconds(k.checked_mul(every)?))
}

/// Применяет границы узла для поиска назад: результат в [from, until).
fn bounded_prev(
    from: Option<ServerDateTime>,
    until: Option<ServerDateTime>,
    before: ServerDateTime,
    inner: impl FnOnce(ServerDateTime) -> Option<ServerDateTime>,
) -> Option<ServerDateTime> {
    let mut cursor = before;
    if let Some(until) = until
        && until < cursor
    {
        cursor = until;
    }
    let candidate = inner(cursor)?;
    if let Some(from) = from
        && candidate < from
    {
        return None;
    }
    Some(candidate)
}

impl RuleError {
    /// Код ошибки из протокола (см. §3.4 scheduler-package.md).
    pub fn code(&self) -> &'static str {
        match self {
            RuleError::InvalidInterval | RuleError::InvalidCount | RuleError::InvalidBounds => {
                "invalid_range"
            }
            RuleError::EmptyUnion => "invalid_syntax",
            RuleError::InvalidCronSyntax(_) => "invalid_syntax",
            RuleError::InvalidCronRange(_) => "invalid_range",
            RuleError::InvalidDaysSyntax(_) => "invalid_syntax",
            RuleError::InvalidDaysRange(_) => "invalid_range",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn dt(day: u32) -> ServerDateTime {
        NaiveDate::from_ymd_opt(2027, 1, day)
            .unwrap()
            .and_hms_opt(9, 0, 0)
            .unwrap()
    }

    #[test]
    fn interval_requires_positive_period() {
        let rule = IntervalRule {
            every_seconds: 0,
            anchor: dt(1),
            count: None,
            from: None,
            until: None,
        };
        assert_eq!(rule.validate(), Err(RuleError::InvalidInterval));
    }

    #[test]
    fn bounds_are_half_open() {
        let bounds = RuleBounds {
            from: Some(dt(1)),
            until: Some(dt(2)),
        };
        assert!(bounds.contains(dt(1)));
        assert!(!bounds.contains(dt(2)));
    }

    #[test]
    fn interval_next_respects_count_and_anchor() {
        let rule = Rule::Interval(IntervalRule {
            every_seconds: 3600,
            anchor: dt(1),
            count: Some(3),
            from: None,
            until: None,
        });
        // anchor, +1h, +2h — всего три штуки
        assert_eq!(rule.next_after(dt(1)), Some(dt(1) + Duration::hours(1)));
        assert_eq!(
            rule.next_after(dt(1) + Duration::hours(1)),
            Some(dt(1) + Duration::hours(2))
        );
        assert_eq!(rule.next_after(dt(1) + Duration::hours(2)), None);
        // до anchor — первое срабатывание само anchor
        assert_eq!(rule.next_after(dt(1) - Duration::hours(5)), Some(dt(1)));
    }

    #[test]
    fn union_takes_earliest_of_children() {
        let rule = Rule::Union(UnionRule {
            children: vec![
                Rule::Cron(CronRule {
                    expr: "0 7 * * *".to_owned(),
                    from: None,
                    until: None,
                }),
                Rule::Cron(CronRule {
                    expr: "0 10 * * *".to_owned(),
                    from: None,
                    until: None,
                }),
            ],
            from: None,
            until: None,
        });
        assert_eq!(rule.next_after(dt(1)), Some(dt(1) + Duration::hours(1))); // 10:00 того же дня
        // после 10:00 — уже ближайшее утро 07:00
        assert_eq!(
            rule.next_after(dt(1) + Duration::hours(1)),
            Some(dt(2) - Duration::hours(2))
        );
    }

    #[test]
    fn node_bounds_are_applied_inclusively_exclusively() {
        let rule = Rule::Cron(CronRule {
            expr: "0 7 * * *".to_owned(),
            from: Some(dt(3) - Duration::hours(2)),
            until: Some(dt(5) - Duration::hours(2)),
        });
        // from включительно: 3 января 07:00 попадает
        assert_eq!(rule.next_after(dt(1)), Some(dt(3) - Duration::hours(2)));
        // until не включительно: 5 января 07:00 уже отсекается
        assert_eq!(rule.next_after(dt(4) - Duration::hours(2)), None);
    }

    #[test]
    fn days_rule_works_through_protocol() {
        let rule = Rule::Days(DaysRule {
            days: vec!["2027-01-10..2027-01-12".to_owned()],
            times: vec!["09:00".to_owned()],
            from: None,
            until: None,
        });
        rule.validate().unwrap();
        assert_eq!(rule.next_after(dt(1)), Some(dt(10)));
        assert_eq!(rule.prev_before(dt(12)), Some(dt(11)));
        assert_eq!(rule.count_between(dt(10), dt(13), 100), Some(3));
        // до первого выбранного дня — ничего
        assert_eq!(rule.prev_before(dt(10)), None);
    }

    #[test]
    fn prev_before_respects_bounds_and_count() {
        let interval = Rule::Interval(IntervalRule {
            every_seconds: 3600,
            anchor: dt(1),
            count: Some(3),
            from: None,
            until: None,
        });
        assert_eq!(
            interval.prev_before(dt(1) + Duration::hours(3)),
            Some(dt(1) + Duration::hours(2))
        );
        assert_eq!(interval.prev_before(dt(1)), None);

        let bounded = Rule::Cron(CronRule {
            expr: "0 7 * * *".to_owned(),
            from: Some(dt(3) - Duration::hours(2)),
            until: Some(dt(5) - Duration::hours(2)),
        });
        // 5 января 07:00 отсечено (until не включительно)
        assert_eq!(bounded.prev_before(dt(6)), Some(dt(4) - Duration::hours(2)));
        // раньше from — ничего
        assert_eq!(bounded.prev_before(dt(3) - Duration::hours(2)), None);
    }

    #[test]
    fn count_between_can_hit_the_cap() {
        let rule = Rule::Cron(CronRule {
            expr: "0 7 * * *".to_owned(),
            from: None,
            until: None,
        });
        assert_eq!(rule.count_between(dt(1), dt(31), 100), Some(30));
        // cap меньше, чем срабатываний — результат неопределён
        assert_eq!(rule.count_between(dt(1), dt(31), 5), None);
    }

    #[test]
    fn occurrences_between_is_half_open_and_truncatable() {
        let rule = Rule::Cron(CronRule {
            expr: "0 7 * * *".to_owned(),
            from: None,
            until: None,
        });
        let from = dt(1) - Duration::hours(2); // 2027-01-01 07:00
        let to = dt(4) - Duration::hours(2); // 2027-01-04 07:00
        let (all, truncated) = rule.occurrences_between(from, to, 100);
        assert_eq!(all.len(), 3); // 1, 2, 3 января
        assert!(!truncated);
        // to не включительно
        assert_eq!(all.first().copied(), Some(from));
        assert!(all.iter().all(|value| *value < to));

        let (limited, truncated) = rule.occurrences_between(from, to, 2);
        assert_eq!(limited.len(), 2);
        assert!(truncated);
    }
}
