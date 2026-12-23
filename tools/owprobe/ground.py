"""Whether a scenario's points are open floor, from the map's collision caches (`<state>/cache/104319/collision/`), so
no game is needed: a dummy made inside a wall can't be hit or seen, and an ability then looks broken that isn't.

    python -m tools.owprobe.ground tools/owprobe/scenarios/heroes/*.json
    python -m tools.owprobe.ground --floor 24,0,-7 --floor 8.5,0.2,6 [--map Hanamura]

For the player and each dummy: a floor within FLOOR_GAP of the requested height, no solid geometry in the room a
body takes above step height, and (dummies) a clear line from the player's eye to the chest, unless the bot says
`hidden`. The formats are crates/assets/src/collision.rs `pack` (written) and crates/physics/src/collision/cache.rs
(read): `<map>.col` is what bodies move against, `<map>.rays.col` what shots meet. Both are the map without the props
that break, which are added here as a match starts with them (`game_map_breakables_174.json`), and without its
doors and other server-run placeables, whose place in the match changes: their models' bounds as the map places
them (`game_map_areas_174.json`), KEEP_OFF larger on every side, are refused whole.

One line from eye to chest is not enough: a dummy behind the edge of a gate's leaf passed it with half his body and
his gun covered (2026-12-22, Hanamura (27, 0.1, 2)). So the player must see all of BODY, and a dummy that fires must
have a clear line from both sides of his gun (MUZZLES) to the player's middle and head.
"""
import argparse
import json
import struct
import sys
import zlib
from functools import lru_cache
from pathlib import Path

import numpy as np

FORMAT = b"OW174COL" + struct.pack("<I", 9)  # the caches' magic and version
SENSOR = 0x800  # the body category of trigger volumes: nothing stands on or stops at them
STATIC = 0x1081  # the body categories of a model's shapes the caches keep
PLAYER_BITS = 0x18  # the categories of the two teams' bodies in a surface's mask
FLOOR_GAP = 0.3
STEP = 0.5  # what a body steps over (m): lower edges don't count as overlap
EYE, CHEST = 1.6, 1.1
SIDE = 0.45  # how far a body and a gun reach to the sides of the middle (m)
BODY = [(side, up) for up in (0.4, CHEST, 1.6) for side in (-SIDE, 0.0, SIDE)]
MUZZLES = [(side, 1.4) for side in (-SIDE, SIDE)]
KEEP_OFF = 0.75
# Radius and height of the room to keep free (m). Roadhog's and the other tanks' collision is wider.
SIZES = {"Roadhog": (0.75, 2.1), "Reinhardt": (0.75, 2.2)}
SIZE = (0.5, 1.8)


class _Reader:
    def __init__(self, data):
        self.data, self.at = data, 0

    def read(self, form):
        values = struct.unpack_from("<" + form, self.data, self.at)
        self.at += struct.calcsize("<" + form)
        return values

    def array(self, kind, count, width):
        out = np.frombuffer(self.data, kind, count * width, self.at).reshape(count, width)
        self.at += out.nbytes
        return out


def _mesh(r, vertices, triangles, nodes):
    """(triangles as (n, 3, 3) points, their masks); a sensor's masks are 0."""
    points = r.array("<f4", vertices, 3)
    corners = r.array("<i4", triangles, 6)[:, :3]
    masks = r.array("<u2", triangles, 1)[:, 0]
    r.at += 4 * triangles + 32 * nodes
    body, = r.read("H")
    return points[corners], np.zeros_like(masks) if body & SENSOR else masks


def _hull(r):
    body, mask, vertices, faces, edges, _, _ = r.read("7H")
    r.at += 12
    points = r.array("<f4", vertices, 3)
    r.at += 16 * faces
    first = r.array("u1", faces, 1)[:, 0]
    out = _faces(points, first, r.array("u1", edges, 4))
    return out, np.full(len(out), 0 if body & SENSOR else mask, "u2")


