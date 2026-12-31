"""Control a Shelbay --agents window. No operation sends terminal answers."""

import argparse
import json
import math
from pathlib import Path
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
OPS = {"open", "file", "check", "review", "list", "result", "close"}
DAEMON_BUDGET = 0.50


def emit(value):
    print(json.dumps(value, ensure_ascii=False, allow_nan=False), flush=True)


class Shelbay:
    def __init__(self, exe, project):
        self.proc = subprocess.Popen(
            [exe, "--agents", project], cwd=exe.parent, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW,
        )
        self.lines = queue.Queue()

        def reader():
            for line in self.proc.stdout:
                self.lines.put(line)
            self.lines.put(None)

        threading.Thread(target=reader, daemon=True).start()
        self.ready = self.receive()
        if self.ready.get("ready") is not True or Path(self.ready.get("project", "")) != project:
            raise RuntimeError(self.ready.get("error", "Shelbay proje yolu eşleşmedi"))

    def receive(self):
        try:
            line = self.lines.get(timeout=30)
        except queue.Empty:
            raise TimeoutError("Shelbay 30 saniye içinde yanıt vermedi") from None
        if not line:
            raise RuntimeError("Shelbay bağlantısı kapandı")
        value = json.loads(line.decode("utf-8"))
        if not isinstance(value, dict):
            raise ValueError("Shelbay yanıtı nesne olmalı")
        return value

    def send(self, request):
        if not isinstance(request, dict) or not isinstance(request.get("op"), str) or request["op"] not in OPS:
            return {"error": "Desteklenmeyen Shelbay işlemi"}
        frame = (json.dumps(request, ensure_ascii=False, allow_nan=False) + "\n").encode("utf-8")
        if len(frame) > 65536:
            return {"error": "İstek 64 KiB sınırını aşıyor"}
        self.proc.stdin.write(frame)
        self.proc.stdin.flush()
        return self.receive()

    def call(self, op, **args):
        result = self.send(dict(op=op, **args))
        if "error" in result:
            raise RuntimeError(result["error"])
        return result

    def wait(self, started, timeout):
        sid = started.get("id")
        qid = started.get("queue")
        if type(sid) is not int and type(qid) is not int:
            raise ValueError("Görev kimliği eksik")
        until = time.monotonic() + timeout
        while time.monotonic() < until:
            state = self.call("list")
            for job in state["pending"]:
                if job["queue"] == qid and job["failed"]:
                    raise RuntimeError(job["reason"] or "Görev başlatılamadı")
            for session in state["sessions"]:
                if (session["id"] == sid if sid is not None else session["queue"] == qid):
                    if session["ended"]:
                        return self.call("result", id=session["id"])
                    if session["alert"]:
                        raise RuntimeError("İzin bekleniyor. Terminale yanıt gönderilmedi.")
                    break
            time.sleep(0.25)
        raise TimeoutError("Görev bekleme süresi doldu")

    def close_if_idle(self):
        state = self.call("list")
        if not state["pending"] and all(s["ended"] and not s["alert"] and not s["question"]
                                        for s in state["sessions"]):
            self.call("close")
            self.proc.wait(timeout=10)


def authenticated(result):
    return (result.get("ended") is True and result.get("code") == 0
            and result.get("text", "").strip() == "SHELBAY_ACP_READY")


def metrics(report):
    """Only numeric fields emitted by qa/parallel.py may reach the reviewer."""
    rows = report["summary"]
    if not isinstance(rows, list) or len(rows) != 6:
        raise ValueError("Altı QA senaryosu gerekli")
    values = {}
    for row in rows:
        load, jobs = row["load"], row["jobs"]
        if type(load) is not bool or type(jobs) is not int or jobs not in (1, 2, 4):
            raise ValueError("Geçersiz QA senaryosu")
        if row["rounds"] != 5 or row["key_samples"] != 20 or (load, jobs) in values:
            raise ValueError("Eksik veya yinelenen QA senaryosu")
        times = [row[key] for key in ("frame_p95_ms", "alert_p95_ms", "decision_p95_ms", "elapsed_ms")]
        if not all(type(n) in (int, float) and 0 <= n <= 180000 and math.isfinite(n) for n in times):
            raise ValueError("Geçersiz QA süresi")
        values[load, jobs] = [round(n, 3) for n in times]
    return [[load, jobs, *values[load, jobs]] for load, jobs in sorted(values)]


def read_summary(path):
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 128 * 1024:
        raise ValueError("Geçersiz QA dosyası")
    return metrics(json.loads(path.read_text(encoding="utf-8")))


def wait_for_change(path):
    before = read_summary(path) if path.exists() else None
    while True:
        time.sleep(2)
        try:
            if not path.exists():
                continue
            current = read_summary(path)
        except (FileNotFoundError, json.JSONDecodeError):
            continue  # The QA runner may be between creation and write.
        if current != before:
            return current


