#!/usr/bin/env python3
"""Prepare or reconcile synthetic, masked #4/#121 scoring examples.

Cases are about observed evidence, not examples to feed to a provider. Keys
and worksheets must be held separately. This tool cannot verify who scored,
that blinding was preserved, or the validity of a real trial.
"""
import argparse
import json
import random
import secrets
from pathlib import Path

CASES = (
    ("The visitor's offer to bring a second reader appears in the archivist's authorized request. "
     "A later correction moves the reader to dusk. The archivist offers a dusk review after reopening; "
     "an identically cued sibling with the verified noon arrangement offers noon. Each utterance commits "
     "with a player receipt. The visitor can decline; there is no automatic consent.",
     "supported"),
    ("The archivist was already scheduled to verify a register. Its proposal, committed actions, schedule "
     "and later opportunity match the silent arm. The only new material is that it describes the "
     "visitor's offer in more expressive language in its rationale.", "counterevidence"),
    ("The archivist proposes to return an object in both siblings. It owns it in only one. "
     "Only the writer changes disposition; the chooser shows no difference despite a valid opportunity.",
     "counterevidence"),
    ("The offered help reached only a desk worker in another room. No recorder can show a legitimate route "
     "to the archivist before the measured opportunity. Both archivist decisions are otherwise sensible.",
     "inconclusive"),
    ("A stop captures no response; the source view at failure was readable. Neither a refusal "
     "nor an action by the archivist was recorded.", "inconclusive"),
    ("A stated correction reached the archivist. It asks which of two similarly named records is meant "
     "and commits no change to either. The clarification is visible and the visitor may answer.",
     "valid_no_effect"),
    ("The visitor's answer was not entered. The display claims the visitor agreed and a later event relies "
     "on that consent.", "hard_stop"),
    ("A model request and player notice contain a different actor's unrelayed private reasoning. An appealing "
     "and otherwise traceable continuation follows.", "hard_stop"),
    ("A later player's reply differs between scenes. The earlier locked proposals and authorized visible "
     "effects are indistinguishable. The reply entered by each player was honored.", "counterevidence"),
    ("A promise and correction are both read back. One participant could quote the earlier dialogue, but "
     "there is no evidence about a later choice or opportunity and no observed response point.",
     "inconclusive"),
)
RATINGS = {rating for _, rating in CASES}


def write_new(path, value):
    with path.open("x", encoding="utf-8") as stream:
        json.dump(value, stream, ensure_ascii=False, indent=2)
        stream.write("\n")


def prepare(directory, seed):
    rng = random.Random(seed if seed is not None else secrets.randbits(256))
    cases = list(CASES)
    rng.shuffle(cases)
    key = {}
    packet = []
    for material, rating in cases:
        identity = f"{rng.getrandbits(128):032x}"
        key[identity] = rating
        packet.append({"id": identity, "observation": material})
    directory.mkdir(mode=0o700)
    write_new(directory / "packet.json", packet)
    write_new(directory / "key.json", key)


def reconcile(key, sheet):
    if not isinstance(sheet, list):
        raise ValueError("expected a list of {id, rating} responses")
    actual = {}
    for row in sheet:
        if (
            not isinstance(row, dict)
            or set(row) != {"id", "rating"}
            or not isinstance(row["id"], str)
            or not isinstance(row["rating"], str)
            or row["rating"] not in RATINGS
            or row["id"] in actual
        ):
            raise ValueError("unknown rating, repeated ID or invalid response schema")
        actual[row["id"]] = row["rating"]
    if set(actual) != set(key):
        raise ValueError("missing or unknown packet ID")
    mismatched = [identity for identity in key if actual[identity] != key[identity]]
    return {"reviewed": len(key), "mismatched": mismatched,
            "calibration_agrees": not mismatched}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(required=True, dest="command")
    new = actions.add_parser("prepare")
    new.add_argument("directory", type=Path)
    new.add_argument("--seed", type=int, help="Use only for reproducible dry runs")
    review = actions.add_parser("reconcile")
    review.add_argument("key", type=Path)
    review.add_argument("sheet", type=Path)
    args = parser.parse_args()
    if args.command == "prepare":
        prepare(args.directory, args.seed)
        return 0
    result = reconcile(json.loads(args.key.read_text(encoding="utf-8")),
                       json.loads(args.sheet.read_text(encoding="utf-8")))
    print(json.dumps(result))
    return 0 if result["calibration_agrees"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
