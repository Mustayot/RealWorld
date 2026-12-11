"""Exercise the built Demo without credentials or live configuration."""

import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def transcript(session):
    return [json.loads(line) for line in
            (session / "transcript.jsonl").read_text(encoding="utf-8").splitlines()]


def check_explicit_pause(rows):
    # Quit independently pauses storage. Only the status after /pause and
    # before the first /quit proves that the explicit command took effect.
    command = None
    observations = []
    for row in rows:
        if row["kind"] == "input":
            command = row["text"].strip()
            if command == "/quit":
                break
        elif row["kind"] == "output" and command in {"/status", "/pause"}:
            observations.append((command, json.loads(row["text"])))
            command = None
    require([cmd for cmd, _ in observations] == ["/status", "/pause", "/status"],
            "explicit pause not observed between status checks before quit")
    before, acknowledgement, after = [result for _, result in observations]
    require(before.get("paused") is False and acknowledgement.get("status") == "paused"
            and after.get("paused") is True, "explicit pause did not pause the running writer")
    require(before.get("open_seq") is not None and after.get("open_seq") == before["open_seq"],
            "explicit pause changed the committed sequence")


def main():
    # Windows CI redirects stdout/stderr through a legacy code page by default.
    # The Demo emits UTF-8 Chinese text; keep both the pipe and logs UTF-8.
    sys.stdout.reconfigure(encoding="utf-8", errors="strict")
    sys.stderr.reconfigure(encoding="utf-8", errors="strict")
    executable = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="realworld-offline-smoke-") as directory:
        session = Path(directory) / "session"

        def run(command, input_text=None, *, target=session, expect_success=True):
            result = subprocess.run(
                [str(executable), command, "--session", str(target)],
                input=input_text, encoding="utf-8", errors="strict",
                capture_output=True, timeout=120, check=False,
            )
            print(result.stdout)
            if result.stderr:
                print(result.stderr, file=sys.stderr)
            require((result.returncode == 0) == expect_success,
                    f"{command} exited {result.returncode}, expected success={expect_success}")
            return result.stdout

        initialized = json.loads(run("init"))
        require(initialized["status"] == "initialized", "init did not initialize")
        run("play", "/look\n/wait\n/status\n/pause\n/status\n/quit\n")
        check_explicit_pause(transcript(session))
        run("play", "\ufeff/resume\n/wait\n/status\n/quit\n")
        rows = transcript(session)
        outputs = []
        for row in rows:
            if row["kind"] == "output":
                outputs.append(json.loads(row["text"]))
        require(all("error" not in result for result in outputs), "command error in transcript")
        rounds = [result for result in outputs if "actors_stepped" in result]
        require(len(rounds) >= 2 and all(result["actors_stepped"] == 5 for result in rounds),
                "two five-NPC rounds were not committed")
        require(any(result.get("status") == "running" for result in outputs), "resume failed")
        statuses = [result for result in outputs if "open_seq" in result and "real_post_count" in result]
        require(bool(statuses), "no status output")
        status = statuses[-1]
        require(status["mode"] == "OFFLINE_FIXTURE", "not in offline fixture mode")
        require(status["real_post_count"] == 0 and status["http_response_count"] == 0,
                "offline session recorded network responses")
        require(status["paused"] is False, "writer remained paused after resume")
        replay = json.loads(run("replay"))
        require(replay["mode"] == "REPLAY" and replay["live_posts"] == 0, "non-offline replay")
        require(replay["replayed_seq"] >= status["open_seq"] > 0, "replay lost committed history")
        # Replay must not silently initialize a lost history. Use disposable
        # copies so both commands encounter the original missing/empty state.
        for command in ("replay", "play"):
            for empty in (False, True):
                broken = Path(directory) / f"{command}-{'empty' if empty else 'missing'}"
                shutil.copytree(session, broken, ignore=shutil.ignore_patterns("open.sqlite*"))
                database = broken / "open.sqlite"
                if empty:
                    database.touch()
                run(command, "/status\n/quit\n" if command == "play" else None,
                    target=broken, expect_success=False)
                if empty:
                    require(database.read_bytes() == b"", f"{command} initialized an empty file")
                else:
                    require(not database.exists(), f"{command} created a lost history")

        child = Path(directory) / "fork"
        run("play", f"/resume\n/fork {child}\n/quit\n")
        fork_replay = json.loads(run("replay", target=child))
        require(fork_replay["branch_id"] != replay["branch_id"], "fork reused parent branch")
        require(fork_replay["replayed_seq"] == replay["replayed_seq"], "fork lost common head")
        require(fork_replay["live_posts"] == 0, "fork replay used the provider")
        require(fork_replay["player_view"]["location_receipt"] is not None,
                "fork replay lost the inherited player location receipt")
        print("Offline Demo smoke test passed.")


if __name__ == "__main__":
    main()
