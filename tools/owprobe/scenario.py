"""Workshop scenarios: the standard game check. One short Workshop match puts the player at a fixed point with the
dummy bots the check needs, one input script plays the ability, and the summary says what happened.

    python -m tools.owprobe.scenario --lucy <target>/release/lucy.exe --hero "Soldier: 76" \\
        --workshop tools/owprobe/scenarios/soldier-shoots-dummy.workshop --at 5.5,0,-3.078 \\
        --bot "Roadhog; 8.5,1.156,6" --input "wait 1s; fire 1s; wait 1s" --seconds 5 \\
        --mid-hook "shot-result@0x7FF789C85F81=rax" --rust-log lucy::hits=debug --out D:/Temp/check/soldier

Or build the Workshop file from options instead of --workshop:

    --map Hanamura --mode Assault --at 5.5,1.156,-3.078 --facing 0,0,1 --ult 100 \\
    --bot "Roadhog; 5.5,1.156,4.9; team 2; slot 5" --action "Set Max Health(Event Player, 200);"

The session (`Session`, the agents' game lock taken in turn) starts `lucy play --workshop`, picks the hero and
checks the client locked it in, waits until the player (and each --bot) is alive and grounded at his point
(`unsettled`), then records `seconds` of frame samples while the input runs (`trace`: the correction hooks plus any
--hook). The rule the builder writes waits 2 s after the player is alive, then teleports him: with --at the check
waits for that, without it start the input with `wait 3s`. Out: scenario.workshop, events.jsonl (the trace),
screenshot.png, play.log (the server, with `lucy::pose` debug lines) and summary.json (`summarize`).
Usage and the actions Lucy runs: docs/dev/testing.md, "Game checks: Workshop scenarios".
"""
import argparse
import json
import math
import os
import re
import shutil
import sys
import time
from collections import Counter
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path

from .__main__ import CORRECTION_HOOKS, trace
from .compare import ANSI, POSE, _floats, compare, trace_bodies
from .screenshot import screenshot

POSE_LOG = "info,lucy::pose=debug"
HERO_ID = 0xFFFF_FFFF_FFFF
# The movement flags of a body off the ground (docs/dev/client-tools.md, the sampler's `grounded`).
AIRBORNE = 0x80000C
# Where a body may stand around its scenario point (m, feet): within NEAR of it on the ground plane and at most DROP
# below it (a point a little above the floor: the body lands). Farther means a fall off an edge or out of the map,
# or a death and respawn.
NEAR = 1.0
DROP = 2.0
DEAD = 478  # the body's dead flag #478e (docs/notes/behavior.md, "Death")


@dataclass(frozen=True)
class Bot:
    """A dummy bot: `hero` as the Workshop names it ("Soldier: 76"), standing at `at`, facing `facing` (default
    towards the player). `fire`: he turns to the player and holds Primary Fire (Start Facing, Start Holding
    Button). `hidden`: the map may stand between the player and him (tools.owprobe.ground)."""
    hero: str
    at: tuple
    team: int = 2
    slot: int = 5
    facing: tuple = None
    fire: bool = False
    hidden: bool = False


def vector(v):
    return "Vector({}, {}, {})".format(*(f"{float(x):g}" for x in v))


