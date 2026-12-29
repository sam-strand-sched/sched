# Python-модуль `sched`: минимальный сценарий

Цель: в питоновском коде написать «поставь план» и «дай следующее срабатывание»,
а всё остальное (разбор cron, отсчёт, сохранение прогресса) делает движок.

```python
import asyncio
import sched

async def main():
    if not sched.len():
        schedule_id = sched.plan('''
        {
          "kind": "cron",
          "expr": "0 7 * * *",
          "from": "2027-01-05T00:00:00"
        }''')
    while True:
        try:
            message = await sched.next(schedule_id)
            print(message)
        except asyncio.CancelledError:
            raise

asyncio.run(main())
```

Перезапуск скрипта ничего не ломает: `sched.len()` вернёт `1`, `plan` не
создастся заново, а `await sched.next(id)` продолжит отсчёт с того места, где
остановились (последнее выданное срабатывание хранится в файле состояния).

---

## 1. Как это устроено

```
python/sched/          тонкий модуль на стандартной библиотеке (asyncio, json, subprocess)
        │  JSON-строки через stdin/stdout
        ▼
schedd ipc             бинарник: cron, next, состояние на диске (crates/sched-cli + sched-core + sched-store)
```

- Внешних питоновских зависимостей **нет** — ни `croniter`, ни `APScheduler`.
- Бинарник `schedd` — один файл; его ищет `SCHEDD_BIN`, `PATH` или
  `target/{release,debug}/schedd` рядом с репозиторием.
- Состояние — JSON-файл (`$SCHED_STATE`, иначе
  `$XDG_STATE_HOME/sched/state.json` или `~/.local/state/sched/state.json`).
- Никаких публикаций в PyPI: модуль лежит в репозитории, подключается как
  `PYTHONPATH=python` или `pip install -e ./python` (локально).

---

## 2. API

| Функция | Что делает |
|---|---|
| `sched.plan(rule, *, misfire="skip", name=None) -> str` | добавить расписание, вернуть `id` (`rule` — JSON-строка или словарь) |
| `sched.len() -> int` | сколько расписаний в состоянии |
| `sched.list() -> list[dict]` | все расписания: `id`, `rule`, `misfire`, `checkpoint`, `next_at`, `created_at` |
| `sched.get(id) -> dict` | одно расписание |
| `sched.cancel(id) -> bool` | удалить расписание |
| `sched.next_at(id) -> str \| None` | ближайшее срабатывание **без ожидания** |
| `await sched.next(id) -> Occurrence` | ждать ближайшее срабатывание и вернуть его |
| `sched.configure(state_path=..., binary=...)` | переопределить файл состояния / путь к `schedd` |

`Occurrence`: `schedule_id`, `planned_at` (`YYYY-MM-DDTHH:MM:SS`, серверное
локальное время), `missed` (`True`, если это догоняющее срабатывание).
`str(occurrence)` → `planned_at`.

Ошибки — `sched.SchedError` с полем `code` (`invalid_syntax`, `invalid_range`,
`unsupported_kind`, `not_found`, `exhausted`, `already_waiting`, `ipc_broken`, …).

---

## 3. Семантика ожидания и перезапуска

- Контрольная точка (`checkpoint`) — последнее **выданное** срабатывание.
  Она пишется на диск до ответа, поэтому после перезапуска отсчёт продолжается
  со следующего момента. Доставка при этом — **at-most-once**: если процесс
  упал, не успев обработать выданное срабатывание, оно не повторится.
  Для at-least-once нужен явный `ack`/обработчик — это следующий слой.
- Пока ждём срабатывание, остальные вызовы (`len`, `list`, `plan`) не
  блокируются: `next` выполняется в отдельном потоке демона.
- На одно расписание — один ожидающий; второй одновременный `next(id)`
  получит `already_waiting`.
- `cancel(id)` во время ожидания разбудит `next` ошибкой `not_found`.
- Если у расписания срабатывания кончились (`dates`, `count`) — `exhausted`.

### Пропущенные срабатывания (`misfire`)

| Значение | Поведение после простоя |
|---|---|
| `skip` (по умолчанию) | пропущенное не выдаётся; отсчёт продолжается с ближайшего будущего |
| `run_once` | выдаётся одно пропущенное (с `missed=True`), затем снова по расписанию |
| `run_all` | выдаются все пропущенные по очереди |

---

## 4. Что поддерживается в правилах сейчас

| `kind` | Статус |
|---|---|
| `cron` | ✅ 5 полей: `*`, списки, диапазоны, шаги, имена месяцев/дней; `0`/`7` = вс; OR для дня месяца и дня недели; `from`/`until` |
| `interval` | ✅ `every_seconds`, `anchor`, `count`, `from`/`until` |
| `dates` | ✅ список `at`, `from`/`until` |
| `union` | ✅ объединение детей |
| `rrule` | ❌ пока нет |
| `calendar` | ❌ пока нет |

Время — серверное локальное (naive), DST не поддерживается: одна непрерывная
шкала, без tzdata и без отдельного пояса в документе расписания.

---

## 5. Ограничения текущего среза

- Один активный потребитель на файл состояния (блокировки нет).
- Нет истории запусков, ретраев, lease, параллельных исполнителей.
- `prev`/`between` и `analyze` в питоновский API ещё не выведены (в ядре
  `next_after`/`occurrences_between` уже есть).
- Демон поднимается по факту (при первом вызове) и живёт, пока жив скрипт.

## 6. Проверка

```bash
cargo build -p sched-cli                 # собрать schedd
python3 python/tests/test_minimal.py     # 4 сценария, включая перезапуск
PYTHONPATH=python python3 python/examples/minimal.py
```
