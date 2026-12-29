use chrono::{Duration, NaiveDateTime};
use serde::{Deserialize, Serialize};

/// Внутренняя временная координата приложения.
/// Значение всегда трактуется как локальное серверное время без offset и TZ.
pub type ServerDateTime = NaiveDateTime;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TimeModel {
    /// Единственная зона окружения сервера. Не является полем расписания.
    pub server_timezone: String,
    /// В черновике сезонный перевод времени не поддерживается.
    pub dst: DstPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DstPolicy {
    Disabled,
}

impl Default for TimeModel {
    fn default() -> Self {
        Self {
            server_timezone: "Europe/Moscow".to_owned(),
            dst: DstPolicy::Disabled,
        }
    }
}

pub fn add_seconds(value: ServerDateTime, seconds: u64) -> Option<ServerDateTime> {
    let seconds = i64::try_from(seconds).ok()?;
    value.checked_add_signed(Duration::seconds(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn server_time_is_naive_and_adds_elapsed_seconds() {
        let start = NaiveDate::from_ymd_opt(2027, 1, 1)
            .unwrap()
            .and_hms_opt(9, 0, 0)
            .unwrap();

        assert_eq!(
            add_seconds(start, 6 * 3600).unwrap().to_string(),
            "2027-01-01 15:00:00"
        );
    }
}
