"""A Workshop scenario's summary and its start check."""
import json
import tempfile
import unittest
from pathlib import Path

from tools.owprobe.scenario import AIRBORNE, Bot, server_bodies, summarize, unsettled


def pose(body, frame, position, flags=0x0):
    return (f"DEBUG owner pose body={body} frame={frame} position={position} velocity=[0.0, 0.0, 0.0] "
            f"flags={flags:#x} parent=None local=None local_velocity=None began=[] ended=[] hook=[]")


def frame(index, frame_no, position, body=0xA0000101):
    return {"kind": "frame", "t": index * 0.01, "frame": frame_no, "body": body,
            "mover": {"frame": frame_no, "flags": 0, "grounded": True, "position": position,
                      "velocity": [0.0, 0.0, 0.0]}}


class SummaryTest(unittest.TestCase):
    def test_counts_accepted_corrections_hook_reads_and_the_server_client_gap(self):
        records = [
            {"kind": "text", "text": "trace starts (5 s)"},
            {"kind": "text", "text": "hook 3 correction"},
            {"kind": "text", "text": "hook 4 rollback"},
            {"kind": "text", "text": "hook 5 comparison"},
            {"kind": "text", "text": "hook 6 shot-result"},
            frame(0, 100, [1.0, 0.0, 1.0]),
            {"kind": "hit", "hook": 3, "thread": 1, "reads": [100]},
            # Only the low byte of rax is the gate's verdict; the second call had no record to compare.
            {"kind": "hit", "hook": 5, "thread": 1},
            {"kind": "return", "hook": 3, "thread": 1, "rax": 0x7FF700000001},
            {"kind": "hit", "hook": 3, "thread": 1, "reads": [100]},
            {"kind": "return", "hook": 3, "thread": 1, "rax": 0x100},
            {"kind": "hit", "hook": 4, "thread": 1},
            {"kind": "lost", "count": 7},
            frame(1, 101, [1.0, 0.0, 2.0]),
            {"kind": "hit", "hook": 6, "thread": 1, "reads": [7]},
            {"kind": "hit", "hook": 6, "thread": 1, "reads": [7]},
            {"kind": "hit", "hook": 6, "thread": 1, "reads": [13]},
            frame(2, 102, [1.0, 0.0, 3.0]),
        ]
        log = [
            "\x1b[2m2026-12-12T00:00:00Z\x1b[0m INFO [WS] s.workshop: 1 rules, modes [800000000000062], teams [6, 6]",
            pose("A0000201", 100, "[9.0, 0.0, 9.0]"),
            pose("A0000101", 100, "[1.0, 0.0, 1.0]"),
            pose("A0000101", 101, "[1.0, 0.5, 2.0]"),
            pose("A0000101", 102, "[1.0, 0.0, 3.1]"),
            "statescript graph 1D4F node Some(17): STU_D3CDCF04 -> plain state",
        ]
        with tempfile.TemporaryDirectory() as folder:
            events, play = Path(folder) / "events.jsonl", Path(folder) / "play.log"
            events.write_text("".join(json.dumps(r) + "\n" for r in records), encoding="utf-8")
            play.write_text("\n".join(log), encoding="utf-8")
            summary = summarize(events, play)
        self.assertEqual(summary["frames"], 3)
        self.assertEqual(summary["lost"], 7)
        self.assertEqual(summary["correction_returns"], 2)
        self.assertEqual(summary["compared_records"], 1)
        self.assertEqual(summary["accepted_corrections"], 1)
        self.assertEqual(summary["hooks"], {"shot-result": {"hits": 3, "reads": {"7": 2, "13": 1}}})
        position = summary["position"]
        self.assertEqual(position["body"], "A0000101")
        self.assertEqual(position["frames"], 3)
        self.assertEqual(position["first"], {"frame": 100, "client": [1.0, 0.0, 1.0], "server": [1.0, 0.0, 1.0],
                                             "distance": 0.0})
        self.assertEqual(position["last"]["distance"], 0.1)
        self.assertEqual(position["max"]["frame"], 101)
        self.assertEqual(position["max"]["distance"], 0.5)
        self.assertEqual(summary["workshop"], ["[WS] s.workshop: 1 rules, modes [800000000000062], teams [6, 6]"])
        self.assertEqual(summary["assumptions"], ["statescript graph 1D4F node Some(17): STU_D3CDCF04 -> plain state"])


