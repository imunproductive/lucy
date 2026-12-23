"""The integrator's merges: land agent branches on main, then run the batch suites.

    python tools/integrate.py land <branch>...   # merge each, check it, push it; stop at the first failure
    python tools/integrate.py land --together <branch>...   # merge all, then check and push once
    python tools/integrate.py check              # the per-merge checks on main as it is
    python tools/integrate.py batch              # test-slow and test-dpk on main as it is

Every command works on the main checkout (wherever this copy of the script runs from) and builds into
its own target folder, `../lucy-wt/target-mainline`: no agent builds there (a foreign build once left a
stale lucy-wire artifact that broke the DPK tier). `land` merges with `--no-ff`, runs the per-merge
checks (fmt, clippy, the unit and doc tests, test-game) and pushes main when all pass. A conflict
aborts the merge; a failed check leaves the merge commit unpushed on main for you to look at, and
`land` refuses to start again until it is pushed or gone.
`batch` runs the suites AGENTS.md leaves to the integrator after a batch of merges.

The unit tests run without LUCY_GAME_DIR, as on a machine without the game: a game-install test that
lacks its `#[ignore]` then fails here instead of passing unnoticed (2026-12-12).

Logs go to LUCY_INTEGRATE_LOGS (default D:/Temp/lucy-integrate), one per step, named by main's commit;
they are disposable. Settings: LUCY_GAME (the install, as in tools/paths.py), LUCY_DPK_ARCHIVE,
LUCY_INTEGRATE_JOBS (default 6, the build jobs and test threads).
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

REPO = Path(
    subprocess.run(
        ["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
        cwd=Path(__file__).resolve().parent,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
).parent
TARGET = REPO.parent / "lucy-wt" / "target-mainline"
LOGS = Path(os.environ.get("LUCY_INTEGRATE_LOGS", "D:/Temp/lucy-integrate"))
GAME = os.environ.get("LUCY_GAME", "D:/Work/Research/Overwatch/game")
DPK_ARCHIVE = os.environ.get("LUCY_DPK_ARCHIVE", "D:/Downloads/brave/personal/dfp-archive")
JOBS = os.environ.get("LUCY_INTEGRATE_JOBS", "6")

# The lines worth printing from a test log: nextest's summaries and its failures.
SUMMARY = re.compile(r"^\s+(Summary|FAIL|ABORT|TIMEOUT) ")


def git(*args: str, check: bool = True) -> subprocess.CompletedProcess:
    result = subprocess.run(["git", *args], cwd=REPO, capture_output=True, text=True)
    if check and result.returncode != 0:
        sys.exit(f"git {' '.join(args)} failed:\n{result.stderr.strip()}")
    return result


def head() -> str:
    return git("rev-parse", "--short=8", "HEAD").stdout.strip()


def environment(game: bool) -> dict[str, str]:
    env = dict(os.environ)
    env.update(
        CARGO_TARGET_DIR=str(TARGET),
        CARGO_INCREMENTAL="0",
        CARGO_BUILD_JOBS=JOBS,
        RUST_TEST_THREADS=JOBS,
    )
    if not game:
        env.pop("LUCY_GAME_DIR", None)
        env.pop("LUCY_DPK_ARCHIVE", None)
    return env


def step(name: str, recipe: list[str], game: bool = False) -> bool:
    """Run one `just` recipe into its log; print its exit and summary lines."""
    LOGS.mkdir(parents=True, exist_ok=True)
    log = LOGS / f"{head()}-{name}.log"
    with log.open("w", encoding="utf-8", errors="replace") as out:
        code = subprocess.run(
            ["just", *recipe], cwd=REPO, env=environment(game), stdout=out, stderr=subprocess.STDOUT
        ).returncode
    print(f"{name} exit={code}", flush=True)
    lines = log.read_text(encoding="utf-8", errors="replace").splitlines()
    for line in dict.fromkeys(line for line in lines if SUMMARY.match(line)):
        print(line, flush=True)
    if code:
        print(f"  log: {log}", flush=True)
    return code == 0


def checks() -> bool:
    """The per-merge checks; stops at the first failure."""
    return (
        step("fmt", ["fmt-check"])
        and step("clippy", ["lint"])
        and step("unit", ["test"])
        and step("game", ["test-game", GAME], game=True)
    )


def land(args: argparse.Namespace) -> None:
    if git("status", "--porcelain", "--untracked-files=no").stdout.strip():
        sys.exit("refusing: main has uncommitted changes")
    git("fetch", "-q", "origin", "main")
    if unpushed := git("log", "--oneline", "origin/main..main").stdout.strip():
        sys.exit(f"refusing: main has commits that were never pushed, maybe a merge that failed its checks:\n{unpushed}")
    groups = [args.branches] if args.together else [[branch] for branch in args.branches]
    for group in groups:
        for branch in group:
            print(f"=== {branch}", flush=True)
            merge = git("merge", "--no-ff", "--no-edit", branch, check=False)
            if merge.returncode != 0:
                conflicts = git("diff", "--name-only", "--diff-filter=U").stdout.split()
                git("merge", "--abort", check=False)
                sys.exit(f"CONFLICT merging {branch} (merge aborted): {' '.join(conflicts) or merge.stderr.strip()}")
            print(git("log", "--oneline", "-1").stdout.strip(), flush=True)
        if not checks():
            sys.exit(f"STOPPED at {' '.join(group)}: the merge {head()} stays on main, unpushed")
        git("push", "-q", "origin", "main")
        print(f"pushed {head()}", flush=True)
    print("LAND DONE", flush=True)


def check(_: argparse.Namespace) -> None:
    print(git("log", "--oneline", "-1").stdout.strip(), flush=True)
    sys.exit(0 if checks() else 1)


def batch(_: argparse.Namespace) -> None:
    print(git("log", "--oneline", "-1").stdout.strip(), flush=True)
    slow = step("slow", ["test-slow", GAME], game=True)
    dpk = step("dpk", ["test-dpk", GAME, DPK_ARCHIVE], game=True)
    sys.exit(0 if slow and dpk else 1)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    command = commands.add_parser("land", help="merge, check and push each branch in turn")
    command.add_argument("branches", nargs="+")
    command.add_argument("--together", action="store_true", help="check and push once, after merging all")
    command.set_defaults(run=land)
    commands.add_parser("check", help="the per-merge checks on main").set_defaults(run=check)
    commands.add_parser("batch", help="test-slow and test-dpk on main").set_defaults(run=batch)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