def workshop(map="Hanamura", mode="Assault", at=None, facing=None, ult=None, bots=(), actions=()):
    """A Workshop script: `map` in `mode`, started at once, no hero limit; one rule that runs once, 2 s after the
    first (not dummy) player is alive: teleport him to `at`, face him along `facing`, set his ultimate charge,
    make the bots, then the raw `actions` (Workshop text, each ending in ';')."""
    lines = ["Set Global Variable(A, True);", "Wait(2, Ignore Condition);"]
    if at is not None:
        lines.append(f"Teleport(Event Player, {vector(at)});")
    if facing is not None:
        lines.append(f"Set Facing(Event Player, {vector(facing)}, To World);")
    if ult is not None:
        lines.append(f"Set Ultimate Charge(Event Player, {ult:g});")
    if bots:
        # The bots face the player where the teleport put him.
        lines.append("Wait(0.5, Ignore Condition);")
    for bot in bots:
        face = vector(bot.facing) if bot.facing else f"Direction Towards({vector(bot.at)}, Position Of(Event Player))"
        lines.append(f"Create Dummy Bot(Hero({bot.hero}), Team {bot.team}, {bot.slot}, {vector(bot.at)}, {face});")
        if bot.fire:
            who = f"Players In Slot({bot.slot}, Team {bot.team})"
            lines.append(f"Start Facing({who}, Direction Towards(Eye Position({who}), Eye Position(Event Player)), "
                         "360, To World, Direction And Turn Rate);")
            lines.append(f"Start Holding Button({who}, Primary Fire);")
    lines.extend(actions)
    body = "\n".join(f"\t\t{line}" for line in lines)
    return f"""settings
{{
	lobby
	{{
		Max Team 1 Players: 6
		Max Team 2 Players: 6
	}}
	modes
	{{
		{mode}
		{{
			enabled maps
			{{
				{map}
			}}
		}}
		General
		{{
			Game Mode Start: Immediately
			Hero Limit: Off
		}}
	}}
}}
rule("Scenario")
{{
	event
	{{
		Ongoing - Each Player;
		All;
		All;
	}}
	conditions
	{{
		Is Dummy Bot(Event Player) == False;
		Is Alive(Event Player) == True;
		Global Variable(A) == Null;
	}}
	actions
	{{
{body}
	}}
}}
"""


def _point(row):
    return {"frame": row["frame"], "client": row["client"], "server": row["server"],
            "distance": round(row["distance"], 4)}


def summarize(events, server_log):
    """What a scenario's trace (events.jsonl) and server log (play.log) say:
    - frames: frame samples; lost: records the probe's ring dropped before they were read;
    - correction_returns: returns of the movement correction gate (`0x7FF78970F660`), compared_records: the server
      records it compared with the prediction (`0x7FF789B73E00`), accepted_corrections: those it took, as they
      differed (`rax & 0xFF == 1`). Without compared records, no correction says nothing: only `position` does;
    - position: the body's feet, client (its mover after the frame) against server (`lucy::pose`) at the same
      command frame: the first and last frame both have, the farthest apart, and how many frames both have;
    - bodies: the same for each body the player possessed, in order, when there was more than one (`position` is
      the first's);
    - hooks: hits of each --hook, with how often each set of reads came;
    - workshop: the server's `[WS]` lines (the script read, settings not applied); assumptions: graph content the
      server skipped (`statescript graph … -> …`)."""
    records = [json.loads(line) for line in Path(events).read_text("utf-8").splitlines() if line.strip()]
    names = {}
    for r in records:
        if r.get("kind") == "text" and r.get("text", "").startswith("hook "):
            _, ident, name = r["text"].split(maxsplit=2)
            names[int(ident)] = name
    corrections = {role for role, _, _ in CORRECTION_HOOKS}
    returns = [r for r in records if r.get("kind") == "return" and names.get(r.get("hook")) == "correction"]
    hooks = {}
    for r in records:
        name = names.get(r.get("hook"))
        if r.get("kind") != "hit" or name is None or name in corrections:
            continue
        entry = hooks.setdefault(name, {"hits": 0, "reads": Counter()})
        entry["hits"] += 1
        entry["reads"][" ".join(str(v) for v in r.get("reads") or ())] += 1
    positions = []
    for possessed in trace_bodies(events) or [None]:
        body, rows, _ = compare(server_log, events, possessed)
        if rows:
            worst = max(rows, key=lambda row: row["distance"])
            positions.append({"body": body, "frames": len(rows), "first": _point(rows[0]), "last": _point(rows[-1]),
                              "max": _point(worst)})
    log = Path(server_log).read_text("utf-8", "replace")
    plain = re.sub(r"\x1b\[[0-9;]*m", "", log).splitlines()
    return {
        "frames": sum(1 for r in records if r.get("kind") == "frame"),
        "lost": sum(r.get("count", 0) for r in records if r.get("kind") == "lost"),
        "correction_returns": len(returns),
        "compared_records": sum(1 for r in records
                                if r.get("kind") == "hit" and names.get(r.get("hook")) == "comparison"),
        "accepted_corrections": sum(1 for r in returns if r.get("rax", 0) & 0xFF == 1),
        "position": positions[0] if positions else None,
        **({"bodies": positions} if len(positions) > 1 else {}),
        "hooks": {name: {"hits": e["hits"], "reads": dict(e["reads"].most_common(10))} for name, e in hooks.items()},
        "workshop": [line[line.index("[WS]"):] for line in plain if "[WS]" in line],
        "assumptions": [line[line.index("statescript graph"):] for line in plain
                        if "statescript graph" in line and " -> " in line],
    }


