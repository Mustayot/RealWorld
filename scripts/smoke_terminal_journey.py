"""On Linux: python3 scripts/smoke_terminal_journey.py path/to/realworld_demo."""

import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time


def wait_for(master, text):
    needle = text.encode("utf-8")
    output = bytearray()
    deadline = time.monotonic() + 10
    while needle not in output:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([master], [], [], remaining)[0]:
            raise AssertionError(f"Missing {text!r} in {output.decode('utf-8', 'replace')!r}")
        output.extend(os.read(master, 65536))


def play(demo, session):
    master, slave = pty.openpty()
    flags = termios.tcgetattr(slave)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 26, 80, 0, 0))
    child = subprocess.Popen(
        [demo, "visit", "--terminal", "xterm"],
        stdin=slave, stdout=slave, stderr=slave, env=dict(os.environ, TERM="xterm"),
    )
    try:
        wait_for(master, "继续存档或分支")
        os.write(master, b"2\n")
        wait_for(master, "已有存档或分支的目录")
        os.write(master, f"{session}\n".encode("utf-8"))
        wait_for(master, "按键时停止自动推进")
        os.write(master, b"/pace slow\r")
        wait_for(master, "4000 毫秒")
        os.write(master, b"/resume\r")
        wait_for(master, "已恢复")

        # A qualified slash wait is not consent to an entire NPC round.
        os.write(master, b"/wait until morning\r")
        wait_for(master, "未推进。/wait 不接受参数")

        # Esc discards a draft; the next input contains one deliberately
        # mistyped glyph. Two Left keys put it behind the cursor.
        # A partial draft also starts with "> ". Do not race its standalone
        # Escape against the opening Escape of the bracketed paste.
        os.write(master, b"discard this draft")
        wait_for(master, "> discard this draft")
        os.write(master, b"\x1b")
        wait_for(master, "> \x1b[3G")  # Empty prompt, cursor in column 3.
        os.write(master, b"\x1b[200~" + "去阅书览室".encode("utf-8") + b"\x1b[201~")
        wait_for(master, "> 去阅书览室")
        # The child has terminal file descriptors, but the PTY is not its
        # controlling terminal. Deliver the real resize notification after
        # setting the PTY width, and require redraw before any next key.
        for columns, preview in [(8, "< 览室"), (80, "> 去阅书览室")]:
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 26, columns, 0, 0))
            child.send_signal(signal.SIGWINCH)
            wait_for(master, preview)
        os.write(master, b"\x1b[D\x1b[D")
        # Park the draft with the cursor in the middle, then restore it.
        os.write(master, b"\x1b[O")
        wait_for(master, "已失焦并暂停")
        os.write(master, b"/resume\r")
        wait_for(master, "已恢复")
        os.write(master, b"\x7f\r")
        wait_for(master, "你到了 阅览室。")
        os.write(master, b"\x03")
        assert child.wait(timeout=5) == 0
        assert termios.tcgetattr(slave) == flags, "Ctrl-C did not restore the terminal mode"
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
        os.close(slave)
        os.close(master)


def main():
    demo = str(Path(sys.argv[1]).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="realworld-terminal-journey-") as temporary:
        session = Path(temporary) / "life"
        subprocess.run([demo, "init", "--session", str(session)], check=True, stdout=subprocess.DEVNULL)
        play(demo, session)
        replay = json.loads(subprocess.check_output([demo, "replay", "--session", str(session)]))
        transcript = session.joinpath("transcript.jsonl").read_text(encoding="utf-8")
        inputs = [row["text"] for line in transcript.splitlines()
                  if (row := json.loads(line))["kind"] == "input"]
        assert inputs.count("去阅览室") == 1 and "去阅书览" not in inputs, inputs
        assert "discard this draft" not in inputs, inputs
        assert replay["player_view"]["location_id"] == "loc-mirror", replay
        assert replay["live_posts"] == 0, replay
        print("Resize repainted the CJK draft; corrected route survived focus/resume and offline replay.")


if __name__ == "__main__":
    main()
