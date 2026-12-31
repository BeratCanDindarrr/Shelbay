"""Exercise real Shelbay scheduling with local ACP and Codex stand-ins."""
import io
import json
from pathlib import Path
import shutil
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from council import Shelbay, council
from shelbay import authenticated

SYNC = '''
from pathlib import Path
import sys,time
def sync(name,peer,text):
    assert "reply-" not in text
    Path(name).write_text(text,encoding="utf8")
    until=time.monotonic()+10
    while not Path(peer).exists():
        assert time.monotonic()<until
        time.sleep(.05)
'''
ACP = SYNC + '''
import json
for line in sys.stdin.buffer:
    msg=json.loads(line)
    i=msg["id"]
    if i==2:
        print(json.dumps(dict(jsonrpc="2.0",id=i,error=dict(code=-32000,message="Authentication required"))),flush=True)
        continue
    if i==5:
        assert msg["method"]=="authenticate" and msg["params"]=={"methodId":"oauth-personal"}
        authed=True
    if i==6:
        assert authed and msg["method"]=="session/new"
        if Path("reject").exists():
            print(json.dumps(dict(jsonrpc="2.0",id=i,error=dict(code=-32000,message="Authentication required"))),flush=True)
            continue
    if i==4:
        sync("a","b",msg["params"]["prompt"][0]["text"])
        update={"sessionUpdate":"agent_message_chunk","content":{"text":"reply-A"}}
        print(json.dumps(dict(jsonrpc="2.0",method="session/update",params=dict(sessionId="s",update=update))))
    results={1:dict(protocolVersion=1,authMethods=[dict(id="oauth-personal")]),5:{},6:dict(sessionId="s"),3:{},4:dict(stopReason="end_turn")}
    print(json.dumps(dict(jsonrpc="2.0",id=i,result=results[i])),flush=True)
'''
EXEC = SYNC + '''
sync("b","a",sys.stdin.buffer.read().decode("utf8"))
print("reply-B")
'''


def exercise(fail):
    with tempfile.TemporaryDirectory(dir=ROOT / ".local", prefix="qa-council-") as tmp:
        project = Path(tmp)
        for exe in ("Shelbay.exe", "newterminal-worker.exe", "newterminal-pty.exe"):
            shutil.copyfile(ROOT / exe, project / exe)
        (project / ".local").mkdir()
        profile = {"global": {"cli": {"Antigravity": sys.executable, "Codex": sys.executable}}}
        (project / ".local/profiles.json").write_text(json.dumps(profile))
        (project / "acp").write_text(ACP)
        (project / "login").write_text('import sys; assert sys.argv[1:] == ["--status"]')
        (project / "exec").write_text(EXEC + ("sys.exit(1)" if fail else ""))
        client = Shelbay(project / "Shelbay.exe", project)
        try:
            if fail:
                (project / "reject").touch()
            status = client.wait(client.call("check"), 20)
            assert authenticated(status) != fail and not (project / "a").exists(), status
            if fail:
                assert "-32000" in status["text"], status
                (project / "reject").unlink()
            report = io.StringIO()
            errors = council(client, "Ortak soru", True, report, timeout=20)
            body = report.getvalue()
            assert ("Codex" in errors) == fail and "Antigravity" not in errors, body
            assert (project / "a").read_bytes() == (project / "b").read_bytes()
            assert "reply-A" in body and ("## Karşılaştırma" in body) != fail
            assert fail or "reply-B" in body
            print("PASS", "partial failure" if fail else "parallel independent answers")
        finally:
            client.close_if_idle()
            if client.proc.poll() is None:
                client.proc.terminate()
                client.proc.wait(timeout=10)
            time.sleep(1)


if __name__ == "__main__":
    exercise(False)
    exercise(True)
