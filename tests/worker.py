"""Native interpreter smoke test for each CI platform."""
import json
from pathlib import Path
import subprocess
import sys


def execute(source, replies=(), code=0, fuel=100000):
    messages = [[123, fuel, 64 << 20, source], {}]
    for i, value in enumerate(replies, 1):
        messages.append([123, i, value])
    wire = "".join(json.dumps(m, separators=(",", ":")) + "\n" for m in messages)
    proc = subprocess.run([sys.argv[1]], input=wire.encode(), capture_output=True, timeout=20)
    assert proc.returncode == code, (proc.returncode, proc.stdout, proc.stderr)
    frames = [json.loads(line) for line in proc.stdout.splitlines()]
    for i, (task, seq, used, memory, _) in enumerate(frames, 1):
        assert (task, seq) == (123, i) and used <= fuel and memory <= 64 << 20
    return [m[-1] for m in frames]


source = Path("examples/count-lines.js").read_text(encoding="utf-8")
frames = execute(source, ["a\r\n  \n b\n", "标题", None])
assert frames == [["read", ["notes.txt"]], ["ask", ["报告标题"]],
                  ["write", ["report.txt", "标题\n非空行数：2\n"]],
                  ["done", [{"title": "标题", "count": 2}]]]
execute("async function main(){while(true){}}", code=42)
assert execute("async function main(){return 42}") == [["done", [42]]]
print("Worker input, fuel and fresh Realm passed")