def _faces(points, first, half):
    """A polytope's triangles, from each face's first half edge and the half edges (twin, origin, face, next)."""
    out = []
    for edge in first:
        loop, at = [], int(edge)
        while not loop or at != edge:
            loop.append(points[half[at][1]])
            at = int(half[at][3])
        out += [(loop[0], loop[i], loop[i + 1]) for i in range(1, len(loop) - 1)]
    return np.array(out, dtype="f4").reshape(-1, 3, 3)


def _shape(r):
    kind, = r.read("B")
    if kind == 0:
        r.at += 8 + 16
    elif kind == 1:
        r.at += 8 + 28
    elif kind == 2:
        return _hull(r)
    else:
        mask, vertices, triangles, nodes = r.read("H3I")
        points, masks = _mesh(r, vertices, triangles, nodes)
        return points, masks
    return np.zeros((0, 3, 3), "f4"), np.zeros(0, "u2")


def _turned(points, rotation):
    """Points turned by the quaternion (x, y, z, w)."""
    axis, w = np.array(rotation[:3]), rotation[3]
    turn = 2.0 * np.cross(axis, points)
    return points + w * turn + np.cross(axis, turn)


@lru_cache(maxsize=4)
def triangles(path, low, high):
    """The (n, 3, 3) world triangles of a collision cache that reach into the box low..high, and their masks (0: a
    sensor)."""
    def cropped(points, masks):
        keep = (points.max(1) >= low).all(1) & (points.min(1) <= high).all(1)
        return points[keep].astype("f8"), masks[keep]

    blob = Path(path).read_bytes()
    if not blob.startswith(FORMAT):
        raise ValueError(f"{path}: not a format 9 collision cache")
    size, = struct.unpack_from("<I", blob, 12)
    header = json.loads(blob[16:16 + size])
    r = _Reader(zlib.decompress(blob[16 + size:]))
    parts = [cropped(*_mesh(r, *counts)) for counts in header["meshes"]]
    parts += [cropped(*_hull(r)) for _ in range(header["hulls"])]
    for _ in range(header["spheres"] + header["capsules"]):
        _shape(r)
    models = [[_shape(r) for _ in range(r.read("H")[0])] for _ in range(header["models"])]
    for _ in range(header["placements"]):
        model, _group, *place = r.read("IH10f")
        for points, masks in models[model]:
            if len(points):
                world = _turned(points.astype("f8") * place[3:6], place[6:10]) + place[:3]
                parts.append(cropped(world, masks))
    parts += [cropped(*prop) for prop in breakables(Path(path).parent, int(Path(path).name.split(".")[0], 16))]
    return np.concatenate([p for p, _ in parts]), np.concatenate([m for _, m in parts])


@lru_cache(maxsize=1)
def _catalog(folder):
    return json.loads((Path(folder).parent / "data" / "game_map_breakables_174.json").read_text("utf-8"))


def breakables(folder, map):
    """[(world triangles, their masks)] of the shapes of the map's props that break, as a match starts with them:
    those the server stands in the world (made by the clients, but not each client's own)."""
    catalog = _catalog(str(folder))
    out = []
    for prop in catalog["maps"].get(f"0x08000000{map:08X}", ()):
        if prop["client_only"] or not prop["client_id"]:
            continue
        gone = "until_broken" if prop["broken"] else "once_broken"
        for part in catalog["models"][prop["model"]].get("parts", ()):
            if part.get("stands", "until_broken") == gone or not part["category"] & STATIC:
                continue
            if part["kind"] == "mesh":
                faces = np.array(part["triangles"])
                points = np.array(part["vertices"], "f8")[faces[:, :3]]
                masks = (faces[:, 6] & part["mask"]).astype("u2")
            elif part["kind"] == "hull":
                half = np.array(part["half_edges"]).reshape(-1, 4)
                points = _faces(np.array(part["vertices"], "f8"), part["faces"], half).astype("f8")
                masks = np.full(len(points), part["mask"], "u2")
            else:
                continue
            out.append((_turned(points * prop["scale"], prop["rotation"]) + prop["position"], masks))
    return out


