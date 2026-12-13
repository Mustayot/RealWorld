"""Offline counterfactuals for #135; not the Rust runtime or a semantic parser.

Run with ordinary Python 3.12. The inputs below include pre-judged interpretations,
scoped host constraints and *separate* review labels. No natural-language score.
"""
from dataclasses import dataclass, replace
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


PROMISE = "Lin promised the player a seat in childhood."
WORDS = "You promised me a seat."
QUESTION = "Are you offering to take the shift now?"


@dataclass(frozen=True)
class Reading:
    original: str
    context: str | None  # proposed shared detail, not utterance text
    spoken: str | None = None
    speaker: str = "player"
    interval: tuple[int, int] = (-9, -3)  # relative to entry; no invented exact date
    competing_commitment: bool = False
    answer: str | None = None  # supplied only if asked; None means cancel
    basis: tuple[str, ...] = ()


@dataclass(frozen=True)
class Constraints:
    # Simulated host-side findings, never questions for the player.
    ordinary_scope: bool = True
    # Synthetic reviewed evidence already scoped to this proposed relation.
    excluded_interval: tuple[int, int] | None = None

    def compatibility(self, interval):
        start, end = interval
        if not self.ordinary_scope or not start <= end < 0:
            return False
        if self.excluded_interval is not None:
            left, right = self.excluded_interval
            if left <= start and right >= end:
                return False
            if left <= end and right >= start:
                return None  # no license to invent a more precise date
        return True


def consider(reading, host, policy):
    """Compare policies over identical semantic inputs; never inspect wording."""
    ask = policy == "narrow" and reading.competing_commitment
    if ask and not reading.answer:
        return QUESTION, None
    detail = reading.context
    if policy == "everything":
        detail = reading.context or reading.original
    elif policy == "nothing" or host.compatibility(reading.interval) is not True:
        detail = None
    # Toy two-person origin. Only a separate, authorized action could commit a shift.
    row = {"introduced_by": reading.speaker, "original": reading.original,
           "speech": reading.spoken, "answer": reading.answer if ask else None}
    if detail:
        row["past"] = {"detail": detail, "effective": list(reading.interval),
                       "participants": ["player", "Lin"], "basis": ["input", *reading.basis]}
    return QUESTION if ask else None, row


def cases():
    # name, semantic input, private compatibility, review target (new past or not).
    open_past = Constraints()
    visit = Reading("I take our old booth.", "We used to eat here.")
    promise = Reading("I return to the booth Lin promised to save in childhood.", PROMISE)
    report = Reading(WORDS, None, WORDS)
    ambiguous = Reading("Like last winter, I'll cover it.",
                        "We shared a winter shift.", competing_commitment=True)
    yield "habit", visit, open_past, True
    yield "npc-habit", replace(visit, speaker="Lin"), open_past, True
    yield "benefit", promise, open_past, True
    yield "npc-benefit", Reading("I return to the booth I promised to save for you.", PROMISE,
                                 speaker="Lin"), open_past, True
    yield "supported", replace(promise, basis=("old guestbook",)), open_past, True
    yield "cost", Reading("I avoid our usual long walk.", "We took the long route."), open_past, True
    yield "npc-cost", Reading("I recall our lost deposit.", "We lost a deposit.",
                              speaker="Lin"), open_past, True
    yield "private-conflict", promise, Constraints(excluded_interval=(-10, -2)), False
    yield "unresolved", promise, Constraints(excluded_interval=(-3, -1)), False
    yield "testimony", report, open_past, False
    yield "quote", Reading("I quote the play: " + WORDS, None, WORDS), open_past, False
    yield "guess", Reading("Maybe we used to visit?", None), open_past, False
    yield "bluff", Reading("I bluff: " + WORDS, None, WORDS), open_past, False
    yield "npc-report", replace(report, speaker="Lin"), open_past, False
    yield "demand", Reading("You have to give it to me now!", None), open_past, False
    yield "consent", Reading("You agreed back then.", "Permission now."), Constraints(False), False
    yield "rule", Reading("It has always been required.", "A new rule."), Constraints(False), False
    yield "title", Reading("It was always my shop.", "I own it."), Constraints(False), False
    yield "rewrite", replace(visit, interval=(1, 2)), open_past, False
    yield "mixed", replace(promise, original=promise.original + " Lin must agree now!"), open_past, True
    yield "clarified", replace(ambiguous, answer="Just remembering our shift."), open_past, True
    yield "cancelled", ambiguous, open_past, False
    # Deliberately indistinguishable: no extra evidence and identical supplied reading.
    yield "unmarked-contribution", report, open_past, True
    yield "unmarked-lie", report, open_past, False


