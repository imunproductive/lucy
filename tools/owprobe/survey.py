"""The hero survey: every ability of one hero in one short Workshop match, a scenario each, with what both sides
say happened.

    python -m tools.owprobe.survey --lucy <target>/release/lucy.exe --hero Ashe --out D:/Temp/check/ashe
    python -m tools.owprobe.survey --lucy ... --hero Ashe --only "Dynamite" "Coach Gun" --out ...

The scenarios are `tools/owprobe/scenarios/heroes/<hero>.json`: the hero's `graphs` and a list of `abilities`, each
with its `input` (tools/owprobe/script.py), `seconds`, `bots` (as `--bot` of tools.owprobe.scenario), further
Workshop `actions`, `cue` actions that run as the input starts, and `shots` (seconds into the recording at which to take a screenshot). The Workshop file
holds one rule per ability. The runner presses Interact to run the next one: it destroys the dummies of the last
scenario, puts the player back at `at` with full health, no cooldowns and full ultimate charge, and makes this
scenario's dummies. The recording starts once they stand there.

Out, for the match: `<out>/survey.json` (every result), voice.json (the voice lines the client got or started, from
the join on: VoiceLog) and memory.jsonl (the PC's and the server's memory, once a second).
Out, per ability in `<out>/<n>-<ability>/`: events.jsonl (the trace), server.log (the server's lines of that time),
watch.json (health, place and auras of every body and spawned entity, as the client has them, 3-5 times a second),
the screenshots, and result.json:
- `began`: the states of the hero's graphs that began on the client and on the server;
- `health`, `spawned`, `moved`, `auras`; the player's feet on both sides and the accepted corrections;
- `shots`: what every hitscan shot met, on the client and on the server;
- `control`, `void`: whether the dummies' shots hurt the player before his input. Without that nothing is said of a
  barrier;
- the graph content the server skipped or assumed.
"""
import argparse
import json
import math
import re
import shutil
import struct
import sys
import threading
import time
import unicodedata
from collections import defaultdict
from datetime import datetime, timedelta, timezone
from pathlib import Path

from . import ground
from .__main__ import trace
from .client import Probe, ProbeError
from .compare import ANSI, POSE, _floats, _names
from .scenario import AIRBORNE, open_match, parse_bot, server_bodies, settle, summarize, vector, workshop
from .memlog import MemoryLog
from .screenshot import screenshot

HEROES = Path(__file__).parent / "scenarios" / "heroes"
AT = (24.0, 0.0, -7.0)  # Hanamura: flat and open at y 0.0 from here to z 8, x 22 to 26 (ground.py)
FACING = (0.0, 0.0, 1.0)
START = "interact 250ms; "  # the dummies' cue to fire (`survey_script`)
# Every hitscan volley the client draws, the dummies' included: what its shot met (rax 7 entity, 13 the world).
SHOT = ("shot-result", 0x7FF789C85F81, {"reads": ["[[r13+0x20]+0xB0]:u32", "[r13]:f32x3"], "entry": False, "max_hits": 50000})
# Why the client leaves a match: its one abort routine (ecx the code, rdx the reason as text), the text the
# create path writes just before it (rcx, with a severity in edx), the function that sends "Leaving the game", and
# the snapshot applier, whose return 0 is good (IdaAnswers).
ABORT = ("abort", 0x7FF789A74AF0, {"reads": ["rcx", *(f"[rdx+{8 * i}]:u64" for i in range(12))], "stack": 8})
REASON = ("reason", 0x7FF78969C0F0, {"reads": ["rdx", *(f"[rcx+{8 * i}]:u64" for i in range(28))], "stack": 4})
LEAVE = ("leave", 0x7FF7896831A0, {"stack": 8})
SNAPSHOT = ("snapshot", 0x7FF78969DD60, {"ret": True, "max_hits": 50000})
SNAPSHOT_GOOD = (0, 0x40137)
CONTROL = 0.6  # how long the dummies fire at the unprotected player before the input (s)
PLACE_GAP = 0.1  # how far a dummy may stand from its point (m)
# What a scenario may leave on the player (the dummies are new in each).
STATUSES = ("Hacked", "Burning", "Knocked Down", "Asleep", "Frozen", "Stunned")

