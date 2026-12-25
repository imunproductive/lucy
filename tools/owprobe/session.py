"""A game session for the probe: `lucy play --probe` on a temporary copy of the state folder (never the user's
own), the decrypted debug build as the game, the login and, on request, the way into the Practice Range by
clicks (owdbg's RangeEntry positions). One game at a time: it takes the agents' game lock (tools/gamelock.py)
and owdbg's machine-wide byte lock, waits until none of the user's own games runs (tools/gpugame.py), and at
its end stops the game, then the server, and releases the locks.

    with Session(enter_range=True, hero="Soldier") as s:
        p = s.probe                    # a connected tools.owprobe.Probe, frame sampler on
        ...
"""
import os
import re
import shutil
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from tools import paths
from tools.gpugame import process_paths
from tools.owdbg import win32 as w
from tools.owdbg.game import (STATE_ITEMS, USER_STATE, _GameLock, capture, error_box, find_window, post_click,
                              post_key)

from .client import Probe, ProbeError
from .screenshot import screenshot


def _pids_of(image):
    """The PIDs of the running processes with this image name."""
    out = subprocess.run(["tasklist", "/FO", "CSV", "/NH", "/FI", f"IMAGENAME eq {image}"], capture_output=True,
                         text=True).stdout
    pids = []
    for line in out.splitlines():
        fields = [f.strip('"') for f in line.split('","')]
        if len(fields) > 1 and fields[0].strip('"').lower() == image.lower() and fields[1].isdigit():
            pids.append(int(fields[1]))
    return pids


# The agents' shared cache of derived game data, one folder per derivation stamp (build, build config, locale,
# `DERIVATIONS_VERSION`, the hash of the derivations' code), so a session copies a current one instead of deriving it again (minutes).
AGENT_SEED = Path(os.environ.get("LUCY_AGENT_SEED") or r"D:/Temp/lucy-agent-seed")


def _derived_stamp(cache):
    """The stamp of a cache's derived game data (`<build>/derived.txt`), or None."""
    stamps = sorted(Path(cache).glob("*/derived.txt"))
    return stamps[0].read_text("utf-8").strip() if stamps else None


def _agent_seed_for(lucy):
    """The newest shared cache derived by the same derivation code as `lucy` (the stamp's `code <hash>`,
    `cache::DERIVATIONS_KEY`, is compiled into the executable), else the newest one, else None. Branches
    that change the derivations publish their own stamps, so the newest seed is often another code's."""
    caches = [c for c in AGENT_SEED.glob("*/cache") if _derived_stamp(c)]
    if not caches:
        return None
    try:
        image = Path(lucy).read_bytes()
    except OSError:
        image = b""

    def code(cache):
        line = next((ln for ln in _derived_stamp(cache).splitlines() if ln.startswith("code ")), "")
        return line[len("code "):].strip().encode()
    matching = [c for c in caches if code(c) and code(c) in image]
    return max(matching or caches, key=lambda c: c.stat().st_mtime)


def _publish_agent_seed(cache, stamp):
    """Put a freshly derived cache into the shared seed under its stamp (copied aside, then renamed in)."""
    import hashlib
    key = hashlib.sha1(stamp.encode()).hexdigest()[:12]
    target = AGENT_SEED / key / "cache"
    if _derived_stamp(target) == stamp:
        os.utime(target)
        return
    staging = AGENT_SEED / f"{key}.{os.getpid()}.tmp"
    shutil.rmtree(staging, ignore_errors=True)
    shutil.copytree(cache, staging / "cache")
    shutil.rmtree(AGENT_SEED / key, ignore_errors=True)
    try:
        staging.rename(AGENT_SEED / key)
    except OSError:  # another session published the same stamp first
        shutil.rmtree(staging, ignore_errors=True)