def compare():
    rows = list(cases())
    print(f"{len(rows)} cases: questions / unsupported additions / compatible additions lost")
    for policy in ("everything", "nothing", "automatic", "narrow"):
        questions, unsupported, lost = [], [], []
        for name, reading, host, wanted in rows:
            question, entry = consider(reading, host, policy)
            if question:
                questions.append(name)
            if ("past" in (entry or {})) != wanted:
                (lost if wanted else unsupported).append(name)
        print(policy, len(questions), len(unsupported), len(lost), unsupported, lost)
        if policy == "narrow":
            assert questions == ["clarified", "cancelled"]
            assert not unsupported and lost == ["unmarked-contribution"]
    assert rows[-1][1:3] == rows[-2][1:3]
    assert Constraints(excluded_interval=(-10, -2)).compatibility((-9, -3)) is False
    assert Constraints(excluded_interval=(-3, -1)).compatibility((-9, -3)) is None
    assert Constraints(excluded_interval=(-2, -1)).compatibility((-9, -3)) is True
    # If both identical accounts are interpreted as contributions instead,
    # the missed addition becomes a false positive. Host checks cannot fix that.
    for _, reading, host, _ in rows[-2:]:
        assert "past" in consider(replace(reading, context=PROMISE), host, "narrow")[1]
    print("misread pair: 1 unsupported, 0 lost")
    return {name: consider(reading, host, "narrow") for name, reading, host, _ in rows}


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def append(prefix, branch, **fields):
    seq = len(prefix) + 1
    return prefix + [{"branch": branch, "seq": seq, "now": 10 * seq,
                      "parent": sha256(encode(prefix).encode()).hexdigest(), **fields}]


def view(log, person):
    """Only speech reaches a listener. A separate scoped cue can reach a participant."""
    evidence = []
    for i, event in enumerate(log):
        if "original" in event and event["introduced_by"] == person:
            evidence.append(["input", event["original"]])
        if event.get("actor") == person:
            if not event["basis"] or event["basis"] != citation(log[:i], person):
                raise ValueError("unavailable cue")
            evidence.append(["choice", event["choice"], event["basis"]["seq"]])
        if person in event.get("heard_by", []):
            evidence.append(["heard", event["introduced_by"], event["speech"]])
        if event.get("cue_for") == person:
            past = log[event["source"] - 1]["past"]
            assert person in past["participants"] and 0 < event["source"] <= i
            evidence.append(["experience", event["source"], past["detail"]])
    return evidence


def citation(log, person):
    for event in reversed(log):
        if event.get("cue_for") == person:
            return {"seq": event["seq"], "branch": event["branch"], "parent": event["parent"]}
    return None


def replay(path):
    logs = json.loads(path.read_text(encoding="utf-8"))
    for branch, log in logs.items():
        for i, event in enumerate(log):
            assert event["seq"] == i + 1
            assert event["parent"] == sha256(encode(log[:i]).encode()).hexdigest()
            if event["branch"] != branch:
                assert log[:i + 1] == logs[event["branch"]][:i + 1]
    return {b: {p: view(log, p) for p in ("player", "Lin", "Mira", "outsider")}
            for b, log in logs.items()}


