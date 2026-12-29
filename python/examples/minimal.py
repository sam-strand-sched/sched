"""Минимальный сценарий: план один раз, дальше — только `await next`."""

import asyncio

import sched


async def main() -> None:
    if not sched.len():
        schedule_id = sched.plan(
            """
            {
              "kind": "cron",
              "expr": "0 7 * * *",
              "from": "2027-01-05T00:00:00"
            }
            """
        )
        print("план добавлен:", schedule_id)
    else:
        schedule_id = sched.list()[0]["id"]
        print("план уже есть (пережил перезапуск):", schedule_id)

    print("ближайшее срабатывание:", sched.next_at(schedule_id))

    while True:
        try:
            message = await sched.next(schedule_id)
            print(message)
        except asyncio.CancelledError:
            raise


if __name__ == "__main__":
    asyncio.run(main())
