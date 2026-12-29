use crate::time::ServerDateTime;
use chrono::Duration;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Rule {
    Cron(CronRule),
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
    /// Валидация всего правила, включая вложенные узлы `union`.
    pub fn validate(&self) -> Result<(), RuleError> {
        match self {
            Rule::Cron(rule) => rule.validate(),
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