def _terminate(pids, wait):
    """TerminateProcess each, then wait up to `wait` s in all for them to be gone; returns those still running."""
    import ctypes
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.restype = ctypes.c_void_p
    kernel32.TerminateProcess.argtypes = [ctypes.c_void_p, ctypes.c_uint]
    kernel32.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint]
    kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
    terminate_and_wait = 0x0001 | 0x00100000  # PROCESS_TERMINATE | SYNCHRONIZE
    handles = {}
    for pid in pids:
        handle = kernel32.OpenProcess(terminate_and_wait, False, pid)
        if not handle:
            print(f"[owprobe] OpenProcess({pid}) failed: error {ctypes.get_last_error()}", flush=True)
            continue
        if not kernel32.TerminateProcess(handle, 1):
            print(f"[owprobe] TerminateProcess({pid}) failed: error {ctypes.get_last_error()}", flush=True)
        handles[pid] = handle
    end = time.monotonic() + wait
    left = []
    for pid, handle in handles.items():
        remaining = max(0, int((end - time.monotonic()) * 1000))
        if kernel32.WaitForSingleObject(handle, remaining) != 0:
            left.append(pid)
        kernel32.CloseHandle(handle)
    return left


class MatchWatch:
    """Reads the server's log for a player who sits in the menu, where his session's script would wait for nothing
    and keep the game lock: he left the match and no new one came for `limit` seconds (2026-12-22: four survey
    runs, one for 7 minutes), the server can't open his `--workshop` script's match, or, with such a script
    (`workshop`), no match came within `limit` seconds of his login (2026-12-23: two runs whose map the server
    hadn't read)."""
    EVENT = re.compile(rb"\[MM\] Match found|\[game\] match [0-9A-F]+: (.+?) (left\b.*|is sent home\b.*)")
    NO_MATCH = re.compile(rb"\[WS\] .*(no map of its modes plays here)")

    def __init__(self, account, limit, workshop=False):
        self.account, self.limit, self.workshop = account.encode(), limit, workshop
        self.tail, self.left = b"", None

    def feed(self, data, now):
        """New log bytes at `now` (seconds); returns why the player is out of a match once the session should end."""
        lines = (self.tail + data).split(b"\n")
        self.tail = lines.pop()
        for line in lines:
            refused = self.NO_MATCH.search(line)
            if refused:
                return f"got no match: {refused[1].decode()}"
            event = self.EVENT.search(line)
            if event and event[1] is None:
                self.left, self.workshop = None, False
            elif event and event[1] == self.account and self.left is None:
                self.left = now, event[2].decode("utf-8", "replace").strip()
        return self.left[1] if self.left and now - self.left[0] >= self.limit else None

    def logged_in(self, now):
        """The player logged in at `now`: the Workshop script's match is due."""
        if self.workshop and self.left is None:
            self.left = now, "got no match after his login"


LUCY_EXE = Path(os.environ.get("LUCY_BIN", paths.LUCY_EXE))
GAME_EXE = paths.GAME_EXE  # the decrypted debug build: code hooks need a writable image
LOBBY_PORT = 3724

# owdbg's RangeEntry positions (client fractions, measured at 1584x891).
TRAINING = (0.0789, 0.2974)
PRACTICE_RANGE = (0.5, 0.5)
SELECT = (0.5, 0.935)
LOGIN_PIXEL = (0.44, 0.88)

# Hero select is on screen while #1962 of the local player's `288B` is on: its st66 sets it to
# `#31435e && !#7265e && !STU_EE3E3594()` and st92 presents the screen 008C.05A under it
# (`lucy script query show 288B`). Only the local player's controller runs 288B. #1962 is a StateStack's
# output, so its value is the bound one (statescript.store_variables); checked in the Range 2026-11-20: true
# while the screen shows, false once the pick closes it (ClientProbe.md "ProbeDll3").
HERO_SELECT_GRAPH = "288B"
SCREEN_SHOWN = 1962
# The player's entity variables after a pick: #2114e on once the pick is locked in, #940e the hero picked,
# #13161e the hero he plays.
PICKED, PICKED_HERO, CURRENT_HERO = 2114, 940, 13161


