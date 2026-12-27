"""Unix PTY + loopback TLS integration test. Requires openssl and both binaries."""
import shutil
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
        anthropic = self.headers.get("x-api-key") is not None
        if anthropic:
            assert self.headers["x-api-key"] == "plain-test"
            assert self.headers["anthropic-version"] == "2023-06-01"
            assert not self.headers.get("Authorization")
        else:
            assert self.headers["Authorization"] in ("Bearer test-only","Bearer plain-test")
        req = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(req)
        responses = self.path.endswith("/responses")
        prompt = req["input"] if responses else req["messages"][-1]["content"]
        cases=json.loads(Path("examples/count-lines.test.json").read_text())
        if prompt=="fail":
            cases[0]["expected"]["count"]=999
        script = json.dumps(dict(name="count-lines", description="count", source=source, tests=cases))
        broken="async function main(){return 0}"
        if prompt in ("repair","limit","tamper","disabled","twice"):
            script=json.dumps(dict(name="count-lines",description="count",source=broken,tests=cases))
        if prompt=="diff":
            script=json.dumps(dict(name="count-lines",description="count",source=source.replace("非空行数","错误"),tests=cases))
        if prompt.startswith("{"):
            feedback=json.loads(prompt)
            assert feedback["tests"]==cases
            if feedback["requirement"]=="diff":
                diff=feedback["failures"][0]["difference"]
                assert diff["line"]==2 and diff["file"]=="report.txt"
                assert diff["expected"]=="非空行数：2\n" and diff["actual"]=="错误：2\n"
            else:
                assert feedback["source"] in (broken,broken+" // second")
                assert feedback["failures"][0]["difference"]["unused_inputs"]==1
            assert [f["case"] for f in feedback["failures"]]==[1,2,3]
            assert feedback["max_attempts"]==3
            if feedback["repair_attempt"]>1:
                assert feedback["previous_attempts"][-1]["failed"]==3
            if feedback["repair_attempt"]==3:
                assert feedback["guidance"]=="fix it"
            action=feedback["requirement"]
            patch=dict(source=broken if action=="limit" else source)
            if action=="twice" and feedback["source"]==broken:
                patch["source"]=broken+" // second"
            if action=="tamper":
                patch["tests"]=[]
            script=json.dumps(patch)
        if prompt == "invalid":
            script = "unexpected text " + script
        body = json.dumps({"choices": [{"message": {"content": script}}]}).encode()
        if anthropic:
            assert req["system"] and req["max_tokens"]==4096
            body=json.dumps({"content":[{"type":"text","text":script}],"stop_reason":"end_turn"}).encode()
        if req["stream"]:
            parts=[script[:17],script[17:]]
            if anthropic:
                events=[{"type":"content_block_delta","delta":{"type":"text_delta","text":v}} for v in parts]
                events.append({"type":"message_stop"})
            else:
                events=[{"choices":[{"delta":{"content":v}}]} for v in parts]
            body="".join("data: "+json.dumps(e)+"\r\n\r\n" for e in events).encode()
            if not anthropic and prompt!="cut":
                body+=b"data: [DONE]\n\n"
        if responses:
            assert req["instructions"] and req["max_output_tokens"] == 4096
            assert req["store"] is False and "messages" not in req
            full = dict(status="completed", output=[dict(type="message", role="assistant",
                        content=[dict(type="output_text", text=script)])])
            body = json.dumps(full).encode()
            if req["stream"]:
                events = [dict(type="ping"), dict(type="response.output_text.delta", delta=script)]
                if prompt != "cut":
                    events.append(dict(type="response.completed", response=full))
                body = "".join("data: "+json.dumps(e)+"\n\n" for e in events).encode()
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
    shutil.copy2(binary,home/"intrunner")
    shutil.copy2(binary.parent/"intrunner_worker",home/"intrunner_worker")
    binary=home/"intrunner"
    work = home / "demo"
    work.mkdir()
    private = home / "data"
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
    (work/"pom.xml").write_text("<project><artifactId>test</artifactId></project>")
    (work/"mule.xml").write_text('<mule><flow name="main"><flow-ref name="sub"/></flow><sub-flow name="sub"/></mule>')
    (work/"mule.js").write_text("""async function main(){
        const doc=await fs.muleXml("mule.xml");
        return [doc.flows[0].attributes.name,doc.subFlows[0].attributes.name,
                doc.elements[1]===doc.flows[0].children[0],doc.globals.length];
    }""")
    terminal(["run","mule.js"], [('["main","sub",true,0]',"")])
    (work/"dev.yaml").write_text("database:\n  password: dummy-example\n  host: forbidden\n")
    (work/"private.yaml").write_text("database:\n  forbidden: example\n")
    (work/"keys.js").write_text('async function main(){return await fs.yamlKeys("dev.yaml")}')
    result = subprocess.run([binary, "--workdir", work, "run", "keys.js"],
                            capture_output=True, env=env, check=True)
    assert json.loads(result.stdout) == ["database.host", "database.password"]
    assert b"dummy-example" not in result.stderr and b"forbidden" not in result.stderr
    (work/"private.xml").write_text('<mule><logger message="forbidd&#101;n"/></mule>')
    for expr, expected in [
        ('(await fs.readText("dev.yaml")).length', len((work/"dev.yaml").read_text())),
        ('(await fs.yamlKeys("private.yaml")).length', 1),
        ('(await fs.muleXml("private.xml")).elements.length', 1),
        ('await fs.readText("dev.yaml")', "[已脱敏]"),
    ]:
        (work/"warn.js").write_text("async function main(){return "+expr+"}")
        result = subprocess.run([binary,"--workdir",work,"run","warn.js"],
                                capture_output=True,env=env,check=True)
        assert json.loads(result.stdout) == expected
        assert result.stderr.count("警告：检测到疑似敏感内容".encode()) == 1
        assert b"forbidden" not in result.stderr and b"dummy-example" not in result.stderr
    for code in [
        'await fs.yamlKeys("dev.yaml"); await ai.ask("upload")',
        'await fs.muleXml("private.xml"); await ai.ask("upload")',
        'await fs.muleXml("mule.xml","structure")',
        'await fs.muleXml("../mule.xml")',
        'await fs.muleXml("mule.xml"); await ai.ask("upload")',
        'await Promise.all([fs.muleXml("mule.xml"),ai.ask("upload")])',
        'await fs.pomInfo("pom.xml"); await ai.ask("upload")',
        'await fs.entries("."); await ai.ask("upload")',
        'await fs.readText("notes.txt"); await ai.ask("upload")',
        'await Promise.all([fs.list("."), ai.ask("upload")])',
    ]:
        (work / "blocked.js").write_text("async function main(){"+code+";return 1}")
        terminal(["run", "blocked.js"], [], False)
    for code in [
        'await ai.ask("for"+"bidden")',
        'await net.request({url:"'+url+'",method:"POST",body:"for"+"bidden"})',
        'await fs.writeText("no.txt","for"+"bidden")',
    ]:
        (work/"approval.js").write_text("async function main(){"+code+";return 1}")
        terminal(["run","approval.js"], [("预览已脱敏","n\r")], False)
    assert not (work/"no.txt").exists()
    assert len(requests) == 2
    library=home/"scripts"
    def saved(name, body):
        (library/(name+".js")).write_text("async function main(args){"+body+"}")
    saved("zchild",'return {sum:args.a+args.b,isolated:typeof globalThis.parentOnly==="undefined"}')
    saved("zparent",'''globalThis.parentOnly=1;
        const names=await scripts.list();
        const meta=await scripts.info("count-lines");
        if(!names.includes("zchild") || meta.name!=="count-lines" || meta.version!==1 || meta.changed) throw 1;
        return await scripts.run("zchild",args)''')
    terminal(["run","zparent","--args",'{"a":4,"b":5}'],[('{"isolated":true,"sum":9}',"")])
    saved("zparent",'return await scripts.run("../zchild")')
    terminal(["run","zparent"],[],False)
    saved("zparent",'return await scripts.run("zchild")')
    saved("zchild",'return await scripts.run("zparent")')
    terminal(["run","zparent"],[("禁止循环调用","")],False)
    for i in range(6):
        saved("z"+str(i),'return await scripts.run("z'+str(i+1)+'")')
    terminal(["run","z0"],[("调用深度","")],False)
    saved("zchild",'await fs.writeText("child.txt","new"); return 1')
    terminal(["run","zparent"],[("确认写入","n\r")],False)
    assert not (work/"child.txt").exists()
    saved("zchild",'return await fs.readText("notes.txt")')
    saved("zparent",'await scripts.run("zchild"); return await ai.ask("upload")')
    terminal(["run","zparent"],[("禁止外发","")],False)
    saved("zchild",'return await ai.ask("upload")')
    saved("zparent",'await fs.readText("notes.txt");return await scripts.run("zchild")')
    terminal(["run","zparent"],[],False)
    assert len(requests)==2
    saved("zchild",'await io.ask("cancel"); await fs.writeText("child.txt","new"); return 1')
    terminal(["run","zparent"],[("脚本提问","\x03")],False)
    assert not (work/"child.txt").exists()
    assert json.loads((private/"last-task.json").read_text())["status"]=="cancelled"
    saved("zchild",'for(let i=0;i<130;i++) await system.usage(); return 1')
    saved("zparent",'for(let i=0;i<130;i++) await system.usage(); return await scripts.run("zchild")')
    terminal(["--fuel","20000000","run","zparent"],[("共享请求次数超额","")],False)
    config_path = private / "config.json"
    original = config_path.read_text()
    limits = dict(fuel=20000000, seconds=12, memory_mib=48, max_host_calls=260,
                  max_file_kib=1, max_output_kib=1, max_script_depth=1)
    config_path.write_text(json.dumps(dict(json.loads(original), limits=limits)))
    terminal(["run","zparent"],[("调用深度","")],False)
    saved("zlimits",'for(let i=0;i<260;i++) await system.usage(); return 1')
    terminal(["run","zlimits"],[])
    assert json.loads((private/"last-task.json").read_text())["limits"] == limits
    saved("zlimits",'return "x".repeat(1025)')
    terminal(["--fuel","1000000","run","zlimits"],[("累计输出超额","")],False)
    assert json.loads((private/"last-task.json").read_text())["limits"]["fuel"] == 1000000
    (work/"large.txt").write_text("x"*1025)
    saved("zlimits",'return (await fs.readText("large.txt")).length')
    terminal(["run","zlimits"],[("文件过大","")],False)
    config_path.write_text(original)
    saved("zchild",'return "x".repeat(140000)')
    saved("zparent",'return await scripts.run("zchild")')
    terminal(["--fuel","20000000","run","zparent"],[("累计输出超额","")],False)
    # A parent and four sequential calls each get a fresh allowance.
    saved("zchild", 'const u=await system.usage(); if(u.fuelLimit!==100000) throw 1; return u.invocations')
    saved("zparent", """
        for(let i=2;i<=5;i++) if(await scripts.run("zchild")!==i) throw 1;
        const u=await system.usage();
        if(u.totalFuelLimit!==500000 || u.fuel>=u.totalFuel) throw 1;
        return u.invocations
    """)
    terminal(["--fuel","100000","run","zparent"],[])
    usage=json.loads((private/"last-task.json").read_text())
    assert usage["invocations"]==5 and usage["total_fuel_limit"]==500000
    assert 100000 < usage["fuel"] <= 500000
    saved("zchild","while(true){}")
    terminal(["--fuel","100000","run","zparent"],[],False)
    assert json.loads((private/"last-task.json").read_text())["status"]!="timeout"
    (work / "loop.js").write_text("async function main(){while(true){}}")
    terminal(["--seconds","1","--fuel","1000000000","run","loop.js"], [], False)
    assert not (home / ".intrunner").exists()
    assert json.loads((private/"last-task.json").read_text())["status"]=="timeout"
    (work / "limit.js").write_text('async function main(){await io.print("a".repeat(262145));return 1}')
    terminal(["--fuel","20000000","run","limit.js"], [], False)
    terminal(["tui"], [("脚本库","g"),("任务需求","count\r"),("允许单次发送",yes),
                       run, ("脚本提问","foo\r"),("确认写入",yes),("另存脚本",yes),
                       ("新名称","reverse\r"),("完成","q")])
    assert len(requests)==3
    conf=json.loads((private/"config.json").read_text())
    for provider in ["anthropic","openai"]:
        for stream in [False,True]:
            conf.update(provider=provider,stream=stream,api_key="plain-test")
            (private/"config.json").write_text(json.dumps(conf))
            prompt=f"custom prompt {provider} {stream}"
            (private/"system_prompt.md").write_text(prompt)
            terminal(["generate","probe"], [("允许单次发送",yes),("运行上方源码","n\r")],False)
            req=requests[-1]
            assert (req["system"] if provider=="anthropic" else req["messages"][0]["content"]).startswith(prompt+"\n")
    terminal(["generate","cut"],[("允许单次发送",yes)],False)
    assert len(requests)==8
    assert (home/"scripts/count-lines.test.json").is_file()
    before=report.read_bytes()
    send=("允许单次发送",yes)
    auto=("修复选择","1\r")
    terminal(["generate","fail"],[send,auto,("允许单次发送","\r")],False)
    assert len(requests)==9
    terminal(["generate","tamper"],[send,auto,send],False)
    assert len(requests)==11
    terminal(["generate","limit"],[send,auto,send,auto,send,("重复失败","2\r"),("修复指导","fix it\r"),send,("已达修复上限","3\r"),("草稿名称","retry\r")])
    assert len(requests)==15
    assert json.loads((private/"last-task.json").read_text())["repair_rounds"]==3
    (private/"config.json").write_text(json.dumps(dict(conf,max_repairs=0)))
    terminal(["generate","disabled"],[send,("修复选择","4\r")],False)
    assert len(requests)==16
    assert report.read_bytes()==before
    for stream in [False, True]:
        conf.update(endpoint=url+"/responses", stream=stream)
        (private/"config.json").write_text(json.dumps(conf))
        terminal(["generate","probe"], [("允许单次发送",yes),("运行上方源码","n\r")],False)
        assert requests[-1]["input"] == "probe"
    terminal(["generate","cut"],[("允许单次发送",yes)],False)
    terminal(["generate","twice"],[send,auto,send,auto,send,run,("脚本提问","foo\r"),("确认写入",yes),
             ("另存脚本",yes),("新名称","repaired\r")])
    assert (home/"scripts/repaired.js").read_text()==source
    assert json.loads((home/"scripts/repaired.test.json").read_text())==json.loads(Path("examples/count-lines.test.json").read_text())
    assert json.loads((private/"last-task.json").read_text())["repair_rounds"]==2
    terminal(["tui"],[("脚本库","g"),("任务需求","repair\r"),("POST",yes),auto,("POST",yes),
                      ("运行上方源码","n\r"),("失败","q")])
    terminal(["generate","repair"],[send,("修复选择","3\r"),("草稿名称","draft1\r")])
    assert (private/"drafts/draft1/script.js").is_file()
    terminal(["resume","draft1"],[auto,send,("运行上方源码","n\r")],False)
    terminal(["tui"],[("脚本库","d"),("恢复草稿","draft1\r"),("修复选择","4\r"),("失败","q")])
    terminal(["resume","retry"],[("重复失败","1\r")],False)
    terminal(["generate","diff"],[send,auto,send,("运行上方源码","n\r")],False)
    saved("aa-child",'return {value:args.value+1}')
    saved("aa-call",'return await scripts.run("aa-child",args)')
    terminal(["tui"],[("脚本库","a"),("JSON",'{"value":12344}\r'),
                      ("12345",""),("完成","q")])
    for child in ["aa-child","aa-call"]:
        (library/(child+".js")).unlink()
    server.shutdown()
    del env["OPENAI_API_KEY"]
    assert (home/"scripts/count-lines.js").read_text()==source
    work.rename(home/"other")
    work=home/"other"
    report=work/"report.txt"
    notes=work/"notes.txt"
    notes.write_text("three\n")
    terminal(["run", "count-lines"], [("脚本提问", "no\r"), ("确认写入", "n\r")], False)
    assert report.read_text() == "foo\n非空行数：2\n"
    terminal(["tui"], [("脚本库", "\r"), ("脚本提问", "bar\r"),
                       ("确认写入", yes), ("完成", "q")])
    assert report.read_text() == "bar\n非空行数：1\n"
    terminal(["tui"], [("脚本库", "\r"), ("脚本提问", "\x03"), ("失败", "q")])
    notes.write_text("x\ny\nz")
    terminal(["run","reverse"],[("脚本提问","baz\r"),("确认写入",yes)])
    assert report.read_text()=="baz\n非空行数：3\n"
    print("TLS, CLI, TUI, offline reuse, cancellation and terminal restoration passed")
