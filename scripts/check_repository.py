"""Check tracked Markdown and new commit subjects; no provider calls."""

import argparse
import posixpath
import re
import subprocess
import sys
import unicodedata
from collections import Counter
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urlsplit

from markdown_it import MarkdownIt

PARSER = MarkdownIt("commonmark", {"html": True}).enable(["table", "strikethrough"])
TYPES = "feat|fix|docs|refactor|perf|test|build|ci|chore|style|revert"
SUBJECT = re.compile(rf"(?:{TYPES})(?:\([a-zA-Z0-9][a-zA-Z0-9._/-]*\))?!?: (\S.*)")
GENERIC = {"update", "fix", "fix again", "final fix", "changes", "misc", "wip"}
# The two bilingual public surfaces may retain language navigation and glossaries.
LANGUAGE_EXEMPT = {
    "README.md", "README.zh-CN.md", "docs/overview/README.md",
    "docs/overview/README.zh-CN.md", "SOURCE_LINEAGE.md",
}


# Original upstream skill Markdown retains its own formatting.
# Exempt only the explicitly imported files from heading/fence style.
IMPORTED_SKILL_MARKDOWN = {
    ".agents/skills/code-review/SKILL.md",
    ".agents/skills/codebase-design/DEEPENING.md",
    ".agents/skills/codebase-design/DESIGN-IT-TWICE.md",
    ".agents/skills/codebase-design/SKILL.md",
    ".agents/skills/domain-modeling/ADR-FORMAT.md",
    ".agents/skills/domain-modeling/GLOSSARY-FORMAT.md",
    ".agents/skills/domain-modeling/SKILL.md",
    ".agents/skills/grill-with-docs/SKILL.md",
    ".agents/skills/grilling/SKILL.md",
    ".agents/skills/handoff/SKILL.md",
    ".agents/skills/implement/SKILL.md",
    ".agents/skills/prototype/LOGIC.md",
    ".agents/skills/prototype/SKILL.md",
    ".agents/skills/prototype/UI.md",
    ".agents/skills/research/SKILL.md",
    ".agents/skills/tdd/SKILL.md",
    ".agents/skills/tdd/mocking.md",
    ".agents/skills/tdd/tests.md",
    ".agents/skills/wayfinder/SKILL.md",
}


def contains_han(text):
    return any(unicodedata.name(ch, "").startswith(
        ("CJK UNIFIED IDEOGRAPH", "CJK COMPATIBILITY IDEOGRAPH")
    ) for ch in text)


def git(root, *args):
    return subprocess.check_output(["git", "-C", str(root), *args])


def slug(text):
    return "".join(
        "-" if ch == " " else ch
        for ch in text.lower()
        if ch in " -_" or unicodedata.category(ch)[0] in "LMN"
    )


