"""One heavy game at a time on this PC, across projects: Overwatch and the user's own games.

Two games at once used up the PC's memory and VRAM and took the agents' harness down (2026-12-22). Every
launcher holds byte 0 of `~/.gpu-game.lock` from before the launch until its game has exited (Windows drops the
lock when the holder dies), and then checks that no other project's game runs, for games started by hand, and
that MIN_FREE GB of memory are left: running out crashed the harness again the same day.
`~/.gpu-game.json` says who holds it, for messages only. The other games are listed in `~/.gpu-games.json`, not
here: `{"game.exe": ""}`, or `{"game.exe": "part of its path"}` for a name that other programs use too.

    python tools/gpugame.py    # what holds the lock and which other games run
"""

from __future__ import annotations

import ctypes
import json
import msvcrt
import os
import time
from ctypes import wintypes
from pathlib import Path

LOCK = Path(os.environ.get("GPU_GAME_LOCK", Path.home() / ".gpu-game.lock"))
INFO = LOCK.with_suffix(".json")
POLL = 5.0
# The game commits up to 3.5 GB and its server about 1 GB; the rest is for what other programs start meanwhile.
MIN_FREE = float(os.environ.get("GPU_GAME_MIN_FREE", 10))

GAMES = Path(os.environ.get("GPU_GAMES", Path.home() / ".gpu-games.json"))


def _listed_games() -> dict[str, str]:
    """The other projects' games: executable name -> a part its path must contain. Empty without the file."""
    if not GAMES.exists():
        return {}
    return {name.lower(): part.lower() for name, part in json.loads(GAMES.read_text("utf-8")).items()}


def is_other_game(path: str, games: dict[str, str] | None = None) -> bool:
    """Whether this executable is another project's game."""
    path = path.lower()
    part = (_listed_games() if games is None else games).get(path.replace("/", "\\").rsplit("\\", 1)[-1])
    return part is not None and part in path


def free_memory() -> float:
    """The memory (RAM and page file) that programs can still commit, in GB: at 0 every allocation fails."""
    class Status(ctypes.Structure):
        _fields_ = [("length", wintypes.DWORD), ("load", wintypes.DWORD)] + [
            (name, ctypes.c_ulonglong) for name in ("ram", "ram_free", "commit", "commit_free", "virtual",
                                                    "virtual_free", "extended_free")]
    status = Status(length=ctypes.sizeof(Status))
    if not ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
        raise ctypes.WinError()
    return status.commit_free / 2**30


def _process_paths() -> list[tuple[int, str]]:
    """The process id and executable path of every process this user can query."""
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel32.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR,
                                                    ctypes.POINTER(wintypes.DWORD)]
    pids, used = (wintypes.DWORD * 16384)(), wintypes.DWORD()
    if not kernel32.K32EnumProcesses(pids, ctypes.sizeof(pids), ctypes.byref(used)):
        raise ctypes.WinError(ctypes.get_last_error())
    found = []
    for pid in pids[:used.value // ctypes.sizeof(wintypes.DWORD)]:
        handle = kernel32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not handle:
            continue
        path, size = ctypes.create_unicode_buffer(32768), wintypes.DWORD(32768)
        if kernel32.QueryFullProcessImageNameW(handle, 0, path, ctypes.byref(size)):
            found.append((pid, path.value))
        kernel32.CloseHandle(handle)
    return found


def other_games() -> list[str]:
    """The other projects' games that run now, as `name (pid)`."""
    games = _listed_games()
    return [f"{Path(path).name} ({pid})" for pid, path in _process_paths() if is_other_game(path, games)]


class GpuGameLock:
    """The shared lock, held while this process's game runs."""

    def __init__(self, log=print):
        self.log, self.fh = log, None

    def _try_lock(self) -> bool:
        fh = open(LOCK, "a+b")
        try:
            fh.seek(0)
            msvcrt.locking(fh.fileno(), msvcrt.LK_NBLCK, 1)
        except OSError:
            fh.close()
            return False
        self.fh = fh
        return True

    def acquire(self, owner: str, deadline: float, waiting=None) -> None:
        """Take the lock once no other game runs and there is memory for one, or raise at `deadline`
        (`time.monotonic()`). The lock is free
        between polls, so a wait for a game started by hand doesn't block that project's launcher.
        `waiting` is called at every poll."""
        told = None
        while True:
            if self._try_lock():
                busy = ", ".join(other_games())
                if not busy and free_memory() < MIN_FREE:
                    busy = f"less than {MIN_FREE:g} GB of memory free"
                if not busy:
                    INFO.write_text(json.dumps({"owner": owner, "pid": os.getpid(), "game": "Overwatch",
                                                "since": time.strftime("%Y-%m-%d %H:%M:%S")}), "utf-8")
                    return
                self.release()
            else:
                busy = f"the holder of {LOCK}: {holder()}"
            if time.monotonic() > deadline:
                raise RuntimeError(f"not starting Overwatch: {busy}")
            if busy != told:
                self.log(f"[gpugame] waiting to start Overwatch: {busy}")
                told = busy
            if waiting:
                waiting()
            time.sleep(POLL)

    def release(self) -> None:
        if self.fh is not None:
            self.fh.seek(0)
            msvcrt.locking(self.fh.fileno(), msvcrt.LK_UNLCK, 1)
            self.fh.close()
            self.fh = None


def holder() -> str:
    """Who wrote the info file last (it can outlive the lock)."""
    try:
        info = json.loads(INFO.read_text("utf-8"))
        return f"{info.get('game')} by {info.get('owner')} (pid {info.get('pid')}, since {info.get('since')})"
    except (OSError, ValueError, AttributeError):
        return "unknown"


def main() -> None:
    lock = GpuGameLock()
    if lock._try_lock():
        lock.release()
        print("lock: free")
    else:
        print(f"lock: held, {holder()}")
    print("other games:", ", ".join(other_games()) or "none")
    print(f"memory free: {free_memory():.1f} GB (a game needs {MIN_FREE:g})")


if __name__ == "__main__":
    main()