def server_bodies(log_text):
    """{body: its last `lucy::pose` line's pose (position, flags)} of every body in the server's log text."""
    bodies = {}
    for line in log_text.splitlines():
        if "owner pose" in line:
            m = POSE.search(ANSI.sub("", line))
            if m:
                bodies[m["body"].upper()] = {"position": _floats(m["pos"]), "flags": int(m["flags"], 16)}
    return bodies


def at_point(feet, point):
    """Whether feet stand at a scenario point (NEAR, DROP)."""
    return (math.hypot(feet[0] - point[0], feet[2] - point[2]) <= NEAR
            and -DROP <= feet[1] - point[1] <= NEAR)


def unsettled(mover, dead, bodies, player_body, at=None, bots=()):
    """What keeps a scenario from starting, [] when nothing: the player's body dead (`dead`, its #478e), off the
    ground or not at `at` (`at_point`; `mover`: the client's mover of the latest frame sample); a bot with no
    grounded server body (`bodies`, `server_bodies`, other than `player_body`) at his point."""
    problems = []
    if dead:
        problems.append("the player's body is dead")
    if not mover:
        problems.append("the player's body has no mover yet")
    else:
        if not mover.get("grounded"):
            problems.append(f"the player is off the ground at {mover['position']}")
        if at is not None and not at_point(mover["position"], at):
            problems.append(f"the player stands at {mover['position']}, not at {list(at)}")
    others = [pose for body, pose in bodies.items() if body != player_body]
    for bot in bots:
        if not any(at_point(pose["position"], bot.at) and not pose["flags"] & AIRBORNE for pose in others):
            problems.append(f"no grounded body at {bot.hero}'s point {list(bot.at)} (server)")
    return problems


def settle(s, at, bots, out, timeout=20.0, since=0):
    """Wait until the player (and each bot) is alive and grounded at the scenario point; RuntimeError after
    `timeout` s, with not-ready.png. `since`: the byte of the server's log from which on the bots' poses count."""
    from .statescript import entity_vars
    p = s.probe
    end = time.monotonic() + timeout
    while True:
        last = p.frame().get("last") or {}
        body = last.get("body") or p.info().get("body")
        dead = bool(body) and entity_vars(p, body, {DEAD}).get(DEAD) is True
        with open(s.state / "play.log", "rb") as f:
            f.seek(since)
            log = f.read().decode("utf-8", "replace")
        problems = unsettled(last.get("mover"), dead, server_bodies(log), f"{body or 0:08X}", at, bots)
        if not problems:
            return
        if time.monotonic() > end:
            screenshot(s.pid, out / "not-ready.png")
            raise RuntimeError("the scenario did not settle: " + "; ".join(problems))
        time.sleep(0.25)


def _pick(s, hero, out):
    """Pick `hero` and check the client locked that hero in; returns its GUID."""
    from tools.owdbg.actions import _hero
    wanted = s._hero_id(_hero(hero)[0])
    picked = s.picked_hero()
    if picked is None or (wanted is not None and picked & HERO_ID != wanted):
        picked = s.pick_hero(hero, timeout=90)
    if picked is None or (wanted is not None and picked & HERO_ID != wanted):
        screenshot(s.pid, out / "no-pick.png")
        raise RuntimeError(f"{hero} was not locked in (client: {picked and hex(picked)}); see no-pick.png")
    end = time.monotonic() + 30
    while not s.probe.info().get("body"):
        if time.monotonic() > end:
            raise RuntimeError(f"{hero}: no possessed body 30 s after the pick")
        time.sleep(0.2)
    return picked