def hits(tris, start, end):
    """The fractions along start -> end at which it meets triangles, sorted (both sides count)."""
    start, ray = np.asarray(start, "f8"), np.asarray(end, "f8") - np.asarray(start, "f8")
    a, u, v = tris[:, 0], tris[:, 1] - tris[:, 0], tris[:, 2] - tris[:, 0]
    p = np.cross(ray, v)
    det = np.einsum("ij,ij->i", u, p)
    with np.errstate(all="ignore"):
        t = start - a
        s = np.einsum("ij,ij->i", t, p) / det
        q = np.cross(t, u)
        w = q @ ray / det
        k = np.einsum("ij,ij->i", v, q) / det
        ok = (np.abs(det) > 1e-12) & (s >= 0) & (w >= 0) & (s + w <= 1) & (k >= 0) & (k <= 1)
    return np.sort(k[ok])


def crosses(box, start, end):
    """Whether the segment start -> end meets the box (low, high)."""
    start, ray = np.asarray(start, "f8"), np.asarray(end, "f8") - np.asarray(start, "f8")
    with np.errstate(all="ignore"):
        near, far = (box[0] - start) / ray, (box[1] - start) / ray
    inside = (start >= box[0]) & (start <= box[1])
    near, far = (np.where(ray == 0, np.where(inside, sign * np.inf, np.inf * -sign), v)
                 for sign, v in ((-1, np.fmin(near, far)), (1, np.fmax(near, far))))
    return max(near.max(), 0.0) <= min(far.min(), 1.0)


@lru_cache(maxsize=4)
def placeables(folder, map):
    """[(placeable, definition, (low, high))] of the map's server-run placeables with a solid model, KEEP_OFF
    larger than the model where the map places it."""
    areas = json.loads((Path(folder).parent / "data" / "game_map_areas_174.json").read_text("utf-8"))
    out = []
    for one in areas["maps"].get(f"0x08000000{map:08X}", {}).get("server_placeables", ()):
        shapes = areas["models"].get(one["definition"]) or []
        points = [v for shape in shapes for v in shape.get("vertices", ())]
        if points:
            world = _turned(np.array(points, "f8") * one.get("scale", 1.0), one["rotation"]) + one["position"]
            out.append((one["placeable"], one["definition"][-4:],
                        (world.min(0) - KEEP_OFF, world.max(0) + KEEP_OFF)))
    return out


def distance(tris, point):
    """The least distance from a point to the triangles (inf without any)."""
    if not len(tris):
        return float("inf")
    a, b, c = tris[:, 0], tris[:, 1], tris[:, 2]
    normal = np.cross(b - a, c - a)
    length = np.linalg.norm(normal, axis=1)
    keep = length > 1e-9
    a, b, c, normal = a[keep], b[keep], c[keep], normal[keep] / length[keep, None]
    height = np.einsum("ij,ij->i", point - a, normal)
    foot = point - height[:, None] * normal
    inside = np.ones(len(a), bool)
    edges = np.full(len(a), np.inf)
    for p, q in ((a, b), (b, c), (c, a)):
        side = q - p
        inside &= np.einsum("ij,ij->i", np.cross(side, foot - p), normal) >= 0
        k = np.clip(np.einsum("ij,ij->i", point - p, side) / np.maximum(np.einsum("ij,ij->i", side, side), 1e-12), 0, 1)
        edges = np.minimum(edges, np.linalg.norm(point - p - k[:, None] * side, axis=1))
    return float(np.where(inside, np.abs(height), edges).min()) if len(a) else float("inf")


@lru_cache(maxsize=8)
def ground_at(folder, around, map):
    return Ground(folder, around, map)


