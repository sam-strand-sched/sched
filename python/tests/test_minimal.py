"""Тесты минимального сценария: plan -> await next, переживание перезапуска."""

import asyncio
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "python"))

import sched  # noqa: E402
from sched import SchedError  # noqa: E402


def find_binary() -> str:
    for profile in ("debug", "release"):
        candidate = REPO / "target" / profile / "schedd"
        if candidate.exists():
            return str(candidate)
    raise RuntimeError("сначала соберите: cargo build -p sched-cli")


BINARY = find_binary()


class MinimalTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.state = str(Path(self.tmp.name) / "state.json")
        sched.configure(state_path=self.state, binary=BINARY)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_plan_len_cancel(self) -> None:
        self.assertEqual(sched.len(), 0)
        schedule_id = sched.plan(
            '{"kind": "cron", "expr": "0 7 * * *", "from": "2027-01-05T00:00:00"}'
        )
        self.assertEqual(schedule_id, "sched_0001")
        self.assertEqual(sched.len(), 1)
        self.assertEqual(sched.next_at(schedule_id), "2027-01-05T07:00:00")
        self.assertTrue(sched.cancel(schedule_id))
        self.assertEqual(sched.len(), 0)

    def test_bad_rule_is_rejected(self) -> None:
        with self.assertRaises(SchedError) as ctx:
            sched.plan({"kind": "cron", "expr": "0 9 * * * *"})  # 6 полей — ошибка
        self.assertEqual(ctx.exception.code, "invalid_syntax")

    def test_next_waits_and_advances(self) -> None:
        schedule_id = sched.plan(
            {"kind": "interval", "every_seconds": 1, "anchor": "2020-01-01T00:00:00"}
        )
        first = asyncio.run(sched.next(schedule_id))
        second = asyncio.run(sched.next(schedule_id))
        self.assertLess(first.planned_at, second.planned_at)

    def test_state_survives_restart(self) -> None:
        """Два отдельных процесса питона: второй продолжает отсчёт с того же места."""
        script = textwrap.dedent(
            """
            import asyncio
            import json
            import sys

            sys.path.insert(0, sys.argv[1])
            import sched

            async def main() -> None:
                if not sched.len():
                    sid = sched.plan(
                        {"kind": "interval", "every_seconds": 1, "anchor": "2020-01-01T00:00:00"}
                    )
                else:
                    sid = sched.list()[0]["id"]
                occ = await sched.next(sid)
                print(json.dumps({"len": sched.len(), "planned_at": occ.planned_at}))

            asyncio.run(main())
            """
        )
        script_path = Path(self.tmp.name) / "child.py"
        script_path.write_text(script, encoding="utf-8")

        env = {
            **os.environ,
            "SCHED_STATE": self.state,
            "SCHEDD_BIN": BINARY,
            "PYTHONPATH": str(REPO / "python"),
        }

        first = self._run_child(script_path, env)
        second = self._run_child(script_path, env)

        # план не задвоился, отсчёт продолжился
        self.assertEqual(first["len"], 1)
        self.assertEqual(second["len"], 1)
        self.assertLess(first["planned_at"], second["planned_at"])

    def _run_child(self, script_path: Path, env: dict[str, str]) -> dict:
        result = subprocess.run(
            [sys.executable, str(script_path), str(REPO / "python")],
            capture_output=True,
            text=True,
            env=env,
            timeout=30,
        )
        if result.returncode != 0:
            self.fail(f"child failed:\n{result.stdout}\n{result.stderr}")
        lines = [line for line in result.stdout.strip().splitlines() if line.strip()]
        return json.loads(lines[-1])


if __name__ == "__main__":
    unittest.main(verbosity=2)
