use crate::time::ServerDateTime;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Rule {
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
            Rule::Interval(rule) => rule.validate(),
            Rule::Dates(rule) => rule.validate(),
            Rule::Union(rule) => {
                rule.validate()?;
                rule.children.iter().try_for_each(Rule::validate)
            }
        }
    }
}

impl RuleError {
    /// Код ошибки из протокола (см. §3.4 scheduler-package.md).
    pub fn code(&self) -> &'static str {
        match self {
            RuleError::InvalidInterval | RuleError::InvalidCount | RuleError::InvalidBounds => {
                "invalid_range"
            }
            RuleError::EmptyUnion => "invalid_syntax",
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
}
