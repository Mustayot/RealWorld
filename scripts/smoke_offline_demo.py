"""Exercise the built Demo without credentials or live configuration."""

import json
import subprocess
import sys
import tempfile
from pathlib import Path


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def main():
    # Windows CI redirects stdout/stderr through a legacy code page by default.
    # The Demo emits UTF-8 Chinese text; keep both the pipe and logs UTF-8.
    sys.stdout.reconfigure(encoding="utf-8", errors="strict")
    sys.stderr.reconfigure(encoding="utf-8", errors="strict")
    executable = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="realworld-offline-smoke-") as directory:
        session = Path(directory) / "session"

        def run(command, input_text=None):
            result = subprocess.run(
                [str(executable), command, "--session", str(session)],
                input=input_text, encoding="utf-8", errors="strict",
                capture_output=True, timeout=120, check=False,
            )
            print(result.stdout)
            if result.stderr:
                print(result.stderr, file=sys.stderr)
            require(result.returncode == 0, f"{command} exited {result.returncode}")
            return result.stdout

        initialized = json.loads(run("init"))
        require(initialized["status"] == "initialized", "init did not initialize")
        run("play", "/look\n/wait\n/pause\n/quit\n")
        run("play", "\ufeff/resume\n/wait\n/status\n/quit\n")
        rows = [json.loads(line) for line in
                (session / "transcript.jsonl").read_text(encoding="utf-8").splitlines()]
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
        print("Offline Demo smoke test passed.")


if __name__ == "__main__":
    main()