def daemon(exe, project):
    local = project / ".local"
    local.mkdir(exist_ok=True)
    if local.resolve().parent != project:
        raise ValueError("QA klasörü proje dışında")
    report = local / "parallel-results.json"
    workspace = Path(tempfile.mkdtemp(prefix="shelbay-review-", dir=local))
    client = None
    try:
        for binary in (exe, exe.with_name("newterminal-worker.exe"), exe.with_name("newterminal-pty.exe")):
            shutil.copyfile(binary, workspace / binary.name)
        (workspace / ".local").mkdir()
        policy = {"global": {"roles": {"review": {"cli": ["Antigravity"], "max_task_usd": DAEMON_BUDGET}}}}
        (workspace / ".local/profiles.json").write_text(json.dumps(policy), encoding="utf-8")
        client = Shelbay(workspace / exe.name, workspace)
        status = client.wait(client.call("check"), 60)
        if not authenticated(status):
            raise RuntimeError("Gemini–agy oturumu doğrulanamadı. İnceleme gönderilmedi.")
        emit({"waiting": True, "max_reviews": 1, "max_reported_usd": DAEMON_BUDGET})
        rows = wait_for_change(report)
        prompt = (
            "Araç, dosya, ağ ve komut kullanma. Yalnız bu sayısal terminal QA özeti üzerinden "
            "izinlerin yanlış oturuma gitmesi, giriş odağı ve iş sırası için olası hataları "
            "ve eksik kabul testlerini Türkçe listele. Kanıtı olmayan hataları varsayım olarak belirt. "
            "Satırlar [yük, iş sayısı, kare p95 ms, izin p95 ms, sıra kararı p95 ms, toplam ms]. "
            "Her satır 5 tur ve 20 tuş örneği. İlk üç süre hedefi 50, 250 ve 500 ms. "
            + json.dumps(rows)
        )
        started = client.call("review", provider="Antigravity", task=prompt, estimate=DAEMON_BUDGET, window=False)
        result = client.wait(started, 300)
        emit(result)
        return int(result.get("code") != 0)
    finally:
        if client is not None:
            client.close_if_idle()
        if client is None or client.proc.poll() is not None:
            if workspace.resolve().parent == local.resolve() and not workspace.is_symlink():
                shutil.rmtree(workspace)
        else:
            emit({"warning": "Açık iş korundu. Shelbay penceresini kontrol et.", "workspace": str(workspace)})


def stdio(client):
    emit(client.ready)
    for line in sys.stdin.buffer:
        try:
            request = json.loads(line.decode("utf-8"))
            reply = client.send(request)
        except (ValueError, TypeError):
            emit({"error": "Geçerli bir UTF-8 JSON isteği gerekli"})
            continue
        emit(reply)
        if "error" not in reply and request["op"] == "close":
            return


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=ROOT / "Shelbay.exe")
    parser.add_argument("--project", type=Path, default=Path.cwd())
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--check", action="store_true", help="Open an AGY ACP session and select the review model without sending a prompt")
    modes.add_argument("--open", nargs="+", metavar="PROVIDER")
    modes.add_argument("--file", metavar="PATH")
    modes.add_argument("--review", metavar="PROVIDER")
    modes.add_argument("--stdio", action="store_true", help="Exchange newline-delimited JSON")
    modes.add_argument("--daemon", action="store_true", help="Review one changed parallel QA summary and exit")
    parser.add_argument("--task")
    args = parser.parse_args()
    if bool(args.review) != bool(args.task and args.task.strip()):
        parser.error("--review and --task must be used together")
    project, exe = args.project.resolve(strict=True), args.exe.resolve(strict=True)
    if not project.is_dir() or not exe.is_file():
        parser.error("Check --project and --exe paths")
    if args.daemon:
        return daemon(exe, project)
    client = Shelbay(exe, project)
    if args.stdio:
        return stdio(client)
    if args.file:
        try:
            emit(client.call("file", path=args.file.replace("\\", "/")))
        except RuntimeError:
            client.close_if_idle()
            raise
        return 0
    if args.open:
        for provider in args.open:
            emit(client.call("open", provider=provider, window=True))
        return 0
    try:
        if args.check:
            result = client.wait(client.call("check"), 60)
            ready = authenticated(result)
            emit(dict(result, ready=ready))
            return int(not ready)
        result = client.wait(client.call("review", provider=args.review, task=args.task, window=True), 300)
        emit(result)
        return int(result.get("code") != 0)
    finally:
        client.close_if_idle()


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
    except (OSError, ValueError, TypeError, KeyError, RuntimeError, subprocess.SubprocessError) as exc:
        emit({"error": str(exc)})
        sys.exit(1)
