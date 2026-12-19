"""Linux PTY smoke for late correction when authoring two contrasting starts."""

import errno
import json
import os
from pathlib import Path
import pty
import select
import subprocess
import sys
import tempfile
import time


PREMISE = ("Jun and Liv tend the Salt Yard. Liv guards the gate.\n"
           "A mirror may carry a whisper unless it rains.")
NOTES = "A mirror carries no sound.\nA second gate lies under the kiln.\nA storm will ruin the yard."
SETUP = (
    "499 500\nSalt Yard\nOpen kettles.\n\nJun\nworker\n\nLiv\nkeeper\nGuard the gate.\n\n1 2\n"
    "2\n\n2\np\nPosted rules.\n0\n\n0\n0\n"
    "3\n\n2\n2\nLiv listened at the gate.\n250\n\n880\n500\n1\n1\n"
    "5\n\n8\n0\nyes\n"
)


def expect(fd, text):
    needle = text.encode("utf-8")
    output = bytearray()
    expiry = time.monotonic() + 15
    while needle not in output:
        remaining = expiry - time.monotonic()
        if remaining <= 0 or not select.select([fd], [], [], remaining)[0]:
            raise AssertionError(f"Missing {text!r}: {output.decode('utf-8', 'replace')}")
        try:
            new = os.read(fd, 65536)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            new = b""
        if not new:
            raise AssertionError(f"Closed before {text!r}: {output.decode('utf-8', 'replace')}")
        output.extend(new)


def run_native(command, target):
    master, slave = pty.openpty()
    child = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave,
                             env=dict(os.environ, TERM="xterm"))
    os.close(slave)
    try:
        expect(master, "一个或多个起点")
        os.write(master, SETUP.encode("utf-8"))
        expect(master, "创作者私密复核：开局 500 毫秒")
        assert not target.exists()
        os.write(master, "改选 22\n".encode("utf-8"))
        expect(master, "请选择已解决互斥组中的选项序号")
        assert not target.exists()
        os.write(master, "改选 3\n".encode("utf-8"))
        expect(master, "请选择已解决互斥组中的选项序号")
        assert not target.exists()
        os.write(master, "改选 2\n".encode("utf-8"))
        expect(master, "创作者私密复核：开局 499 毫秒")
        assert not target.exists()
        os.write(master, b"yes\n")
        expect(master, "创作者私密复核：开局 500 毫秒")
        assert not target.exists()
        os.write(master, b"yes\n")
        expect(master, "已生成私密复核文件")
        assert child.wait(timeout=5) == 0
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
        os.close(master)


def main():
    demo = str(Path(sys.argv[1]).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="realworld-conflict-review-") as directory:
        root = Path(directory)
        (root / "premise.txt").write_text(PREMISE, encoding="utf-8")
        (root / "notes.txt").write_text(NOTES, encoding="utf-8")
        edition, control, rejected = (root / leaf for leaf in ("edition", "control", "rejected"))

        def creator(output):
            return [demo, "create", "--output", str(output), "--timeline",
                    "--source", str(root / "premise.txt"), "--source", str(root / "notes.txt")]

        run_native(creator(edition), edition)
        subprocess.run(creator(control), input=SETUP + "改选 2\nyes\nyes\n", check=True,
                       encoding="utf-8", stdout=subprocess.DEVNULL)
        failure = subprocess.run(creator(rejected), input=SETUP + "改选 22\n",
                                 encoding="utf-8", capture_output=True, check=False)
        assert failure.returncode != 0 and "INVALID_PRODUCT_FIXTURE" in failure.stderr
        assert not rejected.exists()
        for name in ("origin.json", "origin-2.json", "review.json", "edition.json"):
            assert (edition / name).read_bytes() == (control / name).read_bytes(), name
        origin = json.loads((edition / "origin-2.json").read_text(encoding="utf-8"))
        assert origin["material"][0]["text"] == "A mirror carries no sound."
        life = root / "life"
        first = subprocess.run([demo, "visit"], input=f"1\n{edition}\n{life}\n2\n2\n/recall\n/quit\n",
                               encoding="utf-8", capture_output=True, check=True).stdout
        cold = subprocess.run([demo, "visit"], input=f"2\n{life}\n/recall\n/quit\n",
                              encoding="utf-8", capture_output=True, check=True).stdout
        for shown in (first, cold):
            assert "你是Liv" in shown and "A mirror carries no sound." in shown, shown
            assert "A mirror may carry a whisper" not in shown, shown
        replay = json.loads(subprocess.check_output([demo, "replay", "--session", str(life)]))
        assert replay["live_posts"] == 0 and replay["world_id"] == origin["world_id"], replay
        print("Late correction retained the draft, required both approvals, and reopened the revised world.")


if __name__ == "__main__":
    main()

