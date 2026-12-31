"""Exercise the Windows --agents protocol against an isolated Python Ollama fixture."""
import json
from pathlib import Path
import shutil
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools.shelbay import Shelbay

RUN = r'''
import json
from pathlib import Path
import sys
import time

assert sys.argv[1:] == ["probe"]
if sys.stdin.isatty():
    print("private-terminal", flush=True)
    Path("interactive-ran").touch()
    sys.exit()
prompt = sys.stdin.buffer.read().decode("utf-8")
assert "Role: review" in prompt and "SHELBAY_ASK" in prompt
tag = prompt.strip().splitlines()[-1]
assert tag in ("alpha", "beta")
print("result-" + tag)
print("SHELBAY_ASK " + json.dumps({"question": tag + " color?", "options": ["Blue", "Red"]}), flush=True)
deadline = time.monotonic() + 25
while not Path("finish-reviews").exists():
    assert time.monotonic() < deadline
    time.sleep(0.05)
'''


def wait_for(client, condition):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        state = client.call("list")
        assert not any(row["failed"] for row in state["pending"]), state
        if condition(state["sessions"]):
            return state["sessions"]
        time.sleep(0.1)
    raise TimeoutError(state)


def exercise(client, project):
    (project / "TODO.md").write_text("# Tasks", encoding="utf-8")
    assert client.call("file", path="TODO.md") == {"opened": "TODO.md"}
    for path in ("../TODO.md", ".local/profiles.json", "missing.md"):
        assert "error" in client.send({"op": "file", "path": path})
    tasks = {}
    for tag in ("alpha", "beta"):
        started = client.call("review", provider="Ollama", task=tag, window=True)
        tasks[started["queue"]] = tag
    assert len(tasks) == 2
    sessions = wait_for(client, lambda rows: len(rows) == 2 and all(
        s["window"] and s["question"] and not s["ended"] for s in rows))
    assert len({s["id"] for s in sessions}) == 2
    assert "error" in client.send({"op": "close"})
    for s in sessions:
        assert client.call("result", id=s["id"])["text"] == ""
    (project / "finish-reviews").touch()
    wait_for(client, lambda rows: len(rows) == 2 and all(s["ended"] for s in rows))
    for s in sessions:
        result = client.call("result", id=s["id"])
        tag = tasks[s["queue"]]
        assert result["ended"] and result["code"] == 0, result
        assert "result-" + tag in result["text"], result
        assert "SHELBAY_ASK" in result["text"] and tag + " color?" in result["text"], result
        assert ("alpha" if tag == "beta" else "beta") not in result["text"], result
    print("PASS two concurrent review windows, distinct questions and results, active close denied")
    sid = client.call("open", provider="Ollama", window=True)["id"]
    wait_for(client, lambda rows: any(s["id"] == sid and s["ended"] for s in rows))
    assert (project / "interactive-ran").is_file()
    denied = client.send({"op": "result", "id": sid})
    assert set(denied) == {"error"} and "özel" in denied["error"], denied
    print("PASS interactive terminal output denied")
    client.close_if_idle()
    assert client.proc.poll() is None, "Unanswered questions must stay visible"
    client.call("close")
    client.proc.wait(timeout=10)
    assert client.proc.returncode == 0


def main():
    debug = ROOT / "native/target/debug"
    local = ROOT / ".local"
    local.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=local, prefix="agent-windows-") as temp:
        project = Path(temp)
        for src, dst in [("newterminal-native", "Shelbay"), ("newterminal-core", "newterminal-pty"),
                         ("newterminal-worker", "newterminal-worker")]:
            shutil.copyfile(debug / (src + ".exe"), project / (dst + ".exe"))
        (project / "run").write_text(RUN, encoding="utf-8")
        (project / ".local").mkdir()
        profile = {"global": {"cli": {"Ollama": sys.executable}, "ollama": "probe",
                              "roles": {"review": {"cli": ["Ollama"]}}}}
        (project / ".local/profiles.json").write_text(json.dumps(profile), encoding="utf-8")
        client = Shelbay(project / "Shelbay.exe", project)
        try:
            exercise(client, project)
        finally:
            if client.proc.poll() is None:
                client.proc.terminate()
                client.proc.wait(timeout=10)
            time.sleep(1.3)
            for log in project.rglob("panic-*.log"):
                print(log.read_text(encoding="utf-8").splitlines()[0], file=sys.stderr)


if __name__ == "__main__":
    main()
