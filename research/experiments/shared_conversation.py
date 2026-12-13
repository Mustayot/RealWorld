"""Draft-only comparison for #141. Supply a default-feature realworld_demo.

The two lanes share only synthetic inputs and observations. Nothing produced by
the draft probe is ever dispatched. Semantic readings and questions are fixtures.
"""
from dataclasses import dataclass
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from shared_past import Constraints, Reading, consider


SHIFT = "Like last winter, I can cover tonight."
ANSWER = "I meant last winter. I look out the window."
CLAIM = "You saved me a seat last winter."
CORRECTION = "Sorry, I meant two winters ago."
OTHER = "I was quoting the play."
QUESTION = "Are you offering to cover tonight?"
HOLD = "时间停在这里，是否回应由你决定。"


@dataclass(frozen=True)
class Interpretation:
    reading: Reading
    # Equivalence classes of present commitments across supplied readings.
    commitments: tuple[str, ...]
    public_question: str | None = None


@dataclass(frozen=True)
class Draft:
    original: str
    question: str
    anchor: tuple


def anchor(status):
    # Diagnostic observations in a disposable session, not credentials.
    return tuple(status[key] for key in (
        "world_id", "branch_id", "open_head_digest", "open_run_epoch", "attempted_slots"
    ))


class Conversation:
    """One volatile prompt. Only re-interpretation inputs come out, not actions."""

    def __init__(self):
        self.pending = None

    def start(self, status, interpretation):
        self.pending = None
        reading = interpretation.reading
        if reading.speaker == "player" and len(set(interpretation.commitments)) > 1:
            question = interpretation.public_question
            if not question:
                raise ValueError("missing player-visible question")
            self.pending = Draft(reading.original, question, anchor(status))
        return self.pending

    def cancel(self):
        self.pending = None

    def follow_up(self, status, addressed, text):
        pending, self.pending = self.pending, None
        # A new line is never silently treated as assent or dropped on mismatch.
        if pending and addressed is pending and pending.anchor == anchor(status):
            return pending.original, text
        return (text,)


def compare_surfaces(status, interpretation, audience, *, eligible):
    """Keep private counterfactual rows out of the conversation, even for the issuer."""
    reading = interpretation.reading
    surfaces = []
    findings = []
    for exclusion in (None, (-12, -1), (-3, -1)):
        pending = Conversation().start(status, interpretation)
        host = Constraints(excluded_interval=exclusion)
        # Reuse #135's compatibility comparison hypothetically, not as
        # authorization. A pending commitment never reaches even this step.
        review = None
        if not pending:
            _, review = consider(reading, host, "narrow")
        findings.append("past" in (review or {}))
        # Only independently spoken testimony is heard. No stage directions,
        # eligibility flag, source, reason, or automatic action.
        words = (review or {}).get("speech")
        surfaces.append({
            person: {
                "question": pending.question if pending and person == "player" else None,
                "heard": (review["introduced_by"], words)
                if words and person in audience else None,
            }
            for person in ("player", "Lin", "Mira")
        })
    assert findings == [eligible, False, False]
    assert surfaces[0] == surfaces[1] == surfaces[2]
    return surfaces[0]


def compare_drafts(original, before, repeat, reopened, advanced):
    shift = Interpretation(Reading(original, "We shared a winter shift."),
                           ("recollection", "offer"), QUESTION)
    visit = Interpretation(Reading("I take our usual seat.", "We used to eat here."),
                           ("sit", "sit"))
    npc = Interpretation(Reading("I recall our lost deposit. " + CLAIM,
                                 "We lost a deposit.", CLAIM, speaker="Lin"),
                         ("recollection", "offer"))
    asked = compare_surfaces(before, shift, (), eligible=False)
    assert asked["player"]["question"] == QUESTION
    assert not asked["Lin"]["question"] and not asked["Mira"]["question"]
    assert not any(v["question"] or v["heard"]
                   for v in compare_surfaces(before, visit, (), eligible=True).values())
    heard = compare_surfaces(before, npc, ("player",), eligible=True)
    assert heard["player"] == {"heard": ("Lin", CLAIM), "question": None}
    assert not heard["Mira"]["heard"]

    desk = Conversation()
    first = desk.start(before, shift)
    assert desk.follow_up(before, first, ANSWER) == (original, ANSWER)
    assert desk.follow_up(before, first, ANSWER) == (ANSWER,)
    for stale in (repeat, dict(before, branch_id="sibling"),
                  dict(before, open_head_digest=advanced["open_head_digest"])):
        first = desk.start(before, shift)
        assert desk.follow_up(stale, first, ANSWER) == (ANSWER,)
    last = desk.start(repeat, shift)
    assert desk.follow_up(reopened, last, ANSWER) == (ANSWER,)
    first = desk.start(before, shift)
    desk.cancel()
    assert desk.follow_up(before, first, ANSWER) == (ANSWER,)
    old = desk.start(before, shift)
    new = desk.start(before, shift)
    assert old == new and old is not new
    assert desk.follow_up(before, old, ANSWER) == (ANSWER,)
    desk.start(before, shift)
    assert desk.follow_up(before, None, ANSWER) == (ANSWER,)
    print("Draft only:", QUESTION, "->", ANSWER)
    print("Incidental and NPC: no question. Three exclusion arms match per surface.")


