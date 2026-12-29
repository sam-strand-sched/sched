use crate::protocol::IntervalRule;
use crate::time::ServerDateTime;
use chrono::Duration;
use serde::{Deserialize, Serialize};

/// Статус периодичности. `observed_fixed` не является доказательством
/// для бесконечного будущего: он описывает только проверенную выборку.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CadenceKind {
    Fixed { seconds: u64, source: FixedSource },
    Variable,
    Unknown { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FixedSource {
    RuleDefinition,
    ObservedSample,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CadenceAnalysis {
    pub cadence: CadenceKind,
    pub occurrences_checked: usize,
    pub deltas_seconds: Vec<u64>,
}

pub fn declared_interval(rule: &IntervalRule) -> CadenceAnalysis {
    CadenceAnalysis {
        cadence: CadenceKind::Fixed {
            seconds: rule.every_seconds,
            source: FixedSource::RuleDefinition,
        },
        occurrences_checked: 0,
        deltas_seconds: Vec::new(),
    }
}

/// Анализирует фактические соседние срабатывания.
/// Для вывода `fixed` по выборке нужны минимум три точки (два одинаковых шага).
/// Для доказательства фиксированности всего расписания нужен анализ самой
/// структуры правила, а не только конечной выборки.
pub fn analyze_occurrences(values: &[ServerDateTime]) -> CadenceAnalysis {
    if values.len() < 3 {
        return CadenceAnalysis {
            cadence: CadenceKind::Unknown {
                reason: "Для анализа нужны минимум три срабатывания".to_owned(),
            },
            occurrences_checked: values.len(),
            deltas_seconds: Vec::new(),
        };
    }

    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut deltas = Vec::with_capacity(sorted.len().saturating_sub(1));
    for pair in sorted.windows(2) {
        let delta = pair[1] - pair[0];
        let seconds = delta.num_seconds();
        if seconds <= 0 || delta != Duration::seconds(seconds) {
            return CadenceAnalysis {
                cadence: CadenceKind::Unknown {
                    reason: "Точность расписания должна быть не меньше одной секунды".to_owned(),
                },
                occurrences_checked: sorted.len(),
                deltas_seconds: deltas,
            };
        }
        deltas.push(seconds as u64);
    }

    let first = deltas[0];
    let is_fixed = deltas.iter().all(|delta| *delta == first);

    CadenceAnalysis {
        cadence: if is_fixed {
            CadenceKind::Fixed {
                seconds: first,
                source: FixedSource::ObservedSample,
            }
        } else {
            CadenceKind::Variable
        },
        occurrences_checked: sorted.len(),
        deltas_seconds: deltas,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn dt(day: u32, hour: u32) -> ServerDateTime {
        NaiveDate::from_ymd_opt(2027, 1, day)
            .unwrap()
            .and_hms_opt(hour, 0, 0)
            .unwrap()
    }

    #[test]
    fn declared_interval_is_always_fixed() {
        let rule = IntervalRule {
            every_seconds: 6 * 3600,
            anchor: dt(1, 0),
            count: None,
            from: None,
            until: None,
        };

        assert_eq!(
            declared_interval(&rule).cadence,
            CadenceKind::Fixed {
                seconds: 21600,
                source: FixedSource::RuleDefinition
            }
        );
    }

    #[test]
    fn daily_occurrences_have_fixed_sampled_cadence() {
        let result = analyze_occurrences(&[dt(1, 9), dt(2, 9), dt(3, 9)]);
        assert_eq!(
            result.cadence,
            CadenceKind::Fixed {
                seconds: 86400,
                source: FixedSource::ObservedSample
            }
        );
    }

    #[test]
    fn weekday_pattern_is_variable_across_weekend() {
        let result = analyze_occurrences(&[dt(1, 9), dt(2, 9), dt(5, 9)]);
        assert_eq!(result.cadence, CadenceKind::Variable);
        assert_eq!(result.deltas_seconds, vec![86400, 259200]);
    }

    #[test]
    fn two_points_are_not_enough_to_claim_fixed() {
        let result = analyze_occurrences(&[dt(1, 9), dt(2, 9)]);
        assert!(matches!(result.cadence, CadenceKind::Unknown { .. }));
    }
}
