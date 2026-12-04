"""Exercise the real build script across warm Cargo builds in an isolated crate."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile


def verify(root):
    src = root / "src"
    src.mkdir()
    (root / "Cargo.toml").write_text(
        '[package]\nname = "lineage-probe"\nversion = "0.1.0"\nedition = "2024"\n',
        encoding="utf-8",
    )
    shutil.copyfile(Path(__file__).resolve().parents[1] / "build.rs", root / "build.rs")
    (src / "main.rs").write_text(
        'include!(concat!(env!("OUT_DIR"), "/source_lineage.rs"));\n'
        'fn main() { println!("{} {}", SOURCE_LINEAGE_FILE_COUNT, SOURCE_LINEAGE_SHA256); }',
        encoding="utf-8",
    )

    def fingerprint(count):
        output = subprocess.check_output(
            ["cargo", "run", "--offline", "--quiet"],
            cwd=root,
            env={**os.environ, "CARGO_TARGET_DIR": str(root / "target")},
            text=True,
        )
        actual_count, digest = output.strip().split()
        if int(actual_count) != count:
            raise AssertionError(f"expected {count} source files, embedded {output.strip()}")
        return digest

    original = fingerprint(1)
    nested = src / "nested"
    nested.mkdir()
    extra = nested / "extra.rs"
    extra.write_bytes(b"// first\n")
    added = fingerprint(2)
    extra.write_bytes(b"// other\n")
    edited = fingerprint(2)
    renamed = extra.rename(nested / "renamed.rs")
    moved = fingerprint(2)
    if len({original, added, edited, moved}) != 4:
        raise AssertionError("changing source membership, bytes or path kept a stale digest")
    renamed.unlink()
    if fingerprint(1) != original:
        raise AssertionError("restoring the original source tree changed its fingerprint")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="realworld-incremental-lineage-") as work:
        verify(Path(work))
    print("Incremental source lineage passed")