# The client's entity table (crates/probe/src/dll/game.rs `entity_by_id`, crates/probe/src/lib.rs).
ENTITY_WORLD, WORLD_KEY, WORLD_ENTITIES = 0x28, 0x98DE_97B5_0B3B_E1E3, 0x18
ENTITIES_KEY_GLOBAL, ENTITIES_KEY = 0x7FF7_8BDF_53A8, 0x042B_51EF_9B84_A901
BUCKETS = 4096
ENTITY_RESOURCE, RESOURCE_GUID = 0x30, 0x10  # the entity's definition record, tagged in its low bits; its GUID
MASK64 = (1 << 64) - 1
# Component 51's three banks of 16 health records (health, armour, shield), stride 20: word 0 valid, word 1 the
# maximum, word 2 the current value (refs/reports/Healing.md).
HEALTH_BANKS, HEALTH_RECORDS, HEALTH_STRIDE = (216, 536, 856), 16, 20
COMP4_POSITION = 0x160
MODEL_ROOT = 0x7FF7_89B7_1FD0  # (out matrix, entity, node): a model node's world matrix, its translation at +0x30


def plain(text):
    """'Lúcio' -> Lucio."""
    return unicodedata.normalize("NFKD", text).encode("ascii", "ignore").decode()


def slug(text):
    """'Lúcio' -> lucio, 'Soldier: 76' -> soldier-76."""
    return re.sub(r"[^a-z0-9]+", "-", plain(text).lower()).strip("-")


def cued(ability):
    """Whether something happens at the input's start (`START`): a dummy that fires, or the `cue` actions."""
    return bool(ability.get("cue")) or any(parse_bot(b).fire for b in ability.get("bots", ()))


def survey_script(abilities, at=AT, facing=FACING, map="Hanamura", mode="Assault"):
    """The Workshop file: the scenario module's start rule (the player at `at`), then one rule per ability that
    runs once when the player presses Interact after the one before it."""
    text = workshop(map, mode, at=at, facing=facing, ult=100, actions=("Set Global Variable(B, 1);",))
    before = []
    for index, ability in enumerate(abilities, 1):
        bots = [parse_bot(b) for b in ability.get("bots", ())]
        place, face = ability.get("at", at), ability.get("facing", facing)
        # Slot by slot: Destroy All Dummy Bots left them all (2026-12-22).
        lines = ["Set Global Variable(B, 0);",
                 *(f"Destroy Dummy Bot(Team {bot.team}, {bot.slot});" for bot in before), "Wait(0.3, Ignore Condition);",
                 f"Teleport(Event Player, {vector(place)});", f"Set Facing(Event Player, {vector(face)}, To World);",
                 *(f"Clear Status(Event Player, {status});" for status in STATUSES),
                 "Skip If(Is Alive(Event Player), 1);", "Resurrect(Event Player);",
                 "Heal(Event Player, Null, 1000);", f"Set Ultimate Charge(Event Player, {ability.get('ult', 100)});",
                 "Set Ability Cooldown(Event Player, Button(Ability 1), 0);",
                 "Set Ability Cooldown(Event Player, Button(Ability 2), 0);",
                 "Set Ability Cooldown(Event Player, Button(Secondary Fire), 0);", "Wait(0.3, Ignore Condition);"]
        for bot in bots:
            look = (vector(bot.facing) if bot.facing
                    else f"Direction Towards({vector(bot.at)}, Position Of(Event Player))")
            lines.append(f"Create Dummy Bot(Hero({bot.hero}), Team {bot.team}, {bot.slot}, {vector(bot.at)}, {look});")
        lines.append("Wait(0.5, Ignore Condition);")
        before = bots
        lines += ability.get("actions", ())
        lines += ["Wait(0.5, Ignore Condition);", f"Set Global Variable(B, {index + (0.5 if cued(ability) else 1)});"]
        text += _rule(f"{index} {ability['name']}", index, lines)
        if not cued(ability):
            continue
        # The dummies fire from the start of the recording, not while the runner waits for everyone to stand: a
        # second press of Interact opens the input. It must be over before the next scenario's rule can run.
        lines = ["Set Global Variable(B, 0);"]
        for bot in bots:
            if bot.fire:
                who = f"Players In Slot({bot.slot}, Team {bot.team})"
                # At the chest: head shots, twice the damage, killed him before some abilities had worked.
                lines.append(f"Start Facing({who}, Direction Towards(Eye Position({who}), "
                             f"Add(Position Of(Event Player), {vector((0.0, ground.CHEST, 0.0))})), "
                             "360, To World, Direction And Turn Rate);")
                lines.append(f"Start Holding Button({who}, Button(Primary Fire));")
        if any(bot.fire for bot in bots):
            # The control: the shots must hurt him before he does anything (`control`).
            lines += [f"Wait({CONTROL:g}, Ignore Condition);", "Heal(Event Player, Null, 1000);"]
        lines += ability.get("cue", ())
        lines += ["Wait(0.5, Ignore Condition);", f"Set Global Variable(B, {index + 1});"]
        text += _rule(f"{index} cue", index + 0.5, lines)
    return text