@contextmanager
def open_match(lucy, hero, script, out, at=None, bots=(), rust_log=None, owner=None, game=None, log=print,
               joined=None):
    """A session in the Workshop match of `script` (copied to `out`/scenario.workshop) with `hero` picked and
    everyone standing at his point (`unsettled`): yields (session, the hero's GUID). It holds the agents' game
    lock until it ends; the server's finished log is then `out`/play.log. `joined(session)` is called once the game
    runs, before the hero is picked."""
    from .session import Session
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    workshop_file = out / "scenario.workshop"
    if Path(script).resolve() != workshop_file.resolve():
        shutil.copy2(script, workshop_file)
    session = Session(lucy=lucy, game=game, hero=hero, team_lock=True, keep_state=True, log=log,
                      owner=owner or os.environ.get("LUCY_AGENT") or "scenario",
                      rust_log=f"{POSE_LOG},{rust_log}" if rust_log else POSE_LOG,
                      play_args=("--workshop", str(workshop_file)))
    try:
        with session as s:
            if joined:
                joined(s)
            picked = _pick(s, hero, out)
            settle(s, at, bots, out)
            yield s, picked
    finally:
        # The state is kept past the session's end for its finished play.log, then removed.
        if session.state is not None:
            if (session.state / "play.log").is_file():
                shutil.copy2(session.state / "play.log", out / "play.log")
            shutil.rmtree(session.state, ignore_errors=True)


def run(lucy, hero, script, input_text, out, seconds=10.0, at=None, bots=(), hooks=(), scripts=(), reads=(),
        camera=True, rust_log=None, owner=None, game=None, log=print):
    """One scenario (see the module's doc); returns the summary, also written to `out`/summary.json. `at` and
    `bots`: where the script puts the player and the dummy bots, checked against the map's geometry before the
    launch (`ground.check`) and in the match before the input (`unsettled`)."""
    from . import ground
    out = Path(out)
    maps = re.search(r"enabled maps\s*\{\s*([^\n{}]+?)\s*[\n}]", Path(script).read_text("utf-8"))
    if at is not None and not (maps and ground.check(maps[1], [("this scenario", at, bots, hero)])):
        log(f"[scenario] no collision cache of {maps and maps[1]}: the points are not checked (tools.owprobe.ground)")
    with open_match(lucy, hero, script, out, at=at, bots=bots, rust_log=rust_log, owner=owner, game=game,
                    log=log) as (s, picked):
        body = s.probe.info()["body"]
        trace(s.probe, seconds, out / "events.jsonl", reads=reads, input_text=input_text, log=log,
              scripts=scripts, camera=camera, corrections=True, hooks=hooks)
        screenshot(s.pid, out / "screenshot.png")
    result = {"hero": f"{picked:016X}", "body": f"{body:08X}", **summarize(out / "events.jsonl", out / "play.log")}
    (out / "summary.json").write_text(json.dumps(result, indent=1), encoding="utf-8")
    return result


def parse_bot(text):
    """'Roadhog; 5.5,1.156,4.9; team 2; slot 5; facing 0,0,-1; fire; hidden' -> Bot."""
    fields = [f.strip() for f in text.split(";") if f.strip()]
    if len(fields) < 2:
        raise argparse.ArgumentTypeError(f"--bot {text!r}: 'HERO; X,Y,Z[; team N][; slot N][; facing X,Y,Z][; fire][; hidden]'")
    options = {"hero": fields[0], "at": parse_vector(fields[1])}
    for field in fields[2:]:
        key, _, value = field.partition(" ")
        if key in ("fire", "hidden") and not value:
            options[key] = True
        elif key in ("team", "slot"):
            options[key] = int(value)
        elif key == "facing":
            options["facing"] = parse_vector(value)
        else:
            raise argparse.ArgumentTypeError(f"--bot {text!r}: unknown field {field!r}")
    return Bot(**options)


