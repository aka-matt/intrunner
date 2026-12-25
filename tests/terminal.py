"""Unix PTY + loopback TLS integration test. Requires openssl and both binaries."""
import re
import http.server
import json
import os
from pathlib import Path
import pty
import select
import ssl
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
import fcntl

binary = Path(sys.argv[1]).resolve()
source = Path("examples/count-lines.js").read_text()
requests = []


class Server(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        assert self.headers["Authorization"] == "Bearer test-only"
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(req)
        prompt = req["messages"][-1]["content"]
        script = json.dumps(dict(name="count-lines", description="count", source=source))
        if prompt == "invalid":
            script = "unexpected text " + script
        body = json.dumps({"choices": [{"message": {"content": script}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def terminal(args, steps, ok=True):
    m, s = pty.openpty()
    fcntl.ioctl(s, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0))
    original = termios.tcgetattr(s)
    proc = subprocess.Popen([binary, "--workdir", work, *args], stdin=s, stdout=s,
                            stderr=s, env=env)
    data = b""
    try:
        for marker, answer in steps:
            end = time.monotonic() + 8
            while marker.encode() not in re.sub(rb"\x1b\[[?0-9;]*[a-zA-Z]", b"", data):
                if proc.poll() is not None or time.monotonic() > end:
                    raise AssertionError((marker, data[:600].decode(errors="replace")))
                if select.select([m], [], [], .05)[0]:
                    data += os.read(m, 65536)
            data = b""
            os.write(m, answer.encode())
        assert (proc.wait(timeout=10) == 0) == ok, args
        assert termios.tcgetattr(s) == original
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(s)
        os.close(m)


with tempfile.TemporaryDirectory(dir=".") as tmp:
    home = Path(tmp).resolve()
    work = home / "demo"
    work.mkdir()
    private = home / ".intrunner"
    private.mkdir(mode=0o700)
    env = dict(os.environ, PATH="", HOME=str(home), OPENAI_API_KEY="test-only", TERM="xterm-256color")
    def openssl(*args):
        subprocess.run(["openssl", *args], check=True, cwd=private, stderr=subprocess.PIPE)
    openssl("req", "-new", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
            "-subj", "/CN=TestCA", "-keyout", "ca.key", "-out", "ca.pem")
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=localhost",
            "-out", "local.csr", "-keyout", "local.key")
    (private / "ext").write_text("subjectAltName=IP:127.0.0.1\n")
    openssl("x509", "-req", "-in", "local.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-CAcreateserial", "-out", "local.pem", "-days", "1", "-extfile", "ext")
    server = http.server.HTTPServer(("127.0.0.1", 0), Server)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(private / "local.pem", private / "local.key")
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"https://127.0.0.1:{server.server_port}/chat"
    (private / "config.json").write_text(json.dumps(dict(
        endpoint=url, targets=[url], model="stub", trust_private_ca=True, sensitive=["forbidden"])))
    notes = work / "notes.txt"
    notes.write_text("one\n \ntwo\n")
    noninteractive = subprocess.run([binary,"--workdir",work,"generate","piped"],
                                    input=b"y\n",capture_output=True,env=env)
    assert noninteractive.returncode and not noninteractive.stdout
    yes = "y\r"
    run = ("运行上方源码", yes)
    terminal(["generate", "cancel"], [("允许单次发送", "\r")], False)
    assert not requests
    terminal(["generate", "invalid"], [("允许单次发送", yes)], False)
    terminal(["generate", "count"], [("允许单次发送", yes), run, ("脚本提问", "foo\r"),
              ("确认写入", yes), ("另存脚本", yes), ("新名称", "count-lines\r")])
    report = work / "report.txt"
    assert report.read_text() == "foo\n非空行数：2\n"
    assert len(requests) == 2 and len(requests[1]["messages"]) == 2
    for code in [
        'await fs.readText("notes.txt"); await ai.ask("upload")',
        'await Promise.all([fs.list("."), ai.ask("upload")])',
        'await ai.ask("for"+"bidden")',
        'await net.request({url:"'+url+'",method:"POST",body:"for"+"bidden"})',
    ]:
        (work / "blocked.js").write_text("async function main(){"+code+";return 1}")
        terminal(["run", "blocked.js"], [run], False)
    assert len(requests) == 2
    (work / "loop.js").write_text("async function main(){while(true){}}")
    terminal(["--seconds","1","--fuel","1000000000","run","loop.js"], [run], False)
    assert json.loads((private/"last-task.json").read_text())["status"]=="timeout"
    (work / "secret.txt").write_text("forbidden")
    for code in ['await fs.readText("secret.txt")', 'await io.print("a".repeat(262145))']:
        (work / "limit.js").write_text("async function main(){"+code+";return 1}")
        terminal(["--fuel","20000000","run","limit.js"], [run], False)
    terminal(["tui"], [("脚本库","g"),("任务需求","count\r"),("允许单次发送",yes),
                       run, ("脚本提问","foo\r"),("确认写入",yes),("另存脚本",yes),
                       ("新名称","reverse\r"),("完成","q")])
    assert len(requests)==3
    server.shutdown()
    del env["OPENAI_API_KEY"]
    notes.write_text("three\n")
    terminal(["run", "count-lines"], [run, ("脚本提问", "no\r"), ("确认写入", "n\r")], False)
    assert report.read_text() == "foo\n非空行数：2\n"
    terminal(["tui"], [("脚本库", "\r"), run, ("脚本提问", "bar\r"),
                       ("确认写入", yes), ("另存脚本", "\r"), ("完成", "q")])
    assert report.read_text() == "bar\n非空行数：1\n"
    terminal(["tui"], [("脚本库", "\r"), run, ("脚本提问", "\x03"), ("失败", "q")])
    notes.write_text("x\ny\nz")
    terminal(["run","reverse"],[run,("脚本提问","baz\r"),("确认写入",yes),("另存脚本","\r")])
    assert report.read_text()=="baz\n非空行数：3\n"
    print("TLS, CLI, TUI, offline reuse, cancellation and terminal restoration passed")