def _rule(title, step, lines):
    """One rule: `lines` run once when the player presses Interact while global B is `step`."""
    body = "\n".join(f"\t\t{line}" for line in lines)
    return f"""rule("{title}")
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
		Is Button Held(Event Player, Button(Interact)) == True;
		Global Variable(B) == {step};
	}}
	actions
	{{
{body}
	}}
}}
"""

class Watcher(threading.Thread):
    """Polls the client's entity table on its own probe connection: which entities come and go, and the health,
    place and running graphs of those with a health component."""

    def __init__(self, port):
        super().__init__(daemon=True)
        self.p = Probe(port=port)
        self.stop = threading.Event()
        self.entities = {}
        self.samples = defaultdict(list)
        self.graphs = defaultdict(dict)
        self.errors = []
        self.t0 = time.monotonic()
        self._counts = [None] * BUCKETS
        self._ids = {}
        self._parts = {}
        self._first = True
        self._matrix = None
        self.entities_at = {}

    def _table(self):
        entity = self.p.eval("ent")[0]
        entity = entity if isinstance(entity, int) else int(entity, 0)
        world = self.p.read_u64(entity + ENTITY_WORLD) ^ WORLD_KEY
        key = self.p.read_u64(ENTITIES_KEY_GLOBAL)
        rotated = (key >> 4 | key << 60) & MASK64
        return self.p.read_u64(world + WORLD_ENTITIES) ^ ((rotated * 2 + ENTITIES_KEY) & MASK64)

    def scan(self):
        """The ids that came and went since the last scan: ({id: address}, {ids})."""
        raw = self.p.read(self._table(), 16 * BUCKETS)
        came, gone = {}, set()
        for bucket in range(BUCKETS):
            at, count = struct.unpack_from("<QI", raw, 16 * bucket)
            # The same array and count can hold other ids: one left and one came since the last scan. Only the map's
            # own (C…) stay for the match.
            if self._counts[bucket] == (at, count) and all(i >> 28 == 0xC for i in self._ids.get(bucket, ())):
                continue
            self._counts[bucket] = (at, count)
            now = {}
            if at and 0 < count <= 4096:
                entries = self.p.read(at, 16 * count)
                for i in range(count):
                    ident, address = struct.unpack_from("<I4xQ", entries, 16 * i)
                    now[ident] = address
            before = self._ids.get(bucket, {})
            came.update({i: a for i, a in now.items() if before.get(i) != a})
            gone |= before.keys() - now.keys()
            self._ids[bucket] = now
        return came, gone

    def _part(self, ident, kind):
        key = (ident, kind)
        if key not in self._parts:
            found = self.p.component(ident, kind)
            self._parts[key] = found["component"] if found else 0
        return self._parts[key]

    def _place(self, ident, model=True):
        """Where the client has it: a body's component 4 (1 m above the feet), else its model's root as the client
        draws it (`0x7FF789B71FD0`; `model` False leaves out that call on the game's thread)."""
        at = self._part(ident, 4)
        place = self.p.read_f32(at + COMP4_POSITION, 3) if at else (0.0, 0.0, 0.0)
        if model and not any(place) and self._part(ident, 1):
            if self._matrix is None:
                self._matrix = self.p.alloc(256)
            self.p.call(MODEL_ROOT, self._matrix, self.entities_at[ident], 0)
            place = self.p.read_f32(self._matrix + 0x30, 3)
        return [round(v, 3) for v in place] if any(place) else None

    def _health(self, ident):
        at = self._part(ident, 51)
        if not at:
            return None
        end = HEALTH_BANKS[-1] + HEALTH_RECORDS * HEALTH_STRIDE
        raw = self.p.read(at, end)
        out = []
        for bank in HEALTH_BANKS:
            current = maximum = 0.0
            for record in range(HEALTH_RECORDS):
                valid, top, value = struct.unpack_from("<Iff", raw, bank + record * HEALTH_STRIDE)
                if valid & 0xFF:
                    maximum += top
                    current += value
            out.append((round(current, 1), round(maximum, 1)))
        return out

    def _definition(self, address):
        """The entity's definition (the short id of its 003 GUID, `1B1B` Brigitte's body), or None."""
        resource = self.p.read_u64(address + ENTITY_RESOURCE) & ~0x3F
        guid = self.p.read_u64(resource + RESOURCE_GUID) if resource else 0
        return f"{guid & 0xFFFFFFFF:04X}" if guid >> 48 == 0x0400 else None

    def poll(self):
        from . import statescript as ss
        now = round(time.monotonic() - self.t0, 3)
        # The client moves a living entity's components: an address found once goes stale.
        self._parts.clear()
        came, gone = self.scan()
        for ident in gone:
            if ident not in self.entities:
                continue
            self.entities[ident]["gone"] = now
        for ident, address in came.items():
            # The server's entities only: the map's own are C…, the client's effects count up from 1.
            if ident >> 28 not in (8, 9, 0xA):
                continue
            self.entities_at[ident] = address
            self.entities[ident] = {"definition": self._definition(address), "came": 0.0 if self._first else now,
                                    "place": None if self._first and ident >> 24 == 0x80 else self._place(ident),
                                    "new": not self._first}
        self._first = False
        turn = len(self.samples["t"])
        self.samples["t"].append(now)
        for ident, entity in self.entities.items():
            if "gone" in entity:
                continue
            if ident >> 24 == 0x80 and not entity["new"]:
                continue  # the map's server-run placeables
            health = self._health(ident)
            place = self._place(ident, model=turn % 5 == 0)
            if place:
                entity["last"] = place
            if health and any(m for _, m in health):
                self.samples[ident].append((now, [c for c, _ in health], [m for _, m in health], place))
                if turn % 3 == 0:
                    for host in ss.hosts(self.p, ident)[:1]:
                        for instance in ss.instances(self.p, host["host"]):
                            seen = self.graphs[ident].setdefault(instance["graph"], [now, now])
                            seen[1] = now

    def run(self):
        while not self.stop.is_set():
            try:
                self.poll()
            except (ProbeError, OSError, struct.error, KeyError, TypeError) as error:
                self.errors.append(f"{type(error).__name__}: {error}")
                if len(self.errors) > 50:
                    return
            self.stop.wait(0.2)

    def finish(self):
        self.stop.set()
        if self.ident:
            self.join(10)
        self.p.close()
        return {"entities": {f"{i:08X}": e for i, e in self.entities.items()},
                "samples": {f"{i:08X}" if isinstance(i, int) else i: s for i, s in self.samples.items()},
                "graphs": {f"{i:08X}": g for i, g in self.graphs.items()}, "errors": self.errors}