def parse_vector(text):
    values = [float(v) for v in text.split(",")]
    if len(values) != 3:
        raise argparse.ArgumentTypeError(f"{text!r} is not X,Y,Z")
    return tuple(values)


def parse_hook(text, entry=True):
    """'NAME@ADDR[=READ,READ]' -> (name, address, Probe.hook options)."""
    name, at, rest = text.partition("@")
    if not at:
        raise argparse.ArgumentTypeError(f"hook {text!r}: NAME@ADDR[=READ,READ]")
    address, _, reads = rest.partition("=")
    return name, int(address, 0), {"reads": [r for r in reads.split(",") if r], "entry": entry, "max_hits": 50000}


def main(argv=None):
    ap = argparse.ArgumentParser(prog="python -m tools.owprobe.scenario", description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--lucy", required=True, help="a release lucy.exe with owwfd_relay.dll and owprobe.dll beside it")
    ap.add_argument("--game", help="the game (default the decrypted debug build, tools/paths.py)")
    ap.add_argument("--hero", required=True, help="the player's hero (Soldier: 76, Sigma ...)")
    ap.add_argument("--input", required=True, help="an owprobe input script (tools/owprobe/script.py)")
    ap.add_argument("--out", required=True, help="the output folder")
    ap.add_argument("--seconds", type=float, default=10.0, help="how long to record, from the input's start")
    ap.add_argument("--workshop", help="the scenario's .workshop file; else built from the options below. With "
                                       "a file, --at and --bot only name where it puts the player and the bots, "
                                       "for the check before the input")
    ap.add_argument("--map", default="Hanamura")
    ap.add_argument("--mode", default="Assault")
    ap.add_argument("--at", type=parse_vector, help="teleport the player here (X,Y,Z)")
    ap.add_argument("--facing", type=parse_vector, help="then face him along this direction (X,Y,Z)")
    ap.add_argument("--ult", type=float, help="then set his ultimate charge (percent)")
    ap.add_argument("--bot", type=parse_bot, action="append", default=[],
                    help="a dummy bot: 'HERO; X,Y,Z[; team N][; slot N][; facing X,Y,Z][; fire]' (team 2, slot 5)")
    ap.add_argument("--action", action="append", default=[], help="a further Workshop action ('Kill(Event Player, Null);')")
    ap.add_argument("--hook", type=parse_hook, action="append", default=[],
                    help="NAME@ADDR[=READ,READ]: hook a function start for the recording")
    ap.add_argument("--mid-hook", type=lambda t: parse_hook(t, entry=False), action="append", default=[],
                    help="NAME@ADDR[=READ,READ]: hook a site inside a function")
    ap.add_argument("--script", action="append", default=[], help="a statescript graph to record (trace --script)")
    ap.add_argument("--read", action="append", default=[], help="an expression read each frame (trace --read)")
    ap.add_argument("--no-camera", action="store_true")
    ap.add_argument("--rust-log", help="more server log filters (lucy::hits=debug); lucy::pose=debug is always on")
    ap.add_argument("--owner", help="the game lock owner (default LUCY_AGENT, else 'scenario')")
    args = ap.parse_args(argv)
    out = Path(args.out)
    if args.workshop:
        if args.facing or args.ult is not None or args.action:
            ap.error("--facing, --ult and --action build a script: not with --workshop")
        script = args.workshop
    else:
        out.mkdir(parents=True, exist_ok=True)
        script = out / "scenario.workshop"
        script.write_text(workshop(args.map, args.mode, args.at, args.facing, args.ult, args.bot, args.action),
                          encoding="utf-8")
    result = run(args.lucy, args.hero, script, args.input, out, seconds=args.seconds, at=args.at, bots=args.bot,
                 hooks=[*args.hook, *args.mid_hook], scripts=args.script, reads=args.read,
                 camera=not args.no_camera, rust_log=args.rust_log, owner=args.owner, game=args.game)
    print(json.dumps(result, indent=1))


if __name__ == "__main__":
    sys.exit(main())