class HtmlReferences(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.links = []
        self.anchors = set()
        self.prose = []

    def handle_data(self, data):
        self.prose.append(data)

    def handle_starttag(self, tag, attrs):
        for key, value in attrs:
            if not value:
                continue
            if key in ("href", "src"):
                self.links.append(value)
            if key in ("alt", "title"):
                self.prose.append(value)
            if key == "id" or (tag == "a" and key == "name"):
                self.anchors.add(value)


def parse_document(path, raw):
    issues, links, anchors = [], [], set()
    # Fixtures are immutable; generated and declarative files have special style.
    exempt = path.startswith(("fixtures/", "tests/fixtures/")) or path in {
        "README.md", "README.zh-CN.md", "SOURCE_LINEAGE.md", "THIRD_PARTY_NOTICES.md"
    }
    exempt = exempt or path in IMPORTED_SKILL_MARKDOWN
    fixture = path.startswith(("fixtures/", "tests/fixtures/"))
    check_language = not fixture and path not in LANGUAGE_EXEMPT
    try:
        text = raw.decode("utf-8-sig" if fixture else "utf-8")
    except UnicodeDecodeError as error:
        return [f"invalid UTF-8: {error}"], [], set()
    if not fixture:
        if raw.startswith(b"\xef\xbb\xbf"):
            issues.append("UTF-8 BOM")
        if b"\r" in raw:
            issues.append("non-LF line ending")
        if not raw.endswith(b"\n"):
            issues.append("missing final newline")
    tokens = PARSER.parse(text)
    counts = Counter()
    previous = h1_count = 0
    html = HtmlReferences()
    lines = text.splitlines()
    for i, token in enumerate(tokens):
        line = token.map[0] + 1 if token.map else 1
        if token.type == "heading_open":
            level = int(token.tag[1])
            h1_count += level == 1
            if not exempt and level > previous + 1:
                issues.append(f"line {line}: skipped heading level")
            previous = level
            children = tokens[i + 1].children or []
            name = slug("".join(child.content for child in children
                                if child.type in {"text", "code_inline", "image"}))
            # GitHub reserves the first unused slug, including collisions with
            # literal suffixed titles (e.g. A, A-1, A).
            candidate = name
            while candidate in anchors:
                counts[name] += 1
                candidate = f"{name}-{counts[name]}"
            anchors.add(candidate)
        if token.type == "fence" and not exempt:
            if not token.info.strip():
                issues.append(f"line {line}: code fence requires a language")
            end = lines[token.map[1] - 1].strip().lstrip(">").strip()
            if (token.map[1] <= token.map[0] + 1 or
                    not re.fullmatch(re.escape(token.markup[0]) +
                                     "{" + str(len(token.markup)) + ",}", end)):
                issues.append(f"line {line}: unclosed code fence")
        # Check prose, not literal code/output, URLs or filenames. This is a
        # targeted regression guard; it cannot establish English fluency.
        for child in [token, *(token.children or [])]:
            if child.type in {"link_open", "image"}:
                links.append(child.attrGet("href" if child.type == "link_open" else "src"))
            if child.type in {"html_block", "html_inline"}:
                html.prose.clear()
                html.feed(child.content)
                prose = "".join(html.prose)
            elif child.type in {"text", "image"}:
                prose = child.content
            else:
                continue
            if check_language and contains_han(prose):
                issues.append(f"line {line}: Han characters in canonical document prose")
    html.close()
    if not exempt and h1_count != 1:
        issues.append(f"expected one level-one heading, found {h1_count}")
    return issues, [link for link in links + html.links if link], anchors | html.anchors


def check_docs(root, tracked):
    documents = sorted(path for path in tracked if path.lower().endswith(".md"))
    dirs = {""}
    for path in tracked:
        while "/" in path:
            path = posixpath.dirname(path)
            dirs.add(path)
    parsed = {path: parse_document(path, (root / path).read_bytes()) for path in documents}
    errors = []
    external = set()
    for path, (issues, links, _) in parsed.items():
        errors.extend(f"{path}: {issue}" for issue in issues)
        for link in links:
            parts = urlsplit(link)
            if parts.scheme or parts.netloc:
                if parts.scheme in {"http", "https"} or parts.netloc:
                    external.add(link)
                elif parts.scheme != "mailto":
                    errors.append(f"{path}: unsupported URL scheme: {link}")
                continue
            relative = unquote(parts.path)
            target = (posixpath.normpath(posixpath.join(posixpath.dirname(path), relative))
                      if relative else path)
            if target == ".":
                target = ""
            if relative.startswith("/") or target.startswith("../") or target == "..":
                errors.append(f"{path}: non-repository-relative link: {link}")
            elif target not in tracked and target not in dirs:
                errors.append(f"{path}: missing or case-mismatched target: {link}")
            elif relative.endswith("/") and target not in dirs:
                errors.append(f"{path}: directory slash on file: {link}")
            elif parts.fragment:
                fragment = unquote(parts.fragment)
                if target in dirs:
                    target = posixpath.join(target, "README.md")
                if target in parsed:
                    if fragment not in parsed[target][2]:
                        errors.append(f"{path}: missing anchor: {link}")
                elif target in tracked and re.fullmatch(r"L\d+(?:-L\d+)?", fragment):
                    start, *end = map(int, re.findall(r"\d+", fragment))
                    if not 1 <= start <= (end[0] if end else start) <= len((root / target).read_bytes().splitlines()):
                        errors.append(f"{path}: invalid source line anchor: {link}")
                else:
                    errors.append(f"{path}: unsupported internal fragment: {link}")
    return errors, len(documents), external


# Recognize delivery prefixes used in this tree. Check only whole path components.
DELIVERY_PATH_PREFIX = re.compile(
    r"^(?:(?:wp|g|r|exp)[0-9]+[a-z0-9]*|a[1-3]|b0[0-9][a-z]?|c[0-5][abcdkrs]?|v[0-9]+_b[0-9]+)(?:[_-]|$)",
    re.I,
)


def check_engineering_paths(tracked):
    """Check active Rust paths only, never identifiers or evidence contents."""
    errors = []
    for path in sorted(tracked):
        if not path.startswith(("src/", "tests/")) or not path.endswith(".rs"):
            continue
        if path.startswith("tests/fixtures/"):
            continue
        parts = path[:-3].split("/")[1:]
        if any(DELIVERY_PATH_PREFIX.match(part) for part in parts):
            errors.append(f"{path}: opaque delivery label in active Rust path; use a responsibility name")
    return errors


def valid_subject(subject):
    if re.fullmatch(r'Revert "[^\n]+"', subject):
        return True  # Git-generated revert; merge commits excluded by git log.
    match = SUBJECT.fullmatch(subject)
    return bool(match and match[1].strip().lower().rstrip(".!?") not in GENERIC
                and re.search(r"[a-zA-Z]", match[1])
                and not contains_han(match[1]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", help="Check non-merge commits in BASE..HEAD only")
    parser.add_argument("--head", default="HEAD")
    parser.add_argument("--root", type=Path, default=Path.cwd())
    args = parser.parse_args()
    try:
        tracked = set(git(args.root, "ls-files", "-z").decode("utf-8").rstrip("\0").split("\0")) - {""}
        errors, count, external = check_docs(args.root, tracked)
        errors.extend(check_engineering_paths(tracked))
        print(f"Checked {count} tracked Markdown files; {len(external)} unique external URLs (not fetched).")
        for url in sorted(external):
            print(f"External URL (manual verification): {url}")
        if args.base:
            commits = git(args.root, "log", "--no-merges", "--format=%H%x09%s", f"{args.base}..{args.head}").decode("utf-8").splitlines()
            for entry in commits:
                sha, subject = entry.split("\t", 1)
                if not valid_subject(subject):
                    errors.append(f"{sha}: nonconforming commit subject: {subject}")
            print(f"Checked {len(commits)} new non-merge commit subjects.")
        for error in errors:
            print(error, file=sys.stderr)
        return int(bool(errors))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Repository check could not complete: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