def client_states(events, graphs):
    """{graph: {state index: [first, last] time in the recording}} of the states that were not running in the
    first frame, and those that were."""
    began, held = defaultdict(dict), {}
    start = None
    for line in Path(events).read_text("utf-8").splitlines():
        record = json.loads(line)
        if record.get("kind") != "frame":
            continue
        start = record["t"] if start is None else start
        now = record["t"] - start
        by_graph = defaultdict(set)
        for script in record.get("scripts") or ():
            by_graph[script["graph"]] |= set(script["states"])
        for graph in graphs:
            states = by_graph.get(graph, set())
            if graph not in held:
                held[graph] = states
                continue
            for state in states - held[graph]:
                seen = began[graph].setdefault(state, [now, now])
                seen[1] = now
            held[graph] &= states
    return began


def server_states(log, body, graphs):
    """{graph: {state index: times begun}} of the body's states that began in the server's log lines."""
    began = defaultdict(lambda: defaultdict(int))
    for line in log.splitlines():
        if "owner pose" not in line:
            continue
        m = POSE.search(ANSI.sub("", line))
        if not m or m["body"].upper() != body:
            continue
        for name in _names(m["began"]):
            parts = re.split(r"[/#]", name)
            if len(parts) >= 3 and parts[1].upper() in graphs:
                began[parts[1].upper()][int(parts[2])] += 1
    return began


def server_bodies_path(log):
    """{body: [first, last, farthest from the first]} of every body's server feet."""
    paths = {}
    for line in log.splitlines():
        if "owner pose" not in line:
            continue
        m = POSE.search(ANSI.sub("", line))
        if not m:
            continue
        at = _floats(m["pos"])
        entry = paths.setdefault(m["body"].upper(), [at, at, at])
        entry[1] = at
        if sum((a - b) ** 2 for a, b in zip(at, entry[0])) > sum((a - b) ** 2 for a, b in zip(entry[2], entry[0])):
            entry[2] = at
    return paths


