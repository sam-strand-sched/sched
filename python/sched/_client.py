"""Связь с бинарником `schedd ipc` (построчный JSON через stdin/stdout).

Только стандартная библиотека: ни одного внешнего пакета.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import threading
from dataclasses import dataclass
from pathlib import Path
from typing import Any


class SchedError(RuntimeError):
    """Ошибка планировщика или связи с ним."""

    def __init__(self, code: str, message: str = "") -> None:
        super().__init__(f"{code}: {message}" if message else code)
        self.code = code
        self.message = message


@dataclass
class Occurrence:
    """Одно срабатывание расписания."""

    schedule_id: str
    # локальное серверное время, формат YYYY-MM-DDTHH:MM:SS
    planned_at: str
    missed: bool = False

    def __str__(self) -> str:
        return self.planned_at

    def __repr__(self) -> str:
        return (
            f"Occurrence(schedule_id={self.schedule_id!r}, "
            f"planned_at={self.planned_at!r}, missed={self.missed!r})"
        )


def default_state_path() -> str:
    env = os.environ.get("SCHED_STATE")
    if env:
        return env
    base = os.environ.get("XDG_STATE_HOME") or os.path.expanduser("~/.local/state")
    return os.path.join(base, "sched", "state.json")


def find_binary() -> str:
    """Ищет бинарник schedd: переменная SCHEDD_BIN, PATH, target/{release,debug}."""
    env = os.environ.get("SCHEDD_BIN")
    if env:
        return env
    found = shutil.which("schedd")
    if found:
        return found
    here = Path(__file__).resolve()
    for parent in here.parents:
        for profile in ("release", "debug"):
            candidate = parent / "target" / profile / "schedd"
            if candidate.exists():
                return str(candidate)
    raise SchedError(
        "binary_not_found",
        "schedd не найден: соберите `cargo build -p sched-cli` или задайте SCHEDD_BIN",
    )


class _Client:
    """Одно соединение с `schedd ipc`; запросы можно делать из разных потоков."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._write_lock = threading.Lock()
        self._proc: subprocess.Popen[str] | None = None
        self._pending: dict[int, dict[str, Any]] = {}
        self._seq = 0
        self._state_path: str | None = None
        self._binary: str | None = None

    def configure(self, *, state_path: str | None = None, binary: str | None = None) -> None:
        with self._lock:
            if state_path is not None and state_path != self._state_path:
                self._state_path = state_path
                self._reset_locked()
            if binary is not None:
                self._binary = binary

    def _reset_locked(self) -> None:
        proc, self._proc = self._proc, None
        if proc is not None:
            try:
                proc.terminate()
            except OSError:
                pass

    def close(self) -> None:
        """Закрывает соединение с schedd (вызывается и на выходе из интерпретатора)."""
        with self._lock:
            proc, self._proc = self._proc, None
        if proc is None:
            return
        try:
            if proc.stdin is not None:
                proc.stdin.close()  # schedd сам завершится на EOF
        except OSError:
            pass
        try:
            proc.wait(timeout=2)
        except Exception:  # noqa: BLE001 - таймаут или уже завершён
            try:
                proc.terminate()
            except OSError:
                pass

    def _ensure_locked(self) -> subprocess.Popen[str]:
        if self._proc is not None and self._proc.poll() is None:
            return self._proc
        binary = self._binary or find_binary()
        state = self._state_path or default_state_path()
        proc = subprocess.Popen(
            [binary, "ipc", "--state", state],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self._proc = proc
        threading.Thread(target=self._read_loop, args=(proc,), daemon=True).start()
        return proc

    def _read_loop(self, proc: subprocess.Popen[str]) -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            line = line.strip()
            if not line:
                continue
            try:
                message = json.loads(line)
            except json.JSONDecodeError:
                continue
            slot = self._pending.pop(message.get("id"), None)
            if slot is not None and slot["proc"] is proc:
                slot["response"] = message
                slot["event"].set()

        # Процесс завершился — будим только тех, кто ждал ответа именно от него
        with self._lock:
            if self._proc is proc:
                self._proc = None
            for request_id in list(self._pending):
                slot = self._pending[request_id]
                if slot["proc"] is not proc:
                    continue
                self._pending.pop(request_id)
                slot["response"] = {
                    "ok": False,
                    "error": {"code": "ipc_broken", "message": "schedd завершился"},
                }
                slot["event"].set()

    def call(self, op: str, **args: Any) -> dict[str, Any]:
        with self._lock:
            proc = self._ensure_locked()
            self._seq += 1
            request_id = self._seq
            slot: dict[str, Any] = {
                "event": threading.Event(),
                "response": None,
                "proc": proc,
            }
            self._pending[request_id] = slot

        payload = {"id": request_id, "op": op, **args}
        try:
            assert proc.stdin is not None
            with self._write_lock:
                proc.stdin.write(json.dumps(payload) + "\n")
                proc.stdin.flush()
        except (OSError, ValueError) as exc:
            with self._lock:
                self._pending.pop(request_id, None)
            raise SchedError("ipc_broken", str(exc)) from exc

        slot["event"].wait()
        response = slot["response"]
        if response is None:
            raise SchedError("ipc_broken", "нет ответа от schedd")
        if not response.get("ok"):
            error = response.get("error") or {}
            raise SchedError(error.get("code", "error"), error.get("message", ""))
        return response.get("result") or {}
