"""Check outgoing Git changes and explicitly supplied publication material."""

import argparse
from pathlib import Path
import re
import subprocess
import sys


CREDENTIAL = re.compile(
    rb"-----BEGIN (?:OPENSSH |RSA |EC |DSA |ENCRYPTED )?PRIVATE KEY-----"
    rb"|(?<![A-Za-z0-9])(?:AKIA|ASIA)[A-Z0-9]{16}(?![A-Za-z0-9])"
    rb"|(?<![A-Za-z0-9])(?:gh[pousr]_|github_pat_|sk-proj-)[A-Za-z0-9_-]{20,}"
)


def git(*args):
    return subprocess.check_output(["git", "-c", "core.quotePath=false", *args], stderr=subprocess.DEVNULL)


def changed_material(label, command, read_blob):
    common = ("--no-ext-diff", "--no-textconv", "--no-renames")
    diff = git(*command, *common, "-U0", "--")
    added = (line[1:] for line in diff.splitlines() if line.startswith(b"+"))
    yield label, b"\n".join(added)
    stats = git(*command, *common, "--numstat", "-z", "--diff-filter=ACMRT", "--")
    for line in stats.split(b"\0"):
        if line.startswith(b"-\t-\t"):
            yield f"{label} binary", read_blob(line[4:].decode("utf-8"))


def outgoing_material(base):
    commits = git("rev-list", "--reverse", f"{base}..HEAD").decode("ascii").splitlines()
    for commit in commits:
        yield from changed_material(
            "outgoing commit changes", ("show", "--format=", "--first-parent", commit),
            lambda path: git("show", f"{commit}:{path}"),
        )
    yield "commit messages", git("log", "--format=%B", f"{base}..HEAD", "--")
    yield from changed_material(
        "staged changes", ("diff", "--cached", "HEAD"),
        lambda path: git("show", f":{path}"),
    )
    yield from changed_material(
        "working changes", ("diff",), lambda path: Path(path).read_bytes(),
    )


def rules_from(path):
    root = Path(git("rev-parse", "--show-toplevel").decode("utf-8").strip()).resolve()
    path = path.resolve()
    if path.is_relative_to(root):
        raise ValueError("Keep the private denylist outside the checkout.")
    return [line.strip().lower() for line in path.read_bytes().removeprefix(b"\xef\xbb\xbf").splitlines()
            if line.strip() and not line.lstrip().startswith(b"#")]


def findings(material, private_rules):
    names = []
    if CREDENTIAL.search(material):
        names.append("credential pattern")
    folded = material.lower()
    if any(rule in folded for rule in private_rules):
        names.append("private denylist")
    return names


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True, help="Pinned proposed public base SHA.")
    parser.add_argument("--private-denylist", type=Path, help="Operator-local literal matches.")
    parser.add_argument("--publication", type=Path, action="append", default=[],
                        help="Metadata, log, or extracted artifact file intended for publication.")
    args = parser.parse_args(argv)
    try:
        base = git("rev-parse", "--verify", "--end-of-options", f"{args.base}^{{commit}}").decode("ascii").strip()
        private_rules = rules_from(args.private_denylist) if args.private_denylist else []
        surfaces = list(outgoing_material(base))
        surfaces += [("publication input", p.name.encode("utf-8") + b"\n" + p.read_bytes())
                     for p in args.publication]
    except (OSError, ValueError, subprocess.CalledProcessError):
        print("Publication check could not read the selected inputs.", file=sys.stderr)
        return 2

    blocked = False
    for name, data in surfaces:
        for rule in findings(data, private_rules):
            print(f"Publication blocked in {name} ({rule}).", file=sys.stderr)
            blocked = True
    if blocked:
        return 1
    print(f"Publication check passed for {len(surfaces)} inputs.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
