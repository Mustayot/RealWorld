"""Fail-closed validation scope and aggregate quality gate."""

import argparse
import os
import subprocess


ROOT_DOCS = {
    "AGENTS.md", "CHANGELOG.md", "CONTRIBUTING.md",
    "README.md", "README.zh-CN.md", "THIRD_PARTY_NOTICES.md",
}


def documentation_only(path):
    return path in ROOT_DOCS or (
        path.startswith("docs/")
        and not path.startswith("docs/evidence/")
        and path.lower().endswith(".md")
    )


def rust_required(raw_diff):
    """Classify a NUL-delimited git diff --raw --no-renames response."""
    if not raw_diff:
        return True
    if not raw_diff.endswith(b"\0"):
        raise ValueError("unterminated Git diff")
    entries = raw_diff[:-1].split(b"\0")
    if len(entries) % 2:
        raise ValueError("invalid Git diff record count")
    for header, raw_path in zip(entries[::2], entries[1::2]):
        fields = header.split()
        if len(fields) != 5 or not fields[0].startswith(b":"):
            raise ValueError("invalid Git diff header")
        old_mode, new_mode = fields[0][1:], fields[1]
        status = fields[4]
        if status not in (b"A", b"D", b"M"):
            return True
        if old_mode not in (b"000000", b"100644") or new_mode not in (
            b"000000", b"100644"
        ):
            return True
        if not documentation_only(raw_path.decode("utf-8")):
            return True
    return False


def determine_scope(base, head):
    if not base or not base.strip("0"):
        return True
    raw = subprocess.check_output(
        ["git", "diff", "--no-renames", "--raw", "-z", base, head, "--"]
    )
    subprocess.run(["git", "diff", "--check", base, head, "--"], check=True)
    return rust_required(raw)


def gate_passes(documentation, required, rust, release, audit, coverage):
    if documentation != "success":
        return False
    if required == "true":
        return rust == release == audit == coverage == "success"
    if required == "false":
        return rust == release == audit == coverage == "skipped"
    return False


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    scope = commands.add_parser("scope")
    scope.add_argument("base")
    scope.add_argument("head")
    gate = commands.add_parser("gate")
    for name in ("documentation", "required", "rust", "release", "audit", "coverage"):
        gate.add_argument(name)
    args = parser.parse_args()
    if args.command == "scope":
        required = str(determine_scope(args.base, args.head)).lower()
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            output.write(f"rust_required={required}\n")
        print(f"Rust validation required: {required}")
        return 0
    if gate_passes(
        args.documentation, args.required, args.rust, args.release, args.audit, args.coverage
    ):
        print("All applicable quality jobs succeeded.")
        return 0
    print(
        "Quality gate rejected:",
        f"documentation={args.documentation!r}, scope={args.required!r},",
        f"rust={args.rust!r}, release={args.release!r}, audit={args.audit!r}, "
        f"coverage={args.coverage!r}",
    )
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
