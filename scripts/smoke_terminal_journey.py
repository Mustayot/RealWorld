"""Run on Linux with a built realworld_demo binary. No model service is used."""

import fcntl, json, os, pathlib, pty, select, struct, subprocess, sys, tempfile, termios, time
demo = str(pathlib.Path(sys.argv[1]).resolve(strict=True))
with tempfile.TemporaryDirectory(prefix="rw-pty-journey-") as temp:
    root=pathlib.Path(temp)/"life"
    subprocess.run([demo,"init","--session",str(root)],check=True,stdout=subprocess.DEVNULL)
    master,slave=pty.openpty()
    fcntl.ioctl(slave,termios.TIOCSWINSZ,struct.pack("HHHH",26,80,0,0))
    child=subprocess.Popen([demo,"visit","--terminal","xterm"],stdin=slave,stdout=slave,stderr=slave,env=dict(os.environ,TERM="xterm"))
    os.close(slave)
    def recv(text):
        needle=text.encode()
        data=b""
        until=time.monotonic()+10
        while needle not in data:
            remain=until-time.monotonic()
            if remain<=0 or not select.select([master],[],[],remain)[0]:
                raise AssertionError((text,data.decode(errors="replace")))
            data+=os.read(master,65536)
        return data
    def send(text): os.write(master,text if isinstance(text,bytes) else text.encode())
    try:
        recv("继续存档或分支")
        send("2\n")
        recv("已有存档或分支的目录")
        send(str(root)+"\n")
        recv("按键时停止自动推进")
        send("/pace slow\r")
        recv("4000 毫秒")
        send("/resume\r")
        recv("已恢复")
        send(b"\x1b[200~"+"去阅书览室".encode()+b"\x1b[201~"+b"\x1b[D\x1b[D\x7f\r")
        recv("你到了 阅览室。")
        send("/quit\r")
        recv("已保存并退出")
        assert child.wait(timeout=5)==0
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
        os.close(master)
    replay=json.loads(subprocess.check_output([demo,"replay","--session",str(root)]))
    transcript = root.joinpath("transcript.jsonl").read_text(encoding="utf-8")
    inputs = [row["text"] for line in transcript.splitlines()
              if (row := json.loads(line))["kind"] == "input"]
    assert inputs.count("去阅览室") == 1 and "去阅书览" not in inputs, inputs
    assert replay["player_view"]["location_id"] == "loc-mirror", replay
    assert replay["live_posts"] == 0, replay
    print("Corrected CJK route submitted once and arrival survived offline replay.")