class BodiesTest(unittest.TestCase):
    def test_each_body_the_player_possessed_meets_its_own_server_poses(self):
        mech, pilot = 0x80000100, 0xA0000101
        records = [frame(0, 100, [1.0, 0.0, 1.0], mech), frame(1, 101, [2.0, 0.0, 1.0], mech),
                   frame(2, 102, [2.0, 0.5, 1.0], pilot), frame(3, 103, [2.0, 0.25, 1.0], pilot)]
        # Both bodies have server poses all along; the mech stands on after she left it.
        log = [pose(body, number, position) for body, position in (("80000100", "[2.0, 0.0, 1.0]"),
                                                                  ("A0000101", "[2.0, 0.5, 1.0]"))
               for number in range(100, 104)]
        with tempfile.TemporaryDirectory() as folder:
            events, play = Path(folder) / "events.jsonl", Path(folder) / "play.log"
            events.write_text("".join(json.dumps(r) + "\n" for r in records), encoding="utf-8")
            play.write_text("\n".join(log), encoding="utf-8")
            summary = summarize(events, play)
        self.assertEqual([(b["body"], b["frames"], b["max"]["frame"], b["max"]["distance"])
                          for b in summary["bodies"]],
                         [("80000100", 2, 100, 1.0), ("A0000101", 2, 103, 0.25)])
        self.assertEqual(summary["position"], summary["bodies"][0])


class UnsettledTest(unittest.TestCase):
    AT = (5.5, 1.156, -3.078)
    BOT = Bot("Roadhog", (8.5, 1.156, 6.0))

    def mover(self, position, grounded=True):
        return {"grounded": grounded, "position": position}

    def bodies(self, bot_position, flags=0):
        return server_bodies("\n".join([pose("A0000101", 50, "[5.5, 1.156, -3.078]"),
                                        pose("A0000201", 49, "[0.0, 0.0, 0.0]"),
                                        pose("A0000201", 50, bot_position, flags)]))

    def test_a_player_and_bot_standing_at_their_points_start(self):
        # Points a little above the floor: the bodies landed on it (Hanamura's walkway is at y 0).
        self.assertEqual(unsettled(self.mover([5.6, 0.0, -3.0]), False, self.bodies("[8.5, 0.0, 6.0]"),
                                   "A0000101", self.AT, [self.BOT]), [])

    def test_a_dead_falling_or_misplaced_player_does_not_start(self):
        bodies = self.bodies("[8.5, 1.156, 6.0]")
        self.assertEqual(len(unsettled(self.mover([5.5, 1.156, -3.078]), True, bodies, "A0000101", self.AT)), 1)
        falling = unsettled(self.mover([5.5, -4.0, -3.078], grounded=False), False, bodies, "A0000101", self.AT)
        self.assertEqual(len(falling), 2)
        self.assertEqual(len(unsettled(None, False, bodies, "A0000101", self.AT)), 1)

    def test_a_bot_off_the_ground_or_away_from_his_point_does_not_start(self):
        here = self.mover([5.5, 1.156, -3.078])
        airborne = self.bodies("[8.5, 1.3, 6.0]", flags=AIRBORNE & 0x8)
        self.assertEqual(len(unsettled(here, False, airborne, "A0000101", self.AT, [self.BOT])), 1)
        away = self.bodies("[20.0, 1.156, 6.0]")
        self.assertEqual(len(unsettled(here, False, away, "A0000101", self.AT, [self.BOT])), 1)
        # The player's own body never stands in for a bot.
        mine = server_bodies(pose("A0000101", 50, "[8.5, 1.156, 6.0]"))
        self.assertEqual(len(unsettled(here, False, mine, "A0000101", None, [self.BOT])), 1)


if __name__ == "__main__":
    unittest.main()