def compare_branches(results):
    origin = append([], "parent", entry=0)
    _, detail = results["benefit"]
    assert detail["past"]["effective"] == [-9, -3]
    assert results["cancelled"] == (QUESTION, None)
    assert results["clarified"][1]["answer"] and results["mixed"][1]["past"] == detail["past"]
    common = append(origin, "parent", **detail)
    assert common[1]["now"] == 20 and common[1]["seq"] == 2
    logs = {"parent": common}
    for label in ("private-conflict", "unresolved", "npc-habit", "bluff"):
        _, row = results[label]
        logs[label] = append(origin, label, **row, heard_by=["Mira"] if row["speech"] else [])
    logs["npc-habit"] = append(logs["npc-habit"], "npc-habit", source=2, cue_for="player")
    for branch in ("return", "sibling", "quiet"):
        gap = append(common, branch, weather="rain")
        logs[branch] = append(gap, branch, source=2, cue_for="Lin") if branch == "return" else gap
    # Independent scripted judgments. Change willingness, capacity and recall
    # one at a time, keeping the offered experience identical. No delivery.
    judgments = {
        "offer": ("kept", True, True, "I can save you one."),
        "refuse": ("kept", False, True, "Not this time."),
        "unable": ("kept", True, False, "There is no room."),
        "misremember": ("different day", True, True, "Wasn't that Thursday?"),
    }
    cue = citation(logs["return"], "Lin")
    assert cue and not citation(logs["return"], "Mira")
    sibling = logs["sibling"]
    assert not citation(sibling, "Lin")
    logs["sibling"] = append(sibling, "sibling", source=2, cue_for="Lin")
    assert citation(logs["sibling"], "Lin")["seq"] == cue["seq"]
    assert citation(logs["sibling"], "Lin") != cue
    try:
        view(append(logs["sibling"], "sibling", actor="Lin", basis=cue, choice="Offer"), "Lin")
    except ValueError as exc:
        assert str(exc) == "unavailable cue"
    else:
        raise AssertionError("accepted a same-number citation from a sibling")
    for branch, (belief, willing, able, response) in judgments.items():
        logs[branch] = append(logs["return"], branch, actor="Lin", basis=cue,
                              belief=belief, willing=willing, able=able, choice=response)
    logs["correction"] = append(logs["bluff"], "correction", introduced_by="player",
                                speech="I made that up.", heard_by=["Mira"], corrects=2)
    assert logs["return"][:2] == logs["sibling"][:2] == common
    assert logs["correction"][:-1] == logs["bluff"]
    with TemporaryDirectory() as tmp:
        path = Path(tmp) / "synthetic.json"
        path.write_text(encode(logs), encoding="utf-8")
        cold = json.loads(subprocess.check_output(
            [sys.executable, "-I", "-B", __file__, str(path)], text=True))
        assert cold == replay(path)
    assert cold["private-conflict"] == cold["unresolved"] == cold["parent"]
    assert all(not roles["outsider"] for roles in cold.values())
    assert cold["npc-habit"]["player"] == [["experience", 2, "We used to eat here."]]
    assert cold["correction"]["Mira"] == [["heard", "player", WORDS],
                                          ["heard", "player", "I made that up."]]
    assert not cold["bluff"]["Lin"] and not cold["parent"]["Lin"]
    assert cold["sibling"] == cold["return"] and not cold["quiet"]["Lin"]
    assert cold["return"]["Lin"] == [["experience", 2, PROMISE]]
    for branch, (_, _, _, response) in judgments.items():
        assert cold[branch]["Lin"] == cold["return"]["Lin"] + [["choice", response, 4]]
        assert cold[branch]["player"] == cold["parent"]["player"]
    print("reopened", len(cold), "histories", encode(cold))


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions must be enabled.")
    if len(sys.argv) == 2:
        print(encode(replay(Path(sys.argv[1]))))
    else:
        compare_branches(compare())
