"""Планировщик `sched`: `plan(rule)` → `await next(id)`.

Минимальный сценарий:

    import asyncio
    import sched

    async def main():
        if not sched.len():
            schedule_id = sched.plan(\'''
            {
              "kind": "cron",
              "expr": "0 7 * * *",
              "from": "2027-01-05T00:00:00"
            }
            \''')
        while True:
            print(await sched.next(schedule_id))

    asyncio.run(main())

Состояние (расписания и контрольные точки) хранится в файле, поэтому
перезапуск скрипта продолжает отсчёт с того же места.
"""

from __future__ import annotations

import asyncio
import atexit
import json
from typing import Any

from ._client import Occurrence, SchedError, _Client

__all__ = [
    "Occurrence",
    "SchedError",
    "cancel",
    "configure",
    "get",
    "len",
    "list",
    "next",
    "next_at",
    "plan",
]

_client = _Client()
atexit.register(_client.close)


def configure(*, state_path: str | None = None, binary: str | None = None) -> None:
    """Задать файл состояния и/или путь к бинарнику schedd."""
    _client.configure(state_path=state_path, binary=binary)


def plan(rule: str | dict[str, Any], *, misfire: str = "skip", name: str | None = None) -> str:
    """Добавить расписание и вернуть его id.

    `rule` — документ расписания (JSON-строка или словарь).
    `misfire` — что делать с пропущенными срабатываниями:
      "skip" (по умолчанию) — пропустить и продолжить отсчёт,
      "run_once" — выдать одно пропущенное,
      "run_all"  — выдать все пропущенные по очереди.
    """
    if isinstance(rule, str):
        try:
            rule = json.loads(rule)
        except json.JSONDecodeError as exc:
            raise SchedError("invalid_syntax", f"bad rule json: {exc}") from exc

    args: dict[str, Any] = {"rule": rule, "misfire": misfire}
    if name is not None:
        args["name"] = name
    return str(_client.call("plan", **args)["id"])


def len() -> int:  # noqa: A001 - имя задано сценарием использования
    """Сколько расписаний в состоянии."""
    return int(_client.call("len")["len"])


def list() -> list[dict[str, Any]]:  # noqa: A001
    """Список расписаний с их контрольными точками и ближайшим срабатыванием."""
    return [item for item in _client.call("list")["items"]]


def get(schedule_id: str) -> dict[str, Any]:
    """Одно расписание по id."""
    return _client.call("get", schedule_id=schedule_id)


def cancel(schedule_id: str) -> bool:
    """Удалить расписание. `True`, если оно было."""
    return bool(_client.call("cancel", schedule_id=schedule_id)["removed"])


def next_at(schedule_id: str) -> str | None:
    """Ближайшее срабатывание без ожидания (`YYYY-MM-DDTHH:MM:SS` или None)."""
    return _client.call("next_at", schedule_id=schedule_id)["occurrence"]


async def next(schedule_id: str) -> Occurrence:  # noqa: A001
    """Дождаться ближайшего срабатывания и вернуть его."""
    result = await asyncio.to_thread(_client.call, "next", schedule_id=schedule_id)
    return Occurrence(
        schedule_id=str(result["schedule_id"]),
        planned_at=str(result["planned_at"]),
        missed=bool(result.get("missed", False)),
    )
