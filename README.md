# Scheduler — черновик архитектуры и ядра

Начальный Rust workspace для переиспользуемого планировщика.

## Принципы

- `sched-core` отвечает только за семантику расписаний и вычисление срабатываний.
- Runtime, хранилище, API и UI остаются отдельными слоями.
- Все даты расписаний — naive `LocalDateTime`, трактуемые как серверное время.
- Временная зона задаётся конфигурацией экземпляра, по умолчанию `Europe/Moscow`.
- В расписаниях нет `timezone`, `offset` и пользовательской TZ.
- DST не поддерживается. Временная модель предполагает непрерывную серверную календарную шкалу без сезонного перевода часов.
- Границы `from` включительные, `until` исключительные.
- Точность срабатываний — секунда.

## Фиксированный интервал

Периодичность — вычисляемая характеристика, а не самостоятельный вид расписания.

`interval` гарантирует фиксированный интервал самим определением правила.
Для остальных правил анализ конечной выборки может показать только `observed_sample`,
но не доказывает, что весь бесконечный ряд будет иметь тот же шаг.

Возможные состояния:

- `fixed`: известен постоянный интервал в секундах;
- `variable`: в проверенной последовательности есть разные интервалы;
- `unknown`: данных недостаточно или свойство не удалось установить.

Пример:

```json
{
  "cadence": {
    "kind": "fixed",
    "seconds": 21600,
    "source": "rule_definition"
  }
}
```

Шесть часов — это 21 600 секунд. Часы/минуты/секунды являются только UI-представлением
канонического значения в секундах.

## Структура

```text
scheduler/
  Cargo.toml
  crates/
    sched-core/
      src/
        lib.rs
        time.rs
        protocol.rs
        cron.rs
        cadence.rs
    sched-store/            # состояние на диске (файл JSON)
    sched-cli/              # бинарник schedd: validate / ipc / run
  python/                   # модуль `sched` для Python (только stdlib)
  protocol/
    schedule.examples.json
  docs/
```

## Текущая степень готовности

Реализованы: типы протокола, серверная временная координата, `cron` (5 полей,
списки/диапазоны/шаги/имена, `*/N`, OR для дня месяца и дня недели),
`interval`, `dates`, `union`, `from`/`until`, валидация, `next_after`,
`occurrences_between`, анализ периодичности, файловое состояние (переживает
перезапуск) и питоновский модуль `sched`.

Пока не реализованы: `rrule`, производственный календарь, `prev`, runtime
(история запусков, ретраи, lease), HTTP API, WASM и Vue-интерфейс.
См. `docs/distribution.md` и `docs/python.md`.

## CLI и Docker

```bash
cargo run -p sched-cli -- version
cargo run -p sched-cli -- validate protocol/schedule.examples.json

docker compose up --build                            # schedd (заглушка рантайма)
docker compose --profile db up -d                    # + PostgreSQL
docker compose --profile db --profile tools up -d    # + Adminer на :8080
```

`docker compose` читает `.env` (см. `.env.example`); если файла нет — берёт
значения по умолчанию.

## Python

```python
import asyncio
import sched

async def main():
    if not sched.len():
        schedule_id = sched.plan('''{
          "kind": "cron", "expr": "0 7 * * *",
          "from": "2027-01-05T00:00:00"
        }''')
    while True:
        print(await sched.next(schedule_id))

asyncio.run(main())
```

```bash
cargo build -p sched-cli                 # собрать schedd
python3 python/tests/test_minimal.py     # сценарии, включая перезапуск
PYTHONPATH=python python3 python/examples/minimal.py
```

Подробности, семантика перезапуска и `misfire` — в `docs/python.md`.
Внешних питоновских зависимостей нет; в PyPI ничего не публикуется.

## CI и релизы

- `.github/workflows/ci.yml` — fmt, clippy, тесты, сборка `sched-core` под
  `wasm32`, сборка docker-образа на каждый push/PR.
- `.github/workflows/release.yml` — на тег `v*`: бинарники `schedd` под
  linux (musl x64/arm64), macOS (x64/arm64), Windows; GitHub Release с
  `SHA256SUMS.txt`; образ в `ghcr.io/sam-strand-sched/schedd`.

Релиз: `git tag v0.1.0 && git push origin v0.1.0`.