class Ground:
    """A map's solid geometry within REACH of a point."""

    REACH = 25.0

    def __init__(self, folder, around, map):
        low, high = (tuple(float(v) + side for v in around) for side in (-self.REACH, self.REACH))
        tris, masks = triangles(str(Path(folder) / f"{map:04X}.col"), low, high)
        self.solid = tris[masks & PLAYER_BITS != 0]
        tris, masks = triangles(str(Path(folder) / f"{map:04X}.rays.col"), low, high)
        self.shots = tris[masks != 0]
        self.placed = placeables(str(folder), map)

    @staticmethod
    def _near(tris, low, high):
        return tris[(tris.max(1) >= low).all(1) & (tris.min(1) <= high).all(1)]

    def floor(self, point):
        """The height of the first floor from 1 m above the point down to 10 m below, or None."""
        x, y, z = point
        near = self._near(self.solid, (x, y - 10, z), (x, y + 1, z))
        found = hits(near, (x, y + 1, z), (x, y - 10, z))
        return y + 1 - 11 * found[0] if len(found) else None

    def blocked(self, start, end):
        """What the segment meets, as text: the map, or a placeable's bounds; None when it is clear."""
        low, high = np.minimum(start, end), np.maximum(start, end)
        found = hits(self._near(self.shots, low, high), start, end)
        if len(found):
            at = np.asarray(start) + found[0] * (np.asarray(end) - start)
            return f"the map at {[round(float(v), 2) for v in at]}"
        return next((f"placeable {number} ({definition})" for number, definition, box in self.placed
                     if crosses(box, start, end)), None)

    def problems(self, who, point, player=None, size=SIZE, fires=False):
        """What is wrong with a body standing at a point, [] when nothing. `player`: the player's feet, who must see
        the body and, when it `fires`, be in its line of fire."""
        out = []
        floor = self.floor(point)
        if floor is None or abs(point[1] - floor) > FLOOR_GAP:
            out.append(f"{who} at {list(point)}: the floor is at {floor and round(floor, 3)}")
        if floor is None:
            return out
        radius, height = size
        feet = np.array([point[0], floor, point[2]])
        near = self._near(self.solid, feet - radius, feet + (radius, height, radius))
        levels = np.arange(STEP + radius, height - radius + 0.05, 0.1)
        room = min(distance(near, feet + (0, level, 0)) for level in levels)
        if room < radius:
            out.append(f"{who} at {list(point)}: solid geometry {room:.2f} m from its middle (it needs {radius})")
        inside = next((f"{number} ({definition})" for number, definition, box in self.placed
                       if crosses(box, feet + (0, 0.1, 0), feet + (0, height, 0))), None)
        if inside:
            out.append(f"{who} at {list(point)}: too close to placeable {inside}")
        if player is not None:
            player = np.asarray(player, "f8")
            ahead = feet - player
            side = np.array([ahead[2], 0.0, -ahead[0]]) / max(np.hypot(ahead[0], ahead[2]), 1e-6)
            lines = [("the player's view of it", player + (0, EYE, 0), feet + x * side + (0, y, 0)) for x, y in BODY]
            if fires:
                lines += [("its line of fire", feet + x * side + (0, y, 0), player + (0, up, 0))
                          for x, y in MUZZLES for up in (CHEST, EYE)]
            for what in dict.fromkeys(name for name, _, _ in lines):
                met = [m for m in (self.blocked(a, b) for name, a, b in lines if name == what) if m]
                if met:
                    out.append(f"{who} at {list(point)}: {what} meets {met[0]} ({len(met)} lines)")
        return out


def _current(path):
    """Whether a collision cache is there, in the format read here."""
    try:
        with open(path, "rb") as file:
            return file.read(len(FORMAT)) == FORMAT
    except OSError:
        return False