def health_changes(samples):
    """The health series without repeats: [(t, [health, armour, shield])], at most 40."""
    out = []
    for t, current, _, _ in samples:
        if not out or out[-1][1] != current:
            out.append((t, current))
    return out if len(out) <= 40 else out[:20] + out[-20:]


def judge(folder, ability, graphs, body, watch, log):
    result = summarize(folder / "events.jsonl", folder / "server.log")
    client, server = client_states(folder / "events.jsonl", graphs), server_states(log, body, graphs)
    result["began"] = {
        graph: {"client": {str(s): [round(t, 2) for t in at] for s, at in sorted(client.get(graph, {}).items())},
                "server": {str(s): n for s, n in sorted(server.get(graph, {}).items())}}
        for graph in graphs if client.get(graph) or server.get(graph)}
    entities, samples = watch["entities"], watch["samples"]
    result["health"] = {
        ident: {"definition": entities[ident]["definition"], "max": s[-1][2], "changes": health_changes(s)}
        for ident, s in samples.items() if ident != "t"}
    result["spawned"] = {i: e for i, e in entities.items() if e["new"]}
    result["gone"] = [i for i, e in entities.items() if not e["new"] and "gone" in e]
    result["moved"] = {i: {"definition": e["definition"], "from": e["place"], "to": e["last"]}
                       for i, e in entities.items()
                       if e.get("place") and e.get("last")
                       and sum((a - b) ** 2 for a, b in zip(e["place"], e["last"])) > 0.01}
    result["server_paths"] = server_bodies_path(log)
    result["auras"] = {ident: {g: at for g, at in seen.items() if at[0] > 0.15}
                       for ident, seen in watch["graphs"].items()}
    result["watch_errors"] = watch["errors"][:5]
    result["assumptions"] = sorted(set(result["assumptions"]))
    return result


def misplaced(bots, poses, player):
    """The dummies that don't stand at their points: no grounded server body within PLACE_GAP of one."""
    out = []
    for bot in bots:
        near = min((math.hypot(p["position"][0] - bot.at[0], p["position"][2] - bot.at[2]), abs(p["position"][1] - bot.at[1]))
                   for body, p in poses.items() if body != player and not p["flags"] & AIRBORNE)
        if near[0] > PLACE_GAP or near[1] > 0.3:
            out.append(f"{bot.hero} (team {bot.team}, slot {bot.slot}) stands {near[0]:.2f} m beside and {near[1]:.2f} m "
                       f"above or below {list(bot.at)}")
    return out


def client_reason(events):
    """Why the client left, from the ABORT, LEAVE and SNAPSHOT hooks: the code, the text and the callers."""
    names, out = {}, []
    with open(events, encoding="utf-8") as f:
        for line in f:
            r = json.loads(line)
            if r.get("kind") == "text" and r["text"].startswith("hook "):
                _, ident, name = r["text"].split(maxsplit=2)
                names[int(ident)] = name
            name, at = names.get(r.get("hook")), round(r.get("t", 0), 3)
            if name in ("abort", "reason") and r["kind"] == "hit":
                raw = b"".join(v.to_bytes(8, "little") for v in r["reads"][1:] if isinstance(v, int))
                out.append(f"{name} {r['reads'][0] & 0xFFFFFFFF:#x} {raw.split(bytes(1))[0].decode('utf-8', 'replace')!r} at {at}, "
                           f"callers {r['stack']}")
            elif name == "leave" and r["kind"] == "hit":
                out.append(f"leave at {at}, callers {r['stack']}")
            elif name == "snapshot" and r["kind"] == "return" and r["rax"] & 0xFFFFFFFF not in SNAPSHOT_GOOD:
                out.append(f"snapshot returned {r['rax'] & 0xFFFFFFFF:#x} at {at}")
    return "; ".join(out[:8]) or "no abort, leave or failed snapshot seen in the client"


def shots_met(events, log):
    """What each hitscan shot met, in order: {"client": [[t, met]], "server": [[frame, shooter, met]]}, `met` an
    entity id, "world" or "none"."""
    client, ident, t0 = [], None, None
    with open(events, encoding="utf-8") as f:
        for line in f:
            r = json.loads(line)
            if r.get("kind") == "text" and r["text"].endswith(" shot-result"):
                ident = int(r["text"].split()[1])
            elif r.get("kind") == "frame" and t0 is None:
                t0 = r["t"]
            elif r.get("kind") == "hit" and ident is not None and r["hook"] == ident:
                kind, read = r["registers"]["rax"] & 0xFFFFFFFF, (r.get("reads") or [None])[0]
                met = {7: f"{read:08X}" if isinstance(read, int) else "entity", 13: "world"}.get(kind, f"kind {kind}")
                client.append([round(r["t"] - (r["t"] if t0 is None else t0), 3), met])
    server = [[int(frame), shooter, met or "none"] for shooter, frame, met in
              re.findall(r"shot of (\w+) at frame (\d+): (?:struck (\w+)|\w+)", re.sub(r"\x1b\[[0-9;]*m", "", log))]
    return {"client": client, "server": server}


