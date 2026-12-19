"""Linux: python3 scripts/smoke_native_second_entrance.py path/to/realworld_demo.

Revisit one witnessed place via different entrances in the shipped Icehouse
world. Use the normal player terminal; projection and replay only corroborate
what it showed. This is not a test of generated geography or autonomous actors.
"""

from pathlib import Path
import subprocess
import sys
import tempfile

from smoke_native_chart_cutoff import read_projection, replay, visit


ORIGIN = Path(__file__).resolve().parents[1] / "docs/examples/messenger.json"
GREETING = "Good morning."
RETURN = "I am back for my notebook."
AWAY = "Can you hear me from here?"


def spoken(state, words):
    return [u for u in state["utterances"].values()
            if u["speaker_ref"] == "player" and u["exact_text"] == words]


def main():
    demo = str(Path(sys.argv[1]).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="realworld-second-entrance-") as directory:
        root = Path(directory)
        parent, steps, circuit = (root / name for name in ("life", "steps", "circuit"))
        subprocess.run([demo, "init", "--session", str(parent), "--reviewed-world", str(ORIGIN)],
                       check=True, stdout=subprocess.DEVNULL)
        _, first = visit(demo, parent, ["/resume", "go Sunroom", f"/say {GREETING}",
                                        f"/fork {steps}", f"/fork {circuit}"])
        assert "你到了 Sunroom。" in first and "The windows catch the sun." in first, first
        before = read_projection(parent)
        [greeting] = spoken(before, GREETING)
        assert set(greeting["listener_refs"]) == {"host", "guest"}, greeting
        assert "Eli" in first and "Lou" in first and f"说：「{GREETING}」" in first, first

        for branch, waypoints in [(steps, ["Steps"]), (circuit, ["Icehouse", "Loft"])]:
            # Neither possible departure invents a shortcut back from the Icehouse.
            _, left = visit(demo, branch, ["/resume", *(f"go {place}" for place in waypoints)])
            for place in waypoints:
                assert f"你到了 {place}。" in left, left
            prior = read_projection(branch)
            opening, refusal = visit(demo, branch, ["/resume", f"/whisper Eli | {AWAY}"])
            assert f"你在 {waypoints[-1]}。" in opening and "从这里可通往 Sunroom。" in opening, opening
            assert "无法确认唯一在场的听者" in refusal and read_projection(branch) == prior, refusal

            _, back = visit(demo, branch, ["/resume", "go Sunroom"])
            assert "你到了 Sunroom。" in back and "The windows catch the sun." in back, back
            opening, addressed = visit(demo, branch, ["/resume", f"/whisper Eli | {RETURN}"])
            assert "你在 Sunroom。The windows catch the sun." in opening, opening
            assert f"你对Eli低声说：「{RETURN}」" in addressed, addressed
            state = read_projection(branch)
            [message] = spoken(state, RETURN)
            assert message["channel"] == "whisper" and message["listener_refs"] == ["host"], message
            assert not spoken(state, AWAY)
            assert replay(demo, branch)["player_view"]["location_id"] == "study"
            assert read_projection(branch) == state

        # The circuit has one extra ordinary MOVE; the fork did not manufacture
        # an arrival, a reply to the player, or a change in the parent.
        assert (int(read_projection(circuit)["sim_time_ms"])
                - int(read_projection(steps)["sim_time_ms"])) == 60_000
        assert read_projection(parent) == before and not spoken(before, RETURN)
        assert replay(demo, parent)["player_view"]["location_id"] == "study"
        print("Two entrances returned to Sunroom; Eli was reachable only after arrival. "
              "One extra move cost 60 s. Parent unchanged; zero live posts.")


if __name__ == "__main__":
    main()
