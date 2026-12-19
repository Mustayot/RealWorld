"""Linux: python3 scripts/smoke_native_chart_cutoff.py path/to/realworld_demo.

Use only the shipped synthetic source and the normal offline product route.
"""

import errno
import json
import os
from pathlib import Path
import pty
import select
import sqlite3
import subprocess
import sys
import tempfile
import time


FIXTURE = Path(__file__).resolve().parents[1] / "docs/examples/source-review.json"
CHOICE = "把Blue countersign交给Ina"


def native_output(fd, until):
    needle = until.encode("utf-8")
    output = bytearray()
    deadline = time.monotonic() + 30
    while needle not in output:
        left = deadline - time.monotonic()
        if left <= 0 or not select.select([fd], [], [], left)[0]:
            raise AssertionError(f"Missing {until!r}: {output.decode('utf-8', 'replace')}")
        try:
            data = os.read(fd, 65536)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            data = b""
        if not data:
            raise AssertionError(f"Closed before {until!r}: {output.decode('utf-8', 'replace')}")
        output.extend(data)
    return output.decode("utf-8")


def visit(demo, save, lines):
    master, slave = pty.openpty()
    process = subprocess.Popen([demo, "visit", "--terminal", "xterm"],
                               stdin=slave, stdout=slave, stderr=slave,
                               env=dict(os.environ, TERM="xterm"))
    os.close(slave)
    try:
        native_output(master, "继续存档或分支")
        os.write(master, b"2\n")
        native_output(master, "已有存档或分支的目录")
        os.write(master, f"{save}\n".encode("utf-8"))
        opening = native_output(master, "按键时停止自动推进")
        os.write(master, b"/pace slow\r")
        native_output(master, "4000 毫秒")
        os.write(master, ("\r".join([*lines, "/quit"]) + "\r").encode("utf-8"))
        transcript = native_output(master, "已保存并退出")
        assert process.wait(timeout=5) == 0
        return opening, transcript
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        os.close(master)


def read_projection(save):
    with sqlite3.connect(f"file:{save / 'open.sqlite'}?mode=ro", uri=True) as db:
        return json.loads(db.execute("SELECT json FROM open_v1_projections WHERE id=0").fetchone()[0])


def owner(state):
    custody = [fact for fact in state["current_facts"].values()
               if fact["subject_ref"] == "blue" and fact["predicate"] == "ownership_transferred"
               and not fact["retired"]]
    assert len(custody) == 1, custody
    return custody[0]["object"]["value"]


def replay(demo, save):
    result = json.loads(subprocess.check_output([demo, "replay", "--session", str(save)]))
    assert result["live_posts"] == 0
    return result


def main():
    demo = str(Path(sys.argv[1]).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="realworld-chart-cutoff-") as directory:
        root = Path(directory)
        review_args = ["--input", str(FIXTURE), "--entry", "early"]
        review = json.loads(subprocess.check_output([demo, "source-review", *review_args]))
        compiled = subprocess.check_output([demo, "source-compile", *review_args,
                                            "--accept", review["accept"]])
        origin = root / "reviewed-origin.json"
        origin.write_bytes(compiled)
        parent, on_time, expired = (root / stem for stem in ("life", "at-cutoff", "after-cutoff"))
        subprocess.run([demo, "init", "--session", str(parent), "--reviewed-world", str(origin)],
                       check=True, stdout=subprocess.DEVNULL)

        # The simulator's seed consumes its own time coordinate. The
        # authored cutoff applies to elapsed time from the reviewed origin.
        initial_clock = int(read_projection(parent)["sim_time_ms"])
        source_origin = int(json.loads(compiled)["origin_ms"])
        assert source_origin == 500

        def source_time(projection):
            return source_origin + int(projection["sim_time_ms"]) - initial_clock

        visit(demo, parent, ["/resume", "wait 1000ms", f"/fork {on_time}", f"/fork {expired}"])
        departure = read_projection(parent)
        parent_replay = replay(demo, parent)
        assert source_time(departure) == 1500 and owner(departure) == "player", (departure["sim_time_ms"], owner(departure))
        for branch in (on_time, expired):
            fork_info = json.loads((branch / "world.json").read_text(encoding="utf-8"))
            assert int(fork_info["fork_origin"]["source_open_seq"]) == int(departure["seq"])
            assert fork_info["fork_origin"]["source_open_head_digest"] == departure["head_digest"]
            assert source_time(read_projection(branch)) == 1500

        give_opening, gave = visit(demo, on_time, ["/resume", CHOICE])
        late_opening, missed = visit(demo, expired, ["/resume", "wait 1ms", CHOICE])
        held = "你手里有Blue countersign。"
        transferred = "Blue countersign 转归Ina持有。"
        assert held in give_opening and held in late_opening, (give_opening, late_opening)
        assert transferred in gave and transferred not in missed, (gave, missed)
        assert "这次行动没有通过核验。" in missed, missed
        assert "离线模拟无法判断这次尝试" not in missed, missed

        a, b = map(read_projection, (on_time, expired))
        assert owner(a) == "ina" and owner(b) == "player", (owner(a), owner(b))
        assert source_time(a) == 1500 and source_time(b) == 1501
        # The expired branch keeps the exact wait and a typed attempt record,
        # but the rejected handoff has no committed world-effect operations.
        with sqlite3.connect(f"file:{expired / 'open.sqlite'}?mode=ro", uri=True) as db:
            records = [json.loads(row[0]) for row in db.execute(
                "SELECT json FROM open_v1_events ORDER BY CAST(seq AS INTEGER)"
            )]
        assert len(records) == 2
        wait, rejected = (row["normalized_changes"] for row in records)
        assert len(wait) == 1 and wait[0]["op"] == "action_wait"
        assert wait[0]["data"]["duration_ms"] == 1 and rejected == []
        assert int(a["seq"]) == int(departure["seq"]) + 1
        assert int(b["seq"]) == int(departure["seq"]) + 2
        for branch, retained in [(on_time, False), (expired, True)]:
            # The law changed the item outcome but did not determine whether
            # the player could set out for the garden after saving.
            _, travel = visit(demo, branch, ["/resume", "go Salt Garden"])
            assert "你到了 Salt Garden。" in travel, travel
            settled = read_projection(branch)
            cold, visible = visit(demo, branch, ["/look"])
            assert "你在 Salt Garden。" in cold, cold
            assert (held in visible) == retained, visible
            assert owner(settled) == ("player" if retained else "ina")
            assert read_projection(branch) == settled
            assert replay(demo, branch)["player_view"]["location_id"] == "garden"
        assert read_projection(parent) == departure and replay(demo, parent) == parent_replay
        print("Native public cutoff check: source time 1500 ms transferred; 1501 ms retained. Both cold arrivals persisted; parent unchanged; zero live posts.")


if __name__ == "__main__":
    main()