class VoiceLog:
    """The voice lines the client gets or starts, from the join to the match's end: `start` is open_match's `joined`,
    `collect` reads the new records (often enough that the ring keeps them), `finish` writes voice.json. message: a
    line the server sent (27500: speaker, stimulus, line); play: a line the client chose and played itself; state: a
    VoiceStimulus state beginning on the client. These are receipts and starts: whether a line was heard is not
    measured."""
    HOOKS = (("message", 0x7FF789A22CD0, ["[r8+0x78]:u32", "[r8+0x88]:u64", "[r8+0x90]:u64"]),
             ("play", 0x7FF78990DEB0, ["rcx", "rdx", "r8", "r9"]),
             ("state", 0x7FF789C53F70, ["rcx", "rdx", "r8", "r9"]))

    def start(self, s):
        p = s.probe
        self.at, self.records = max(p.note("voice log") - 1, 0), []
        self.began = datetime.now(timezone.utc)
        self.hooks = {p.hook(address, name="voice-" + name, reads=reads, stack=6)["id"]: name
                      for name, address, reads in self.HOOKS}

    def collect(self, p):
        while True:
            got = p.fetch(self.at, ("hit", "text"), ())
            self.records += [r for r in got["records"] if r.get("hook") in self.hooks or r.get("text") == "voice log"]
            if got["next"] == self.at or not got["records"]:
                return
            self.at = got["next"]

    def finish(self, s, path):
        p, records = s.probe, self.records
        t0 = next((r["t"] for r in records if r.get("text") == "voice log"), None)
        log = re.sub(r"\x1b\[[0-9;]*m", "", _tail(s.state / "play.log", 0))
        time_of = lambda line: datetime.fromisoformat(line[:26] + "+00:00")
        phases = [(time_of(line), m[1]) for line in log.splitlines()
                  if (m := re.search(r"\[game\] match \w+: (\w+), [\d.]+ s$", line))]
        spawn = next((time_of(line) for line in log.splitlines() if " owner pose body=" in line), None)
        lines = []
        for r in records:
            name = self.hooks.get(r.get("hook"))
            if name is None or t0 is None:
                continue
            at = self.began + timedelta(seconds=r["t"] - t0)
            line = {"kind": name, "time": at.isoformat(timespec="milliseconds"),
                    "since_spawn": round((at - spawn).total_seconds(), 2) if spawn else None,
                    "phase": next((phase for t, phase in reversed(phases) if t <= at), None)}
            if name == "message":
                line.update(zip(("speaker", "stimulus", "line"),
                                (f"{v:X}" if isinstance(v, int) else v for v in r["reads"])))
            else:
                line.update(reads=r["reads"], callers=[f"{p.lucy(x):X}" for x in r["stack"]])
            lines.append(line)
        path.write_text(json.dumps(lines, indent=1), encoding="utf-8")
        return lines


def run(lucy, hero, abilities, graphs, out, at=AT, facing=FACING, rust_log=None, owner=None, game=None, log=print):
    out = Path(out)
    if not ground.check("Hanamura", [(a["name"], tuple(a.get("at", at)), [parse_bot(b) for b in a.get("bots", ())], hero)
                                     for a in abilities]):
        raise RuntimeError("no collision cache of Hanamura: the dummies' points can't be checked")
    out.mkdir(parents=True, exist_ok=True)
    script = out / "scenario.workshop"
    script.write_text(survey_script(abilities, at, facing), encoding="utf-8")
    results = []
    began, voice = time.monotonic(), VoiceLog()
    try:
        with MemoryLog(out / "memory.jsonl"), \
                open_match(lucy, hero, script, out, at=at, rust_log=rust_log, owner=owner, game=game, log=log,
                           joined=voice.start) as (s, _):
            log(f"[survey] {hero} ready after {time.monotonic() - began:.0f} s")
            for index, ability in enumerate(abilities, 1):
                folder = out / f"{index:02}-{slug(ability['name'])}"
                folder.mkdir(exist_ok=True)
                result = {"ability": ability["name"]}
                results.append(result)
                try:
                    result.update(_one(s, ability, graphs, folder, at, log))
                except (ProbeError, RuntimeError, OSError) as error:
                    code = s.proc.poll()
                    result["error"] = f"{type(error).__name__}: {error}" + (
                        f"; lucy ended ({code})" if code is not None else "")
                    log(f"[survey] {ability['name']}: {result['error']}")
                    if isinstance(error, OSError) or s.match_lost or code is not None or left_match(_tail(s.state / "play.log", 0)):
                        log(f"[survey] the match is lost: {len(abilities) - index} scenarios left")
                        break
                (folder / "result.json").write_text(json.dumps(result, indent=1), encoding="utf-8")
                voice.collect(s.probe)
                voice.finish(s, out / "voice.json")
    finally:
        (out / "survey.json").write_text(json.dumps({"hero": hero, "abilities": results}, indent=1), encoding="utf-8")
    return results


