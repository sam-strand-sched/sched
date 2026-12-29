//! Минимальное хранилище расписаний: один JSON-файл, атомарная запись
//! (пишем во временный файл и переименовываем).
//!
//! Задача этого слоя — переживать перезапуск: расписание и его контрольная
//! точка (`checkpoint` — последнее выданное срабатывание) лежат на диске.
//! Позже за тем же интерфейсом появятся встроенная БД и PostgreSQL.

use chrono::NaiveDateTime;
use sched_core::Rule;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Что делать с пропущенными срабатываниями (см. scheduler-package.md, §5.2).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MisfirePolicy {
    /// Пропущенные не выполнять: продолжаем отсчёт с текущего момента.
    #[default]
    Skip,
    /// Выдать одно пропущенное срабатывание (догоняющее), затем снова по расписанию.
    RunOnce,
    /// Выдать все пропущенные по очереди.
    RunAll,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub rule: Rule,
    #[serde(default)]
    pub misfire: MisfirePolicy,
    /// Последнее выданное срабатывание; `None` — ещё ничего не выдавали.
    #[serde(default)]
    pub checkpoint: Option<NaiveDateTime>,
    pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub schedules: Vec<Schedule>,
}

pub struct Store {
    path: PathBuf,
    state: State,
}

impl Store {
    /// Открывает файл состояния; если файла нет — начинает с пустого состояния.
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let state = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(std::io::Error::other)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(err) => return Err(err),
        };
        Ok(Self { path, state })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Атомарная запись: временный файл + rename.
    pub fn save(&self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&self.state).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.state.schedules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.state.schedules.is_empty()
    }

    pub fn list(&self) -> &[Schedule] {
        &self.state.schedules
    }

    pub fn get(&self, id: &str) -> Option<&Schedule> {
        self.state.schedules.iter().find(|item| item.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Schedule> {
        self.state.schedules.iter_mut().find(|item| item.id == id)
    }

    /// Добавляет расписание и возвращает его.
    pub fn plan(
        &mut self,
        rule: Rule,
        name: Option<String>,
        misfire: MisfirePolicy,
        now: NaiveDateTime,
    ) -> &Schedule {
        self.state.seq += 1;
        let id = format!("sched_{:04}", self.state.seq);
        self.state.schedules.push(Schedule {
            id,
            name,
            rule,
            misfire,
            checkpoint: None,
            created_at: now,
        });
        self.state.schedules.last().expect("только что добавлено")
    }

    /// Удаляет расписание. `true`, если оно было.
    pub fn cancel(&mut self, id: &str) -> bool {
        let before = self.state.schedules.len();
        self.state.schedules.retain(|item| item.id != id);
        self.state.schedules.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use sched_core::CronRule;

    fn dt(day: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2027, 1, day)
            .unwrap()
            .and_hms_opt(7, 0, 0)
            .unwrap()
    }

    fn rule() -> Rule {
        Rule::Cron(CronRule {
            expr: "0 7 * * *".to_owned(),
            from: None,
            until: None,
        })
    }

    #[test]
    fn plan_cancel_and_ids() {
        let dir = std::env::temp_dir().join(format!("sched-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("state.json");

        let mut store = Store::open(&path).unwrap();
        assert!(store.is_empty());
        let first = store
            .plan(rule(), None, MisfirePolicy::Skip, dt(1))
            .id
            .clone();
        assert_eq!(first, "sched_0001");
        let second = store
            .plan(
                rule(),
                Some("daily".to_owned()),
                MisfirePolicy::RunOnce,
                dt(1),
            )
            .id
            .clone();
        assert_eq!(second, "sched_0002");
        assert_eq!(store.len(), 2);
        store.save().unwrap();

        // Перезапуск: состояние читается с диска
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.len(), 2);
        assert_eq!(
            store.get("sched_0002").unwrap().misfire,
            MisfirePolicy::RunOnce
        );
        assert!(store.cancel("sched_0001"));
        assert!(!store.cancel("sched_0001"));
        assert_eq!(store.len(), 1);
        // новые id не переиспользуются
        let third = store
            .plan(rule(), None, MisfirePolicy::Skip, dt(1))
            .id
            .clone();
        assert_eq!(third, "sched_0003");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
