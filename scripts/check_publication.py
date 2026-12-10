"""Check outgoing Git changes and explicitly supplied publication material."""

import argparse
import os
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


def nul_items(raw):
    return raw.rstrip(b"\0").split(b"\0") if raw else []


def changed_material(label, command, read_blob):
    paths = nul_items(git(*command, "--no-ext-diff", "--no-textconv", "--no-renames",
                          "--name-status", "-z", "--"))
    for status, path in zip(paths[::2], paths[1::2], strict=True):
        yield f"{label} path", path
        if status in (b"A", b"M", b"T"):
            yield f"{label} postimage", read_blob(path.decode("utf-8"))
        elif status != b"D":
            raise ValueError("Unresolved Git change.")


def worktree_blob(root, name):
    path = root / name
    if not path.parent.resolve().is_relative_to(root):
        raise ValueError("Changed path leaves the checkout.")
    return os.fsencode(os.readlink(path)) if path.is_symlink() else path.read_bytes()


def outgoing_material(base, root):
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
    yield from changed_material("working changes", ("diff",), lambda name: worktree_blob(root, name))
    for path in nul_items(git("ls-files", "--full-name", "--others", "--exclude-standard", "-z")):
        yield "untracked path", path
        yield "untracked postimage", worktree_blob(root, path.decode("utf-8"))


def tracked_material(tree):
    for item in nul_items(git("ls-tree", "--full-tree", "-r", "-z", tree)):
        info, path = item.split(b"\t", 1)
        _, kind, object_id = info.split(b" ")
        yield "tracked tree path", path
        if kind == b"blob":
            yield "tracked tree contents", git("cat-file", "blob", object_id.decode("ascii"))


def rules_from(path, root):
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


def revision(value):
    return git("rev-parse", "--verify", "--end-of-options", f"{value}^{{commit}}").decode("ascii").strip()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", help="Pinned proposed public base SHA.")
    parser.add_argument("--audit-tree", nargs="?", const="HEAD", help="Scan every tracked file at this revision.")
    parser.add_argument("--private-denylist", type=Path, help="Operator-local literal matches.")
    parser.add_argument("--private-env", action="append", default=[],
                        help="Environment variable containing a private literal to check without writing it to disk.")
    parser.add_argument("--publication", type=Path, action="append", default=[],
                        help="Metadata, log, or extracted artifact file intended for publication.")
    args = parser.parse_args(argv)
    if not (args.base or args.audit_tree):
        parser.error("Select --base, --audit-tree, or both.")
    try:
        root = Path(git("rev-parse", "--show-toplevel").decode("utf-8").strip()).resolve()
        private_rules = rules_from(args.private_denylist, root) if args.private_denylist else []
        for name in args.private_env:
            value = os.environ.get(name)
            if not value:
                raise ValueError("Private environment input unavailable.")
            private_rules.append(value.encode("utf-8").lower())
        surfaces = []
        if args.base:
            surfaces.extend(outgoing_material(revision(args.base), root))
        if args.audit_tree:
            surfaces.extend(tracked_material(revision(args.audit_tree)))
        surfaces.extend(("publication input", os.fsencode(p) + b"\n" + p.read_bytes())
                        for p in args.publication)
    except (OSError, ValueError, subprocess.CalledProcessError):
        print("Publication check could not read the selected inputs.", file=sys.stderr)
        return 2

    blocked = set()
    for name, data in surfaces:
        blocked.update((name, rule) for rule in findings(data, private_rules))
    for name, rule in sorted(blocked):
        print(f"Publication blocked in {name} ({rule}).", file=sys.stderr)
    if blocked:
        return 1
    print(f"Publication check passed for {len(surfaces)} inputs.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