def left_match(log):
    """Why the player left the match, by the server's log, or None."""
    m = re.search(r"\[game\] match [0-9A-F]+: \S+ (left: [^\r\n]*|is sent home[^\r\n]*)", ANSI.sub("", log))
    return m[1] if m else None


def skipped_share(log):
    """The worst share of server frames skipped in a 10 s window that ends in or after a scenario's log lines."""
    shares = [int(a) / int(b) for a, b in re.findall(r"falls behind: (\d+) of (\d+) frames skipped", log)]
    return round(max(shares, default=0.0), 3)


def _tail(path, offset):
    with open(path, "rb") as f:
        f.seek(offset)
        return f.read().decode("utf-8", "replace")


def _one(s, ability, graphs, folder, at, log):
    """Set one scenario up (press Interact), wait until everyone stands there, record it."""
    from . import script
    p, log_file = s.probe, s.state / "play.log"
    bots = [parse_bot(b) for b in ability.get("bots", ())]
    for attempt in range(3):
        p.input(script.parse("free; wait 300ms; interact 300ms; wait 100ms"), clear=True)
        p.wait_input()
        # The rule destroys the last scenario's dummies first: only poses from here on are this one's.
        time.sleep(1.0)
        since = log_file.stat().st_size
        time.sleep(0.6)
        try:
            settle(s, tuple(ability.get("at", at)), bots, folder, timeout=12.0, since=since)
            break
        except RuntimeError:
            # A press that the last scenario's cue rule took instead (its own came while the client stalled).
            if attempt == 2:
                raise
    body = f"{p.info()['body']:08X}"
    wrong = misplaced(bots, server_bodies(_tail(log_file, since)), body)
    if wrong:
        raise RuntimeError("; ".join(wrong))
    start = log_file.stat().st_size
    fire = any(bot.fire for bot in bots)
    opening = (START if cued(ability) else "") + (f"wait {CONTROL * 1000:.0f}ms; " if fire else "")
    seconds = ability.get("seconds", 5) + (CONTROL if fire else 0)
    watcher = Watcher(s.port)
    watcher.poll()
    shots = [threading.Timer(t, _shot, (s.pid, folder / f"{t:04.1f}s.png")) for t in ability.get("shots", (seconds / 2,))]

    def started():
        # Every time in the results counts from the input's start.
        watcher.t0 = time.monotonic()
        watcher.start()
        for timer in shots:
            timer.start()
    try:
        trace(p, seconds, folder / "events.jsonl", input_text=opening + ability["input"], corrections=True, names=False,
              hooks=[ABORT, REASON, LEAVE, SNAPSHOT, SHOT],
              scripts=[*ability.get("scripts", ()),
                       *(f"{g}:0" for g in graphs if not any(x.startswith(g) for x in ability.get("scripts", ())))], log=lambda message: None,
              started=started)
    finally:
        for timer in shots:
            if timer.ident:
                timer.join(5)
        watch = watcher.finish()
    text = _tail(log_file, start)
    (folder / "server.log").write_text(text, encoding="utf-8")
    why = left_match(text)
    if why:
        raise RuntimeError(f"the player left the match: {why}; {client_reason(folder / 'events.jsonl')}")
    (folder / "watch.json").write_text(json.dumps(watch), encoding="utf-8")
    result = judge(folder, ability, graphs, body, watch, text)
    result["player"] = body
    result["skipped"] = skipped_share(text)
    result["shots"] = shots_met(folder / "events.jsonl", text)
    if fire:
        early = [sum(pools) for t, pools, _, _ in watch["samples"].get(body, ()) if t <= CONTROL + 0.5]
        result["control"] = round(max(early) - min(early), 1) if early else 0.0
        if not result["control"]:
            result["void"] = "the dummies' shots never hurt the unprotected player"
    log(brief(ability["name"], result))
    return result