def cache_of(name):
    """(the folder of derived game data with a map's collision caches, the map's id) by its English name, from the
    agents' seed, the tools' state folder or the test data (which has the most maps); None without one. Data of
    older code, whose caches have another format, is passed over."""
    from tools import paths

    from .session import AGENT_SEED
    for data in (*AGENT_SEED.glob("*/cache/104319"), *paths.LUCY_STATE.glob("cache/104319"),
                 *(paths.LUCY / "target" / "lucy-test-data" / "104319").glob("*"),
                 *Path("D:/Work/Coding/ORPHEUS/target/lucy-test-data/104319").glob("*")):
        try:
            maps = json.loads((data / "data" / "extracted_maps.json").read_text("utf-8"))
        except OSError:
            continue
        for guid in sorted(g for g, m in maps.items() if (m.get("Name") or "").lower() == name.lower()):
            number = int(guid.split(".")[0], 16)
            if all(_current(data / "collision" / f"{number:04X}{kind}") for kind in (".col", ".rays.col")):
                return data / "collision", number
    return None


def check(name, scenarios):
    """RuntimeError when a scenario on map `name` puts the player or a dummy into the map's geometry, off the floor
    or out of the player's sight, with the slot and the point. `scenarios`: (title, at, bots, hero) each. False when
    no collision cache of the map is at hand (nothing was checked)."""
    found = cache_of(name)
    if not found:
        return False
    problems = [f"{title}: {problem}" for title, at, bots, hero in scenarios
                for problem in scenario_problems(ground_at(str(found[0]), tuple(at), found[1]), at, bots, hero)]
    if problems:
        raise RuntimeError("bad scenario points:\n  " + "\n  ".join(problems))
    return True


def scenario_problems(ground, at, bots, hero=None):
    """The problems of one scenario: the player at `at` and its `bots` (tools.owprobe.scenario.Bot)."""
    out = ground.problems("the player", at, size=SIZES.get(hero, SIZE))
    for bot in bots:
        out += ground.problems(f"{bot.hero} (team {bot.team}, slot {bot.slot})", bot.at, None if bot.hidden else at,
                               SIZES.get(bot.hero, SIZE), bot.fire)
    points = [("the player", at, SIZES.get(hero, SIZE)[0]),
              *((f"{b.hero} (team {b.team}, slot {b.slot})", b.at, SIZES.get(b.hero, SIZE)[0]) for b in bots)]
    for index, (one, a, r) in enumerate(points):
        for other, b, s in points[:index]:
            if np.hypot(a[0] - b[0], a[2] - b[2]) < r + s:
                out.append(f"{one} at {list(a)} overlaps {other} at {list(b)}")
    return out


def main(argv=None):
    from .scenario import parse_bot, parse_vector
    from .survey import AT
    ap = argparse.ArgumentParser(prog="python -m tools.owprobe.ground", description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("files", nargs="*", help="hero scenario files (scenarios/heroes/*.json)")
    ap.add_argument("--map", default="Hanamura")
    ap.add_argument("--floor", type=parse_vector, action="append", default=[], help="print a point's floor and room")
    args = ap.parse_args(argv)
    found = cache_of(args.map)
    if not found:
        ap.error(f"no collision cache of {args.map}")
    for point in args.floor:
        ground = Ground(found[0], point, found[1])
        print(point, "floor", ground.floor(point), ground.problems("a body", point) or "open")
    bad = 0
    for path in args.files:
        data = json.loads(Path(path).read_text("utf-8"))
        for ability in data["abilities"]:
            at = tuple(ability.get("at", data.get("at", AT)))
            problems = scenario_problems(ground_at(str(found[0]), tuple(at), found[1]), at,
                                         [parse_bot(b) for b in ability.get("bots", ())], data["hero"])
            bad += bool(problems)
            for problem in problems:
                print(f"{data['hero']} / {ability['name']}: {problem}")
    print(f"{bad} scenarios with a bad point")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
