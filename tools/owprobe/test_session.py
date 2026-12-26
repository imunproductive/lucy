"""The session's watch for a player who is out of the match."""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from tools.owprobe.session import MatchWatch, Session

FOUND = b"INFO lobby{account=Researcher}: [MM] Match found: Hanamura, game server 127.0.0.1:3730, connection 1\n"
LEFT = b"INFO [game] match E281: Researcher left: his game closed its link\n"


class MatchWatchTest(unittest.TestCase):
    def test_a_leave_counts_after_the_limit_unless_a_new_match_follows(self):
        watch = MatchWatch("Researcher", 30.0)
        self.assertIsNone(watch.feed(FOUND + LEFT[:40], 0.0))
        self.assertIsNone(watch.feed(LEFT[40:], 10.0))  # the line is complete now: out since 10 s
        self.assertIsNone(watch.feed(b"", 39.9))
        self.assertEqual(watch.feed(b"", 40.0), "left: his game closed its link")
        self.assertIsNone(watch.feed(FOUND, 41.0))
        self.assertIsNone(watch.feed(b"", 100.0))

    def test_another_players_leave_does_not_count(self):
        watch = MatchWatch("Researcher", 0.0)
        self.assertIsNone(watch.feed(LEFT.replace(b"Researcher", b"Someone"), 0.0))

    def test_a_workshop_script_the_server_cant_open_ends_the_session_at_once(self):
        watch = MatchWatch("Researcher", 30.0, workshop=True)
        refused = b"WARN lobby{account=Researcher}: [WS] a.workshop: no map of its modes plays here\n"
        self.assertEqual(watch.feed(refused, 0.0), "got no match: no map of its modes plays here")

    def test_a_workshop_match_is_due_after_the_login(self):
        watch = MatchWatch("Researcher", 30.0, workshop=True)
        for _ in range(2):
            watch.logged_in(5.0)
        self.assertIsNone(watch.feed(b"", 34.9))
        self.assertEqual(watch.feed(b"", 35.0), "got no match after his login")
        found = MatchWatch("Researcher", 30.0, workshop=True)
        found.logged_in(5.0)
        self.assertIsNone(found.feed(FOUND, 20.0))
        found.logged_in(5.0)
        self.assertIsNone(found.feed(b"", 100.0))
        menus = MatchWatch("Researcher", 30.0)
        menus.logged_in(5.0)
        self.assertIsNone(menus.feed(b"", 100.0))


class SessionWatchTest(unittest.TestCase):
    def test_the_session_ends_its_game_and_reports_why(self):
        with tempfile.TemporaryDirectory() as folder:
            game = subprocess.Popen(["ping", "-n", "60", "127.0.0.1"], stdout=subprocess.DEVNULL)
            session = Session(menu_limit=0.0, log=lambda _: None, keep_state=True, team_lock=False)
            session.state, session.pid = Path(folder), game.pid
            (session.state / "play.log").write_bytes(FOUND + LEFT)
            try:
                session._watch_match()
                self.assertIsNotNone(game.wait(5))
                with self.assertRaisesRegex(RuntimeError, "out of the match: left: his game closed its link"):
                    session.__exit__(None, None, None)
            finally:
                game.kill()


class CrashTest(unittest.TestCase):
    def test_a_crash_window_of_the_install_ends_the_session_and_no_other_does(self):
        """BlizzardError.exe under the install's ErrorReporting is this game's; one elsewhere is another game's."""
        with tempfile.TemporaryDirectory() as folder:
            ping = Path(os.environ["SystemRoot"]) / "System32/PING.EXE"
            windows = []
            for place in ("other/ErrorReporting/x86", "game/ErrorReporting/x86"):
                program = Path(folder) / place / "BlizzardError.exe"
                program.parent.mkdir(parents=True)
                shutil.copy(ping, program)
                windows.append(subprocess.Popen([str(program), "-n", "60", "127.0.0.1"], stdout=subprocess.DEVNULL))
            game = subprocess.Popen(["ping", "-n", "60", "127.0.0.1"], stdout=subprocess.DEVNULL)
            session = Session(menu_limit=60.0, log=lambda _: None, keep_state=True, team_lock=False,
                              game=Path(folder) / "game/Overwatch.debug.exe")
            session.state, session.pid = Path(folder), game.pid
            (session.state / "play.log").write_bytes(FOUND)
            try:
                session._watch_match()
                self.assertIsNotNone(game.wait(5))
                self.assertIsNotNone(windows[1].wait(5))
                self.assertIsNone(windows[0].poll())
                with self.assertRaisesRegex(RuntimeError, f"crashed: .*_{game.pid}_"):
                    session.__exit__(None, None, None)
            finally:
                for process in (game, *windows):
                    process.kill()
                    process.wait(5)


if __name__ == "__main__":
    unittest.main()
