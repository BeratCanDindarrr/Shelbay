"""Run the isolated GPUI/ConPTY parallel workflow test on Windows."""
import base64
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
LOCAL = ROOT / ".local"
PROBE = r'''
import msvcrt
import sys
from pathlib import Path

if len(sys.argv) == 2:
    Path("ready-" + sys.argv[1]).touch()
    while True:
        key = msvcrt.getwch()
        if key in ("x", "\x00", "\xe0"):
            Path("misrouted-" + sys.argv[1]).touch()

print("READY", flush=True)
n = 0
while True:
    key = msvcrt.getwch()
    if key in ("\x00", "\xe0"):
        scan = msvcrt.getwch()
        print({"K": "L", "M": "R"}.get(scan, repr(scan)), end="", flush=True)
    elif key == "x":
        n += 1
        print(f"ACK{n}!", flush=True)
    elif key == "\x03":
        break
    else:
        print(repr(key), end="", flush=True)
'''

RUN = r'''
from pathlib import Path
import sys

prompt = sys.stdin.buffer.read().decode("utf-8")
assert "SHELBAY_OPEN" in prompt and sys.argv[1:] == ["probe"]
name = prompt.strip().splitlines()[-1]
if name == "edit-fixture":
    print("./TODO.md.")
    for item in ["test file.md", "test.json", "test.asset", "test.png"]:
        print("SHELBAY_OPEN " + item)
elif name == "repair":
    Path("sum.py").write_text("answer = 20 + 22")
elif name in ("compile", "compile-fail"):
    import py_compile
    if name == "compile-fail":
        Path("sum.py").write_text("answer = (")
    try:
        py_compile.compile("sum.py", cfile="sum.pyc", doraise=True)
    except py_compile.PyCompileError:
        sys.exit(1)
elif name == "test-build":
    import runpy
    assert runpy.run_path("sum.pyc")["answer"] == 42
    Path("passed.txt").touch(exist_ok=False)
elif name != "probe-ok":
    Path("unexpected.txt").write_text(name)
    sys.exit(2)
'''


def compile_test():
    env = dict(os.environ, CARGO_HOME=str(LOCAL / "cargo"),
               RUSTUP_TOOLCHAIN="stable-x86_64-pc-windows-msvc")
    if (LOCAL / "sdk/bin/rustc.exe").exists():
        env["RUSTC"] = str(LOCAL / "sdk/bin/rustc.exe")
    flags = ["--offline", "--locked", "--manifest-path", "native/Cargo.toml"]
    subprocess.run(["cargo", "build", *flags, "--bin", "newterminal-core", "--bin",
                    "newterminal-worker"], check=True, cwd=ROOT, env=env)
    result = subprocess.check_output(["cargo", "test", *flags, "--no-run",
                                      "--message-format=json-render-diagnostics",
                                      "--bin", "newterminal-native"], cwd=ROOT, env=env)
    return next(Path(item["executable"]) for item in map(json.loads, result.splitlines())
                if item.get("executable") and item["target"]["name"] == "newterminal-native")


def execute(binary):
    with tempfile.TemporaryDirectory(dir=LOCAL, prefix="parallel-") as temp:
        project = Path(temp) / "ShelbayFixture"
        project.mkdir()
        runner = Path(shutil.copy2(binary, project / "desktop.exe"))
        for source, target in [("newterminal-core", "newterminal-pty"),
                               ("newterminal-worker", "newterminal-worker")]:
            shutil.copy2(binary.parents[1] / (source + ".exe"), project / (target + ".exe"))
        for path, body in [("probe.py", PROBE), ("run", RUN), ("test file.md", "# test"), ("TODO.md", "# Tasks"),
                           ("test.json", "{}"), ("test.asset", "%YAML 1.1\n--- !u!114 &1\nMonoBehaviour:\n  layers:\n  - name: Tap\n    speed: 3\n    offset: {x: 1, y: 2}\n    clip: {fileID: 3}\n")]:
            (project / path).write_text(body, encoding="utf-8")
        (project / "test.png").write_bytes(base64.b64decode(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="))
        env = dict(os.environ, SHELBAY_PROBE=sys.executable, PYTHONUTF8="1", PYTHONNOUSERSITE="1")
        try:
            proc = subprocess.run([runner, "--exact", "parallel::desktop", "--ignored", "--nocapture"],
                                  cwd=project, env=env, timeout=180, capture_output=True)
            if proc.returncode:
                print(proc.stdout.decode(errors="replace"), proc.stderr.decode(errors="replace"))
                proc.check_returncode()
        finally:
            for path in ["round.txt", "failure.txt"]:
                if (project / path).is_file():
                    print((project / path).read_text(encoding="utf-8"))
            time.sleep(1.3)  # Let the owned ConPTY children release the fixture directory.
        assert not (project / "unexpected.txt").exists()
        assert (project / "passed.txt").is_file() and (project / "sum.pyc").is_file()
        misrouted = list(project.glob("misrouted-*"))
        assert not misrouted, misrouted
        assert (project / "test file.md").read_text() == "# test changed"
        data = json.loads((project / "measure.json").read_text())
        return data


def p95(values):
    return sorted(values)[math.ceil(len(values) * 0.95) - 1]


def summary(data):
    assert len(data) == 30
    for load in (False, True):
        for jobs in (1, 2, 4):
            rows = [s for s in data if s["load"] == load and s["jobs"] == jobs]
            assert sorted(s["round"] for s in rows) == list(range(5))
            frames = [v for s in rows for v in s["frame_us"]]
            switches = [v for s in rows for v in s["switch_us"]]
            assert len(frames) == 20
            assert len(switches) == 10
            yield dict(load=load, jobs=jobs, rounds=len(rows), key_samples=len(frames),
                       tab_switches=len(switches), switch_p95_ms=p95(switches) / 1000,
                       frame_p95_ms=p95(frames) / 1000,
                       alert_p95_ms=p95([s["alert_us"] for s in rows]) / 1000,
                       decision_p95_ms=p95([s["decision_us"] for s in rows]) / 1000,
                       elapsed_ms=sum(s["elapsed_ms"] for s in rows))


if __name__ == "__main__":
    if sys.platform != "win32":
        raise SystemExit("Windows required")
    samples = execute(compile_test())
    report = {
        "method": "GPUI test build, 8 isolated ConPTYs, Python Ollama fixture, 0 or 7 synthetic output streams",
        "timing": "GPUI next-frame callback after ACK or tab switch, alert observed at frame, first observed job start",
        "total_ms": sum(s["elapsed_ms"] for s in samples),
        "summary": list(summary(samples)), "samples": samples,
    }
    (LOCAL / "parallel-results.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report["summary"], indent=2))
