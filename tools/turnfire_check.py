"""Temporary, one locked Range session: real SendInput turn/fire versus late probe input."""
import json
import shutil
import time
from pathlib import Path

from tools.owdbg import win32 as w
from tools.owdbg.actions import Foreground, _mouse_input, _send
from tools.owprobe.script import parse
from tools.owprobe.session import Session, _agent_seed_for
from tools.owprobe.screenshot import screenshot

OUT = Path("D:/Temp/turnfire-real-input")
OUT.mkdir(parents=True, exist_ok=False)
TRACE = []
TRIALS = []
HOOKS = []
CURSOR = 0


def save(name, data):
    (OUT / name).write_text(json.dumps(data, indent=2), encoding="utf-8")


def move(dx):
    event = w.INPUT(type=w.INPUT_MOUSE)
    event.u.mi = w.MOUSEINPUT(dx, 0, 0, 0x0001, 0, 0)  # MOUSEEVENTF_MOVE, relative counts
    return event


def focused_send(session, events):
    hwnd = session.window()
    if not hwnd:
        raise RuntimeError("game window disappeared; refusing desktop input")
    if w.GetForegroundWindow() != hwnd:
        w.SetForegroundWindow(hwnd)
        time.sleep(0.25)
    if w.GetForegroundWindow() != hwnd:
        raise RuntimeError("game is not foreground; refusing desktop input")
    sent = _send(events)
    if sent != len(events):
        raise RuntimeError(f"SendInput accepted {sent}/{len(events)} events")


def drain(probe):
    global CURSOR
    while True:
        got = probe.fetch(CURSOR, max=5000)
        if got["lost"]:
            raise RuntimeError(f"lost {got['lost']} native records")
        TRACE.extend(got["records"])
        CURSOR = got["next"]
        if len(got["records"]) < 5000:
            break
    save("trace.json", TRACE)


def frame(probe):
    return probe.frame()["last"]


def wrapped_turn(after, before):
    return (after - before + 32768) % 65536 - 32768


state = None
try:
    seed = _agent_seed_for("D:/Work/Coding/lucy-wt/target-turnfire/release/lucy.exe")
    if seed is None:
        raise RuntimeError("no shared agent seed; refusing the user's state")
    with Session(lucy="D:/Work/Coding/lucy-wt/target-turnfire/release/lucy.exe",
                 seed_state=seed.parent, enter_range=True, hero="Soldier", keep_state=True,
                 team_lock=True, owner="HeroGapsA",
                 rust_log="info,lucy::hits=debug,lucy::pose=debug") as session:
        state = session.state
        probe = session.probe
        probe.input([], clear=True)
        probe.sampler(every=1, camera=False,
                      reads=["[c59+0x1042]:i16", "[c59+0x1044]:i16",
                             "[c59+0x1050]:u32"])
        CURSOR = probe.last_seq()
        HOOKS.append(probe.hook(0x7FF7899F451E, "final-shot-record", entry=False, max_hits=2000,
                               reads=["[rsi]:u32", "[[rsi+8]+0xB0]:u32",
                                      "[rsi+0xC0]:f32x3", "[rsi+0x90]:f32x3",
                                      "[rsi+0x80]:f32x3", "[rsi+0x68]:u32"]))
        HOOKS.append(probe.hook(0x7FF789716100, "completed-host-command", max_hits=50000,
                               reads=["r14", "r15", "[rdx+6]:i16", "[rdx+8]:i16",
                                      "[rdx+0xA]:i16", "[rdx+0xC]:i16", "[rdx+0xE]:u8",
                                      "[rdx+0x14]:u32", "[rdx+0x18]:u32",
                                      "[r8]:u64", "[r8+8]:u64"]))
        save("native-caller.json", {"command_callback_return": probe.addr(0x7FF789B7EC81)})
        HOOKS.append(probe.hook(0x7FF78970F660, "movement-correction",
                               ret=True, reads=["[rdx+0x78]:u32"], max_hits=30000))
        save("metadata.json", {"pid": session.pid, "state": str(state),
                               "source_base": "970c204318 day/turnfire; no aim runtime change",
                               "fire_record_config": list(probe.read(0x7FF78BC26B24, 1)),
                               "info": probe.info(), "hooks": HOOKS})
        for hero in ("Soldier", "Junkrat"):
            if hero == "Junkrat":
                probe.input([], clear=True)
                focused_send(session, [])
                Foreground(session).tap_key(0x23)  # real H opens hero select in the spawn room
                if not session.pick_hero(hero, timeout=40):
                    raise RuntimeError("Junkrat hero select did not complete")
            probe.input([], clear=True)
            time.sleep(0.8)
            before = frame(probe)
            focused_send(session, [move(500)])
            time.sleep(0.3)
            after = frame(probe)
            delta = wrapped_turn(after["view"][0], before["view"][0])
            if abs(delta) < 256:
                raise RuntimeError(f"real mouse calibration did not turn the client: {delta}")
            counts = round(16384 * 500 / delta)
            if abs(counts) > 20000:
                raise RuntimeError(f"implausible real mouse calibration: {counts} counts")
            save(f"{hero.lower()}-calibration.json", {"before": before, "after": after,
                                                      "mouse_counts": 500, "turn_units": delta,
                                                      "quarter_turn_counts": counts})
            screenshot(session.pid, OUT / f"{hero.lower()}-before.png")
            drain(probe)
            for trial, sign in enumerate((1, -1, 1, -1)):
                time.sleep(0.9)
                before = frame(probe)
                start = CURSOR
                t0 = time.monotonic()
                # Both events enter the native input stream in ONE SendInput batch. No SetView,
                # scripted buttons, memory writes, or queued probe calls run during these trials.
                focused_send(session, [move(sign * counts), _mouse_input("lmb", False)])
                try:
                    time.sleep(0.035)
                finally:
                    _send([_mouse_input("lmb", True)])
                time.sleep(0.4)
                after = frame(probe)
                drain(probe)
                result = {"hero": hero, "kind": "real-mouse-and-button", "trial": trial,
                          "before": before, "after": after, "first_seq": start,
                          "last_seq": CURSOR, "mouse_counts": sign * counts,
                          "turn_units": wrapped_turn(after["view"][0], before["view"][0]),
                          "sendinput_events": ["MOUSEEVENTF_MOVE", "MOUSEEVENTF_LEFTDOWN"],
                          "elapsed": time.monotonic() - t0}
                TRIALS.append(result)
                save("trials.json", TRIALS)
                print("REAL", hero, trial, result["turn_units"], before["frame"], after["frame"], flush=True)
            time.sleep(0.9)
            before = frame(probe)
            start = CURSOR
            probe.input(parse("turn 90 0; fire"), clear=True)
            probe.wait_input(timeout=10)
            probe.input([], clear=True)
            time.sleep(0.4)
            after = frame(probe)
            drain(probe)
            TRIALS.append({"hero": hero, "kind": "probe-turn-and-fire-control",
                           "before": before, "after": after, "first_seq": start,
                           "last_seq": CURSOR,
                           "turn_units": wrapped_turn(after["view"][0], before["view"][0])})
            save("trials.json", TRIALS)
            screenshot(session.pid, OUT / f"{hero.lower()}-after.png")
        drain(probe)
        save("hooks-final.json", probe.hooks())
        save("input-final.json", probe.input_state())
finally:
    save("trace.json", TRACE)
    save("trials.json", TRIALS)
    if state is not None:
        for name in ("play.log", "doctor.log"):
            if (state / name).exists():
                shutil.copy2(state / name, OUT / name)
        shutil.rmtree(state, ignore_errors=True)
