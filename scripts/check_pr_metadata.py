"""Validate pull request metadata from an Actions event file."""

import argparse
import json
import sys
from pathlib import Path

from check_repository import PARSER, SUBJECT, valid_subject

REQUIRED_SECTIONS = ("Summary", "Validation")


def check_metadata(title, body):
    errors = []
    if not (SUBJECT.fullmatch(title) and valid_subject(title)):
        errors.append("PR title must use a descriptive Conventional Commits subject.")

    tokens = PARSER.parse(body)
    sections = {name: [] for name in REQUIRED_SECTIONS}
    active = None
    order = []
    for index, token in enumerate(tokens):
        if token.type == "heading_open" and token.level == 0:
            if token.tag in ("h1", "h2"):
                heading = tokens[index + 1].content
                active = heading if token.tag == "h2" and heading in sections else None
                if active:
                    sections[active].append(False)
                    order.append(active)
            continue
        if active is None:
            continue
        # Heading labels alone, HTML comments and blank template placeholders
        # are not section content. Fenced examples cannot create headings.
        if token.type == "inline" and index and tokens[index - 1].type == "heading_open":
            continue
        if token.type == "inline":
            meaningful = any(
                child.type in ("text", "code_inline") and child.content.strip()
                for child in (token.children or [])
            )
        else:
            meaningful = token.type in ("fence", "code_block") and bool(token.content.strip())
        if meaningful:
            sections[active][-1] = True

    for name, occurrences in sections.items():
        if len(occurrences) != 1:
            errors.append(f"PR description must contain exactly one level-two {name} heading.")
        elif not occurrences[0]:
            errors.append(f"PR description section {name} must contain nonempty content.")
    if len(order) == 2 and order != list(REQUIRED_SECTIONS):
        errors.append("PR description must place Summary before Validation.")
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("event", type=Path, help="Path to the pull request event JSON")
    args = parser.parse_args()
    try:
        event = json.loads(args.event.read_text(encoding="utf-8"))
        pr = event["pull_request"]
        title, body = pr["title"], pr["body"]
        if not isinstance(title, str) or (body is not None and not isinstance(body, str)):
            raise ValueError("invalid pull request metadata types")
        errors = check_metadata(title, body or "")
    except (OSError, ValueError, KeyError, TypeError):
        # Do not emit untrusted PR data into the Actions command/log channel.
        print("PR metadata check could not read a valid pull request event.", file=sys.stderr)
        return 2
    for error in errors:
        print(error, file=sys.stderr)
    if not errors:
        print("PR metadata structure passed; evidence still requires human review.")
    return int(bool(errors))


if __name__ == "__main__":
    sys.exit(main())