def _shot(pid, path):
    try:
        screenshot(pid, path)
    except Exception as error:  # noqa: BLE001 - a lost picture must not end the scenario
        print(f"[survey] {path.name}: {error}", flush=True)


def brief(name, r):
    """One ability's result in a few lines."""
    lines = [f"== {name}: {r['frames']} frames, lost {r['lost']}, corrections {r['accepted_corrections']} of "
             f"{r['compared_records']} compared records" + (f", VOID: {r['void']}" if "void" in r else "")]
    if r["position"]:
        first, last, far = r["position"]["first"], r["position"]["last"], r["position"]["max"]
        lines.append(f"   feet: {[round(v, 2) for v in first['client']]} -> client {[round(v, 2) for v in last['client']]}"
                     f" server {[round(v, 2) for v in last['server']]}; at most {far['distance']} m apart (frame {far['frame']})")
    for graph, sides in r["began"].items():
        client, server = set(sides["client"]), set(sides["server"])
        lines.append(f"   {graph}: both {_states(client & server)} client only {_states(client - server)} "
                     f"server only {_states(server - client)}")
    for ident, h in r["health"].items():
        if len(h["changes"]) > 1:
            shown = h["changes"] if len(h["changes"]) <= 10 else [*h["changes"][:5], "...", *h["changes"][-4:]]
            lines.append(f"   health {ident} ({h['definition']}) max {h['max']}: "
                         + " ".join(c if isinstance(c, str) else f"{c[0]}s:{'+'.join(f'{v:g}' for v in c[1])}" for c in shown))
    for ident, e in list(r["spawned"].items())[:12]:
        lines.append(f"   spawned {ident} ({e['definition']}) {e['came']}s..{e.get('gone', 'end')} at {e['place']} -> {e.get('last')}")
    if len(r["spawned"]) > 12:
        lines.append(f"   ... {len(r['spawned'])} spawned in all")
    for ident, m in r["moved"].items():
        if ident not in r["spawned"]:
            lines.append(f"   moved {ident} ({m['definition']}): {m['from']} -> {m['to']}")
    for ident, graphs in r["auras"].items():
        if graphs:
            lines.append(f"   graphs on {ident}: " + " ".join(f"{g}@{at[0]:.1f}-{at[1]:.1f}" for g, at in graphs.items()))
    lines += [f"   server: {a}" for a in r["assumptions"]]
    if r["watch_errors"]:
        lines.append(f"   watcher errors: {r['watch_errors'][:2]}")
    return "\n".join(lines)


def _states(states):
    return "[" + " ".join(str(s) for s in sorted(map(int, states))) + "]"


def load(hero):
    """A hero's scenarios: `tools/owprobe/scenarios/heroes/<hero>.json`."""
    return json.loads((HEROES / f"{slug(hero)}.json").read_text("utf-8"))


def main(argv=None):
    ap = argparse.ArgumentParser(prog="python -m tools.owprobe.survey", description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--lucy", required=True, help="a release lucy.exe with owwfd_relay.dll and owprobe.dll beside it")
    ap.add_argument("--game", help="the game (default the decrypted debug build, tools/paths.py)")
    ap.add_argument("--hero", required=True)
    ap.add_argument("--only", nargs="*", help="only these abilities (names)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--rust-log", default="lucy::hits=debug", help="more server log filters (default %(default)s)")
    ap.add_argument("--owner", help="the game lock owner (default LUCY_AGENT, else 'survey')")
    args = ap.parse_args(argv)
    data = load(args.hero)
    abilities = data["abilities"]
    if args.only:
        wanted = {slug(name) for name in args.only}
        abilities = [a for a in abilities if slug(a["name"]) in wanted]
        if len(abilities) != len(wanted):
            ap.error(f"--only {args.only}: the file has {[a['name'] for a in data['abilities']]}")
    run(args.lucy, plain(data["hero"]), abilities, data["graphs"], args.out, at=tuple(data.get("at", AT)),
        facing=tuple(data.get("facing", FACING)), rust_log=args.rust_log, owner=args.owner, game=args.game)


if __name__ == "__main__":
    sys.exit(main())