def repair_marker(game):
    """The client's CASCRepair.mrk in the install of `game` (`<install>/_retail_/Overwatch*.exe`), or None. The
    client leaves it when it can't open its data files, and then refuses every launch with "Could not locate
    resources (0xE00300F0)" (2026-12-22: a scan held the data files open without sharing them)."""
    marker = Path(game).resolve().parents[1] / "data" / "casc" / "data" / "CASCRepair.mrk"
    return marker if marker.exists() else None


class Session:
    def __init__(self, lucy=None, game=None, port=None, enter_range=False, hero=None, account="Researcher",
                 keep_state=False, log=None, game_args=(), timeout=300.0, seed_state=None, rust_log=None,
                 team_lock=True, owner=None, play_args=(), menu_limit=30.0):
        """seed_state: the state folder whose cache (derived game data) and profiles the temp state copies
        (default the user's %APPDATA%/lucy, read only); a cache from another code version is derived again
        on the first start (minutes, before the game starts). rust_log: the server's RUST_LOG, e.g.
        `info,lucy::pose=debug` for the per-frame poses `compare` reads from `state/play.log`. team_lock: take
        the agents' game lock (`tools/gamelock.py`, in turn, as `owner`) for the session and release it
        at its end; False when the caller holds it already (as `owner`, else the session refuses). play_args: more
        `lucy play` options, e.g.
        ("--workshop", FILE). menu_limit: seconds in the menu after leaving a match (dropped by the server, or the
        client left) or, with a --workshop script, after the login without a match (at once when the server says it
        can't open one) before the session ends its game, so the script's next probe call fails and the locks are
        freed; None for a session that a person plays or that works in the menus."""
        self.seed_state = Path(seed_state) if seed_state else USER_STATE
        self.rust_log = rust_log
        self.team_lock = team_lock
        self.owner = owner or os.environ.get("LUCY_AGENT") or "owprobe"
        self._team_locked = False
        self.lucy = Path(lucy or LUCY_EXE)
        self.game = Path(game or GAME_EXE)
        self.port = port or 21150
        self.enter_range = enter_range
        self.hero = hero
        self.account = account
        self.keep_state = keep_state
        self.log = log or (lambda message: print(message, flush=True))
        self.game_args = list(game_args)
        self.play_args = list(play_args)
        self._hero_select = None
        self._logged_in = None
        self.timeout = timeout
        self.menu_limit = menu_limit
        self.match_lost = None
        self._watch = None
        self._closing = threading.Event()
        self.proc = None
        self.job = None
        self.state = None
        self.probe = None
        self.pid = None
        self.t0 = time.monotonic()
        self._lock = _GameLock(self.log)
        self._offsets = {}

    # ---- lifetime
    def __enter__(self):
        try:
            # The game data is derived before the game lock is taken: deriving takes minutes, and the lock
            # only guards the game window.
            self.prepare_state()
            if self.team_lock:
                self._take_team_lock()
            else:
                from tools import gamelock
                held = gamelock.holder()
                if not held or held[0] != self.owner:
                    raise RuntimeError(f"team_lock=False but {self.owner} does not hold the game lock "
                                       f"(holder: {held and held[0]}); take it with tools/gamelock.py acquire")
            self._lock.acquire(waiting=self._keep_team_lock)
            self.start()
            # Local-player discovery uses the input hook even without frame recording. Hero-screen
            # observers must work before a caller explicitly enables the recording sampler.
            self.probe.sampler(every=0)
            if self.enter_range:
                self.enter_practice_range()
        except BaseException:
            self.close()
            raise
        return self

    def __exit__(self, *exc):
        self.close()
        if self.match_lost:
            raise RuntimeError(f"the client was out of the match: {self.match_lost}") from exc[1]
        return False

    def _reporters(self, name="*"):
        """The PIDs of the install's own error reporter (its ErrorReporting folder: CrashMailer_64.exe, which runs
        beside every game, and BlizzardError.exe, the window after a crash)."""
        folder = self.game.resolve().parent / "ErrorReporting"
        return [pid for pid, path in process_paths()
                if Path(path).match(name) and Path(path).is_relative_to(folder)]

    def _watch_match(self):
        """Ends the game once the player has been out of the match for `menu_limit`, or it crashed (a thread)."""
        watch = MatchWatch(self.account, self.menu_limit, workshop="--workshop" in self.play_args)
        with open(self.state / "play.log", "rb") as log:
            while not self._closing.wait(2.0):
                if self._logged_in is not None:
                    watch.logged_in(self._logged_in)
                window = self._reporters("BlizzardError.exe")
                if window:
                    # The window waits for a click, on the user's screen. The client has written its files by then.
                    self.match_lost = (f"crashed: see Documents/Overwatch/Logs/errors/*_{self.pid}_*"
                                       "_ErrorLog.txt and _Minidump.dmp")
                    self.log(f"[owprobe] the client {self.match_lost}")
                    _terminate([*window, self.pid], wait=30.0)
                    return
                why = watch.feed(log.read(), time.monotonic())
                if why:
                    self.match_lost = why
                    self.log(f"[owprobe] the player {why}; he is in the menu: ending the game (see "
                             f"{self.state / 'play.log'})")
                    _terminate([self.pid], wait=30.0)
                    return

    def _take_team_lock(self):
        """The agents' game lock, taken in turn (`tools/gamelock.py acquire`: a queue, stale-lock takeover)."""
        import argparse
        from tools import gamelock
        self.log(f"[owprobe] queueing for the game lock as {self.owner} (tools/gamelock.py)")
        gamelock.acquire(argparse.Namespace(name=self.owner, stale=25))
        self._team_locked = True

    def _keep_team_lock(self):
        """Keep the team lock fresh while waiting for another project's game: no Overwatch runs meanwhile, so
        the next agent in the queue would take it over as stale."""
        if self._team_locked:
            from tools import gamelock
            os.utime(gamelock.OWNER)

    def _release_team_lock(self):
        if not self._team_locked:
            return
        import argparse
        from tools import gamelock
        try:
            gamelock.release(argparse.Namespace(name=self.owner, hold_pid=os.getpid()))
        except SystemExit as error:
            self.log(f"[owprobe] could not release the game lock: {error}")
        self._team_locked = False

    def elapsed(self):
        return time.monotonic() - self.t0

    def prepare_state(self):
        """The temp state folder: the seed's profiles, and a cache of derived game data that is current for
        this `lucy`. The cache comes from the agents' shared seed (`AGENT_SEED`, the newest one derived by
        this `lucy`'s derivation code) unless `seed_state` was given, else from the seed state; `lucy doctor` derives it
        again when it is stale for this build, and a new derivation goes back into the shared seed."""
        if self.state is not None:
            return
        if not self.lucy.is_file():
            raise RuntimeError(f"{self.lucy} is missing (set LUCY_BIN; owprobe.dll must be next to it)")
        self.state = Path(tempfile.mkdtemp(prefix="owprobe-lucy-"))
        for item in STATE_ITEMS:
            src = self.seed_state / item
            if item == "cache" and self.seed_state == USER_STATE:
                src = _agent_seed_for(self.lucy) or src
            if src.is_dir():
                shutil.copytree(src, self.state / item)
            elif src.is_file():
                shutil.copy2(src, self.state / item)
        before = _derived_stamp(self.state / "cache")
        started = time.monotonic()
        self.log("[owprobe] checking the game data (derived now if stale), before taking the game lock")
        # doctor's own verdict (ports, accounts, relay) doesn't matter here, only the derivation it runs.
        with open(self.state / "doctor.log", "wb") as out:
            subprocess.run([str(self.lucy), "--state", str(self.state), "doctor", "--game", str(self.game)],
                           cwd=str(self.lucy.parent), stdout=out, stderr=subprocess.STDOUT,
                           stdin=subprocess.DEVNULL, timeout=3600, creationflags=w.CREATE_NO_WINDOW,
                           check=False)
        after = _derived_stamp(self.state / "cache")
        if after and after != before:
            self.log(f"[owprobe] game data derived in {time.monotonic() - started:.0f} s ({after})")
            _publish_agent_seed(self.state / "cache", after)

    def start(self):
        if not self.lucy.is_file():
            raise RuntimeError(f"{self.lucy} is missing (set LUCY_BIN; owprobe.dll must be next to it)")
        if not (self.lucy.parent / "owprobe.dll").is_file():
            raise RuntimeError(f"owprobe.dll is not next to {self.lucy}: cargo build --release -p lucy-probe")
        marker = repair_marker(self.game)
        if marker:
            raise RuntimeError(f"the client marked its data files for repair and won't start: {marker}. Check that no "
                               "process holds the files beside it open and that they are unchanged, then move the "
                               "marker out of the install and run again. If a data file is damaged, repair it: the "
                               "marker is right")
        # A game the previous lock holder closed can take a while to exit, and lucy play refuses to start
        # beside it: wait for it (it is not this session's to kill).
        self._earlier = set(_pids_of(self.game.name))
        end = time.monotonic() + 120
        while self._earlier and time.monotonic() < end:
            self.log(f"[owprobe] waiting for an earlier game to exit: {sorted(self._earlier)}")
            time.sleep(5)
            self._earlier = set(_pids_of(self.game.name))
        self.prepare_state()
        cmd = [str(self.lucy), "--state", str(self.state), "play", "--game", str(self.game), "--account",
               self.account, "--locale", "enUS", "--probe", str(self.port), "--timeout", "120", *self.play_args,
               "--", "--tank_NoFullScreen=1", *self.game_args]
        self.log(f"[owprobe] {' '.join(cmd)}")
        self.out = open(self.state / "play.log", "wb")
        env = dict(os.environ)
        env.pop("LUCY_PROBE", None)
        if self.rust_log:
            env["RUST_LOG"] = self.rust_log
        self.proc = subprocess.Popen(cmd, cwd=str(self.lucy.parent), stdout=self.out, stderr=subprocess.STDOUT,
                                     stdin=subprocess.DEVNULL, env=env,
                                     creationflags=w.CREATE_NEW_PROCESS_GROUP | w.CREATE_NO_WINDOW)
        # The game is started by lucy: both die with this job (when Python dies too).
        self.job = w.kill_on_close_job(int(self.proc._handle))
        # The server derives the game data first when the seed's cache is stale: wait for it.
        end = time.monotonic() + max(self.timeout, 900)
        while True:
            self._check_running()
            try:
                self.probe = Probe(self.port, timeout=10)
                # Right at the start the client can stall for seconds (its protector): ask again.
                self.pid = self.probe.info()["pid"]
                self.probe.sock.settimeout(30)
                break
            except OSError:
                if self.probe is not None:
                    self.probe.close()
                    self.probe = None
                if time.monotonic() > end:
                    raise
                time.sleep(1)
        self.log(f"[owprobe] probe up in PID {self.pid} at t={self.elapsed():.0f}s; state {self.state}")
        if self.menu_limit is not None:
            self._watch = threading.Thread(target=self._watch_match, name="match watch", daemon=True)
            self._watch.start()
        self.wait_login()

    def _check_running(self):
        """RuntimeError when the game shows an error box (it waits there for a click) or lucy ended."""
        for pid in ({self.pid} if self.pid else set(_pids_of(self.game.name)) - self._earlier):
            box = error_box(pid)
            if box:
                marker = repair_marker(self.game)
                raise RuntimeError(f"the game stopped with an error box: {box}" + (f"; it left {marker}" if marker else ""))
        if self.proc.poll() is not None:
            raise RuntimeError(f"lucy play exited ({self.proc.returncode}); see {self.state / 'play.log'}")

    def close(self):
        """Stop the game first (TerminateProcess, waiting until it is gone), then the server, then release the
        locks. The game is this session's PID and any other process of the game's image (the session holds the
        game lock, so they are its own: the client can restart itself outside lucy's process tree)."""
        self._closing.set()
        if self._watch is not None:
            self._watch.join()
            self._watch = None
        if self.probe is not None:
            try:
                self.probe.close()
            except OSError:
                pass
            self.probe = None
        left = []
        if self.proc is not None or self.pid:
            pids = set(_pids_of(self.game.name)) - getattr(self, "_earlier", set())
            if self.pid:
                pids.add(self.pid)
            started = time.monotonic()
            left = _terminate(pids, wait=30.0)
            if left and self.job:
                # TerminateProcess on the game is refused (error 5) in some sessions, yet the game always died
                # once the session's Python exited: it is in this session's kill-on-close job, and ending the
                # job needs no right on the game's own handle.
                import ctypes
                kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
                if not kernel32.TerminateJobObject(ctypes.c_void_p(int(self.job)), 1):
                    self.log(f"[owprobe] TerminateJobObject failed: error {ctypes.get_last_error()}")
                left = _terminate(left, wait=15.0)
            # A game still here is stuck finishing its exit (TerminateProcess says error 5 then); every such game
            # went once this process exited, so further waiting only delays the caller: keep the locks instead.
            if pids:
                self.log(f"[owprobe] game {sorted(pids)} stopped in {time.monotonic() - started:.1f} s"
                         + (f"; still running: {left}" if left else ""))
            _terminate(self._reporters(), wait=5.0)
        if self.proc is not None and self.proc.poll() is None:
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(self.proc.pid)], capture_output=True)
            try:
                self.proc.wait(10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        if self.job:
            w.CloseHandle(self.job)
            self.job = None
        if getattr(self, "out", None):
            self.out.close()
        if self.state is not None:
            if self.keep_state:
                self.log(f"[owprobe] state kept: {self.state}")
            else:
                shutil.rmtree(self.state, ignore_errors=True)
        if left:
            # Releasing now would let the next session launch beside this game (2026-11-29: Effects' game
            # outlived its session and blocked StatusEffects'). The held lock frees itself once this process
            # has exited and the game is gone (tools/gamelock.py's dead-holder recovery).
            self.log(f"[owprobe] game {left} still exiting: keeping the game locks until it is gone")
            return
        self._lock.release()
        self._release_team_lock()

    # ---- logs and the window
    def text(self, name):
        """New text of a log since the last call (play.log: the server's output; logs/relay.log)."""
        path = self.state / name
        offset = self._offsets.get(name, 0)
        try:
            with open(path, "rb") as f:
                f.seek(offset)
                data = f.read()
        except OSError:
            return ""
        cut = data.rfind(b"\n") + 1
        self._offsets[name] = offset + cut
        return data[:cut].decode("utf-8", "replace")

    def window(self):
        return find_window(self.pid)

    def click(self, frac, what):
        hwnd = self.window()
        if not hwnd:
            return False
        width, height, _ = capture(hwnd)
        post_click(hwnd, int(width * frac[0]), int(height * frac[1]))
        self.log(f"[owprobe] t={self.elapsed():.0f}s clicked {what}")
        return True

    def pixel(self, frac):
        hwnd = self.window()
        if not hwnd:
            return None
        try:
            width, height, rgb = capture(hwnd)
        except RuntimeError:
            return None
        return rgb(int(width * frac[0]), int(height * frac[1]))

    # ---- login and the Practice Range
    def wait_login(self):
        """Until the relay pipes the client's Battle.net stream to the server; clicks LOGIN on the login failed
        screen (yellow button) when the client's first attempt fails."""
        end = time.monotonic() + self.timeout
        relay = ""
        clicks, next_click = 0, 0.0
        while time.monotonic() < end:
            self._check_running()
            relay += self.text("logs/relay.log")
            if "relay CONNECTED" in relay:
                self.log(f"[owprobe] logged in (t={self.elapsed():.0f}s)")
                self._logged_in = time.monotonic()
                return
            px = self.pixel(LOGIN_PIXEL)
            if px and clicks < 8 and time.monotonic() > next_click:
                r, g, b = px
                if r > 140 and 0.6 * r < g < 0.85 * r and b < 0.4 * r:
                    self.click((0.5, LOGIN_PIXEL[1]), "LOGIN")
                    clicks += 1
                    next_click = time.monotonic() + 10
            time.sleep(1)
        raise RuntimeError("no login within the timeout")

    def _hero_select_instance(self):
        """The local player's screen `288B` instance (cached while it lives), or None. Searched on the local
        player's entity only (the probe's `entity_id`): a scan of every entity's components took over 30 s on
        a loaded PC, long enough for the server to drop the idle player. The entity is unknown until the
        sampler's first player frame (None then; callers poll)."""
        from . import statescript as ss
        p = self.probe
        inst = self._hero_select
        if inst is None or p.read_u64(inst["address"] + ss.INSTANCE_GRAPH) != inst["guid"]:
            entity = p.info().get("entity_id")
            if not entity:
                return None
            found = ss.find_instances(p, HERO_SELECT_GRAPH, entity)
            inst = self._hero_select = min(found, key=lambda i: i["id"]) if found else None
        return inst

    def hero_select_shown(self):
        """Whether the client shows hero select (`SCREEN_SHOWN` of its `288B`), read from its memory; False
        while it has no 288B. The screen's 288B is the first (lowest id, the network's) of the local player's;
        the others are its team list entries (st127 makes one per teammate's `134F`, ids from 65535 down)."""
        from . import statescript as ss
        inst = self._hero_select_instance()
        return bool(inst) and ss.variables(self.probe, inst["address"], {SCREEN_SHOWN}).get(SCREEN_SHOWN) is True

    def picked_hero(self):
        """The hero the client has locked in (its `#940e`, a hero GUID such as 0x02E000000000012F), once its
        `#2114e` is on (288B rid114 on the server's `06E4`, rid237 when `#940e == #13161e`; st47 turns it off
        while hero select is open), or, with the screen closed, once he plays the hero he picked (`#940e ==
        #13161e`): in a Workshop match on Volskaya `#2114e` stayed off with Soldier: 76 in play, as the server
        sent no `06E4` (2026-11-28, VolskayaLift; loose-ends.md). Else None."""
        from . import statescript as ss
        inst = self._hero_select_instance()
        if not inst:
            return None
        try:
            values = ss.host_entity_variables(self.probe, inst["host"], {PICKED, PICKED_HERO, CURRENT_HERO})
        except ProbeError as error:
            # The screen's host can be freed between finding the instance and reading it while the client
            # loads or tears hero select down (2026-11-29, SpawnDoors4 on Hanamura); a lost probe still raises.
            if "closed the connection" in str(error):
                raise
            self._hero_select = None  # refind the instance and its host next time
            return None
        hero = values.get(PICKED_HERO)
        if not isinstance(hero, dict) or hero.get("type") != 4:
            return None
        if values.get(PICKED) is not True and values.get(CURRENT_HERO) != hero:
            return None
        return int.from_bytes(bytes.fromhex(hero["hex"])[:8], "little")

    def enter_practice_range(self):
        """Main menu TRAINING > PRACTICE RANGE, hero select (the hero, SELECT), then waits for input samples
        and our body's position from the frame sampler."""
        server = ""
        for attempt in range(2):
            time.sleep(25 if attempt == 0 else 5)
            self.click(TRAINING, "TRAINING")
            time.sleep(8)
            self.click(PRACTICE_RANGE, "PRACTICE RANGE")
            end = time.monotonic() + 60
            while time.monotonic() < end and "[MM] Match found" not in server:
                server += self.text("play.log")
                time.sleep(1)
            if "[MM] Match found" in server:
                break
            hwnd = self.window()
            if hwnd:
                post_key(hwnd, 0x1B)
            self.log("[owprobe] no match yet: retrying TRAINING > PRACTICE RANGE")
        else:
            raise RuntimeError("the Practice Range did not start")
        self.log(f"[owprobe] t={self.elapsed():.0f}s match found; hero select")
        if not self.pick_hero():
            shot = self.state / "no-pick.png"
            screenshot(self.pid, shot)
            raise RuntimeError(f"hero select: no pick taken; see {shot}")
        # The body the player possesses (his component 44, through the client's own lookup) with its mover.
        end = time.monotonic() + 240
        while time.monotonic() < end:
            info = self.probe.info()
            if info["frames"] and info.get("body") and info["comp31"]:
                self.log(f"[owprobe] t={self.elapsed():.0f}s in the Range: player {info['entity_id']:08X}, body "
                         f"{info['body']:08X}, mover {info['comp31']:#x}, {info['frames']} input samples")
                return
            time.sleep(1)
        shot = self.state / "no-body.png"
        screenshot(self.pid, shot)
        raise RuntimeError(f"no possessed body with a mover after hero select (frames {info['frames']}); see {shot}")

    def pick_hero(self, hero=None, timeout=60.0):
        """Hero select: waits for it, clicks the hero's portrait (`hero` or the session's; none keeps the one
        shown), and presses SELECT only once the client previews that hero (288B's local `#14152`, which st8's
        preview model reads), clicking the portrait again every 2 s until it does; then waits until the client
        has locked a hero in and closed the screen (`picked_hero`). A portrait click the screen didn't take
        used to leave SELECT on the hero shown (Roadhog came out as Junkrat, Pharah as Zarya, Soldier: 76 as
        Sombra, 2026-11-28; the preview gate is SameBody's). Returns that hero's GUID, None on the timeout;
        RuntimeError when the client locked in another hero. It also turns the frame sampler on (no
        recording), which finds the body later."""
        from . import statescript as ss
        hero = hero or self.hero
        hero_at = wanted = None
        if hero:
            from tools.owdbg.actions import _hero
            key, hero_at = _hero(hero)
            wanted = self._hero_id(key)
        self.probe.sampler(every=0)
        end = time.monotonic() + timeout
        next_portrait, selects = 0.0, 0
        seen_select = False
        while time.monotonic() < end:
            shown = self.hero_select_shown()
            if shown:
                seen_select = True
            # H opens the screen asynchronously; the old locked hero is not
            # the result of this pick until this invocation has seen it open.
            picked = None if shown or not seen_select else self.picked_hero()
            if picked:
                self.log(f"[owprobe] t={self.elapsed():.0f}s picked hero {picked:016X}")
                if wanted is not None and picked & 0xFFFF_FFFF_FFFF != wanted:
                    raise RuntimeError(f"asked for {hero} ({wanted:X}) but the client locked in {picked:016X}")
                return picked
            if not shown:
                time.sleep(0.5)
                continue
            if hero_at and time.monotonic() >= next_portrait:
                self.click(hero_at, f"{hero}'s portrait")
                next_portrait = time.monotonic() + 2.0
                time.sleep(0.2)
                continue
            if wanted is not None and self._previewed_hero(ss) != wanted:
                time.sleep(0.1)
                continue
            if selects < 6:
                self.click(SELECT, "SELECT")
                selects += 1
            time.sleep(1.0)
        return None

    def _previewed_hero(self, ss):
        """The id of the hero the hero select screen previews (288B's local `#14152`), or None."""
        inst = self._hero_select_instance()
        value = ss.variables(self.probe, inst["address"], {14152}).get(14152) if inst else None
        if not isinstance(value, dict) or value.get("type") != 4:
            return None
        return int.from_bytes(bytes.fromhex(value["hex"])[:8], "little") & 0xFFFF_FFFF_FFFF

    def _hero_id(self, key):
        """The hero GUID's id (`0x6E` for Soldier: 76) of a portrait key (`tools.owdbg.actions` names), from
        the derived hero list in the state's cache; None when it isn't there."""
        import json
        import unicodedata

        from tools.owdbg.actions import HERO_NAMES
        files = sorted((self.state / "cache").glob("*/data/extracted_heroes.json")) if self.state else []
        if not files:
            return None
        def plain(name):
            text = unicodedata.normalize("NFKD", name).encode("ascii", "ignore").decode()
            return re.sub(r"[^a-z0-9]", "", text.lower())
        ids = {plain(h.get("Name", "")): int(guid.split(".")[0], 16)
               for guid, h in json.loads(files[0].read_text("utf-8")).items() if h.get("IsHero")}
        for name in [key, *(alias for alias, target in HERO_NAMES.items() if target == key)]:
            if name in ids:
                return ids[name]
        return None

    def server_log_matches(self, pattern):
        return re.findall(pattern, (self.state / "play.log").read_text("utf-8", "replace"))
