> [!IMPORTANT]
> **Репозиторий не поддерживается (архив).**
>
> Эталоном протокола теперь служит не эта реализация, а спецификация
> [`sam-strand-sched/sched-spec`](https://github.com/sam-strand-sched/sched-spec)
> (протокол v1, 87 векторов, 2000 эталонных ответов).
>
> Живые реализации — нативные, без Rust и без wasm:
> [`sched-python`](https://github.com/sam-strand-sched/sched-python) (сервер/библиотека)
> и [`sched-ui`](https://github.com/sam-strand-sched/sched-ui) (браузер, `src/sched/core.js`).
>
> Этот репозиторий остаётся как исторический референс: именно им был
> сгенерирован `sched-spec/golden/cases.jsonl` (`crates/sched-core/examples/gen_golden.rs`,
> зерно `0x5EED_2027`), и как рабочий `schedd`/`wasm`-билд, если когда-нибудь
> понадобится Rust-демон.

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
    sched-wasm/             # WASM-сборка ядра для браузера (без биндингов)
  protocol/
    schedule.examples.json
    conformance/            # общие векторы для Rust, WASM и Python
  docs/
```

## Текущая степень готовности

Реализованы: типы протокола, серверная временная координата, `cron` (5 полей,
списки/диапазоны/шаги/имена, `*/N`, OR для дня месяца и дня недели),
`days` (выбранные дни × времена суток), `interval`, `dates`, `union`,
`from`/`until`, валидация, `next_after`, `prev_before`, `occurrences_between`,
`count_between`, анализ периодичности, файловое состояние (переживает
перезапуск), JSON-протокол `schedd ipc` и аналитические операции в нём.

Реализован WASM-ABI (`crates/sched-wasm`, без `wasm-bindgen`), а Vue-интерфейс
живёт отдельным репозиторием
[`sam-strand-sched/sched-ui`](https://github.com/sam-strand-sched/sched-ui).

Пока не реализованы: `rrule`, производственный календарь, runtime (история
запусков, ретраи, lease), HTTP API. См. `docs/distribution.md`.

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

Питоновский клиент живёт отдельным репозиторием:
[`sam-strand-sched/sched-python`](https://github.com/sam-strand-sched/sched-python)
(модуль `sched`: `plan` → `await next`, аналитика `validate`/`between`/`prev`/
`count`/`analyze`, `days`-правила, только стандартная библиотека).

Бинарник для него собирается здесь:

```bash
cargo build --release -p sched-cli       # target/release/schedd
```

## Тесты

```bash
cargo test --workspace          # юнит-тесты, conformance-векторы, инварианты, IPC
cargo clippy --workspace --all-targets -- -D warnings

# те же векторы через wasm-сборку (нужен node)
cargo build --profile wasm -p sched-wasm --target wasm32-unknown-unknown
node crates/sched-wasm/tests/conformance.mjs
```

Четыре слоя проверок:

| Слой | Где | Что ловит |
| --- | --- | --- |
| юнит-тесты | `crates/*/src` | разбор cron/days/interval, границы, cadence |
| conformance-векторы | `protocol/conformance/*.json` | одинаковое поведение Rust, WASM и Python на 87 сценариях |
| инварианты на случайных правилах | `crates/sched-core/tests/invariants.rs` | монотонность `next`, `between` = итерация `next`, `count` и лимит, `prev`/`next`, `union` = минимум детей, границы `from`/`until`, сетка `interval` |
| IPC-сценарии | `crates/sched-cli/tests/ipc.rs` | план/список/отмена, переживание перезапуска, сдвиг контрольной точки, `already_waiting`, отмена во время ожидания, `misfire` `skip`/`run_once`/`run_all` |

Формат вектора: `{name, now?, request:{op,...}, expect:{ok, result? | error_codes? | error?}}`
(подробности — в шапке `crates/sched-core/tests/conformance.rs`).
`"core_only": true` помечает вектор про ядро без часов: его прогоняют Rust и
WASM, а IPC-клиент всегда подставляет своё «сейчас» и такой вектор пропускает.
Новый сценарий достаточно дописать в JSON — его подхватят все три раннера.

Случайные правила детерминированы (LCG с фиксированным зерном), так что
падение воспроизводится один в один.

## Размер wasm

Профиль `wasm` в `Cargo.toml` минимизирует размер (`opt-level = "z"`, LTO,
`panic = "abort"`, `strip`). Сборка: `cargo build --profile wasm -p sched-wasm
--target wasm32-unknown-unknown` → `target/wasm32-unknown-unknown/wasm/sched_wasm.wasm`.

| Вариант | Файл | gzip |
| --- | --- | --- |
| `--release` | 409 616 Б | 135 072 Б |
| профиль `wasm` | 205 914 Б | 78 661 Б |
| профиль `wasm` + `wasm-opt -Oz` | 180 253 Б | 75 815 Б |

`wasm-opt` (пакет `binaryen`) использует `sched-ui/scripts/build-wasm.sh`, если
он есть в `PATH`: `npm i -g --prefix ~/.local binaryen`.

## CI и релизы

- `.github/workflows/ci.yml` — fmt, clippy, `cargo test`, wasm-сборка +
  прогон conformance-векторов через node, сборка docker-образа на каждый push/PR.
- `.github/workflows/release.yml` — на тег `v*`: бинарники `schedd` под
  linux (musl x64/arm64), macOS (x64/arm64), Windows; GitHub Release с
  `SHA256SUMS.txt`; образ в `ghcr.io/sam-strand-sched/schedd`.

Релиз: `git tag v0.1.0 && git push origin v0.1.0`.
