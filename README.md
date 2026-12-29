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
        cadence.rs
  protocol/
    schedule.examples.json
```

## Текущая степень готовности

Реализованы типы начального протокола, серверная временная координата,
проверка интервалов и границ, анализ периодичности и тесты.

Пока не реализованы: cron/RRULE, производственный календарь, `next`/`between`,
runtime, persistent store, Python binding и Vue UI. Это следующий слой разработки,
а не имитация готовой функциональности.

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

## CI и релизы

- `.github/workflows/ci.yml` — fmt, clippy, тесты, сборка `sched-core` под
  `wasm32`, сборка docker-образа на каждый push/PR.
- `.github/workflows/release.yml` — на тег `v*`: бинарники `schedd` под
  linux (musl x64/arm64), macOS (x64/arm64), Windows; GitHub Release с
  `SHA256SUMS.txt`; образ в `ghcr.io/sam-strand-sched/schedd`.

Релиз: `git tag v0.1.0 && git push origin v0.1.0`.
