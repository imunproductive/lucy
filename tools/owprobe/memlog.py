"""Memory beside a game session, once a second: tells a server that paged from one that worked.

`MemoryLog(path, names)` appends JSON lines: the wall-clock `time` (UTC, as the server's log has it), the PC's free
commit and free RAM (MB) and, for each process with one of the image names, its working set (MB) and its hard page
faults so far (pages it had to read from disk; the counter Task Manager calls hard faults).
"""
import ctypes
import json
import struct
import threading
from ctypes import wintypes as wt
from datetime import datetime, timezone

SYSTEM_PROCESS_INFORMATION = 5
LENGTH_MISMATCH = 0xC0000004


class _Memory(ctypes.Structure):
    _fields_ = [("length", wt.DWORD), ("load", wt.DWORD),
                *((name, ctypes.c_uint64) for name in ("ram", "free_ram", "commit", "free_commit", "virtual",
                                                       "free_virtual", "extended"))]


def processes(names):
    """[{name, pid, working_set, hard_faults}] of the running processes with these image names (lower case)."""
    ntdll, size = ctypes.WinDLL("ntdll"), 1 << 20
    while True:
        buffer, needed = ctypes.create_string_buffer(size), wt.ULONG()
        status = ntdll.NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, buffer, size, ctypes.byref(needed))
        if status & 0xFFFFFFFF != LENGTH_MISMATCH:
            break
        size = needed.value + 0x10000
    if status:
        return []
    out, at = [], 0
    while True:
        # SYSTEM_PROCESS_INFORMATION, x64: next entry +0, hard faults +0x10, image name +0x38 (its text +0x40),
        # process id +0x50, working set +0x90.
        step, = struct.unpack_from("<I", buffer, at)
        length, text = struct.unpack_from("<H6xQ", buffer, at + 0x38)
        name = ctypes.wstring_at(text, length // 2) if text else ""
        if name.lower() in names:
            out.append({"name": name, "pid": struct.unpack_from("<Q", buffer, at + 0x50)[0],
                        "working_set": struct.unpack_from("<Q", buffer, at + 0x90)[0] >> 20,
                        "hard_faults": struct.unpack_from("<I", buffer, at + 0x10)[0]})
        if not step:
            return out
        at += step


class MemoryLog(threading.Thread):
    def __init__(self, path, names=("lucy.exe", "overwatch.debug.exe")):
        super().__init__(daemon=True)
        self.path, self.names, self.done = path, {n.lower() for n in names}, threading.Event()

    def run(self):
        memory = _Memory(length=ctypes.sizeof(_Memory))
        with open(self.path, "w", encoding="utf-8") as f:
            while not self.done.wait(1.0):
                ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(memory))
                f.write(json.dumps({"time": datetime.now(timezone.utc).isoformat(timespec="milliseconds"),
                                    "free_commit": memory.free_commit >> 20, "free_ram": memory.free_ram >> 20,
                                    "processes": processes(self.names)}) + "\n")
                f.flush()

    def __enter__(self):
        self.start()
        return self

    def __exit__(self, *_):
        self.done.set()
        self.join(5)