def run(demo, command, root, lines=()):
    return subprocess.run(
        [demo, command, "--session", root], input="".join(line + "\n" for line in lines),
        check=True, stdout=subprocess.PIPE, encoding="utf-8", timeout=60,
    ).stdout


def play(demo, root, *commands):
    # Read only this fresh fixture's own reporting copy, never a supplied save.
    path = root / "transcript.jsonl"
    offset = path.stat().st_size if path.exists() else 0
    console = run(demo, "play", root, (*commands, "/quit"))
    with path.open("rb") as log:
        log.seek(offset)
        banner, *rows = [json.loads(line) for line in log]
    assert json.loads(banner["text"])["mode"] == "OFFLINE_FIXTURE"
    assert [row["text"] for row in rows[::2]] == [*commands, "/quit"]
    assert all(row["kind"] == "output" for row in rows[1::2])
    outputs = [json.loads(row["text"]) for row in rows[1::2]]
    assert outputs[-1]["status"] == "closed"
    return console, outputs[:-1]


def replay(demo, root):
    view = json.loads(run(demo, "replay", root))
    assert view["live_posts"] == 0
    return view


def said(out):
    assert out["player_action"] == "COMMUNICATE" and out["status"] == "Accepted"
    assert out["recipients"] == ["npc-a"]
    return out["event_id"]


def observe(demo, tmp):
    root, child = tmp / "parent", tmp / "child"
    run(demo, "init", root)
    screen, (initial, one, before, two, repeat) = play(
        demo, root, "/status", SHIFT, "/status", SHIFT, "/status")
    assert HOLD in screen and QUESTION not in screen
    assert before["attempted_slots"] + 1 == repeat["attempted_slots"]
    screen, (_, reopened, answer, final) = play(
        demo, root, "/resume", "/status", ANSWER, "/status")
    assert HOLD in screen.split(">", 1)[0] and SHIFT not in screen
    assert reopened["open_run_epoch"] != repeat["open_run_epoch"]
    for output, words in ((one, SHIFT), (two, SHIFT), (answer, ANSWER)):
        assert output["intent"]["original_text"] == words
        assert output["decision"]["kind"] == "idle" and output["event_id"] is None
        assert output["real_model_call"] is False
    for status in (initial, before, repeat, reopened, final):
        assert status["open_head_digest"] == initial["open_head_digest"]
        assert status["real_post_count"] == 0
    print("Demo: repeated input and fresh reply, no Open event; hold survives restart.")

    screen, (_, message, wait, fork, advanced) = play(
        demo, root, "/resume", "/say " + CLAIM, "wait 9 ms", f"/fork {child}", "/status")
    assert f"你对林岑说：「{CLAIM}」" in screen
    assert fork["common_history_open_seq"] == initial["open_seq"] + 2
    assert advanced["open_head_digest"] == fork["common_history_open_head_digest"]
    compare_drafts(one["intent"]["original_text"], before, repeat, reopened, advanced)

    _, (_, correction) = play(demo, root, "/resume", "/say " + CORRECTION)
    parent, (evidence, _) = play(demo, root, "/evidence", "/look")
    assert parent.index(CLAIM) < parent.index(CORRECTION) and OTHER not in parent
    ids = [said(message), wait["event_id"], said(correction)]
    assert [row["event"] for row in evidence["evidence"]] == ids
    assert all(not row["facts"] for row in evidence["evidence"])
    baseline = replay(demo, root)

    _, (other,) = play(demo, child, "/say " + OTHER)
    sibling, (local, _) = play(demo, child, "/evidence", "/look")
    assert CORRECTION not in sibling and OTHER in sibling
    assert local["evidence"][-1]["event"] == said(other)
    fork_view = replay(demo, child)
    assert fork_view["branch_id"] != baseline["branch_id"]
    assert replay(demo, root) == baseline and replay(demo, child) == fork_view
    print("Demo: parent testimony, gap and spoken correction; sibling remains separate.")
    # Measure rather than require today's fork limitation or local numbering.
    print("Sibling displays original:", CLAIM in sibling,
          "original event visible:", ids[0] in [row["event"] for row in local["evidence"]],
          "same local event ID for different lines:", said(other) == said(correction),
          "same receipt ID:", local["evidence"][-1]["receipt"] == evidence["evidence"][-1]["receipt"])


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2:
        raise SystemExit("Run with assertions enabled and a path to the offline Demo.")
    with TemporaryDirectory() as directory:
        observe(Path(sys.argv[1]).resolve(strict=True), Path(directory))
