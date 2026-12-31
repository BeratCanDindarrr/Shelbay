"""Windows ConPTY transport soak. Run python qa/pty-soak.py after building the core.
The round trip ends at the Python reader, before GPUI scheduling or rendering.
"""
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time

COUNT = 8
LINES = 50_000
PROBES = 20
TEXT = "Çığ-İz-şü"
ROOT = Path(__file__).resolve().parents[1]
NOW = time.perf_counter


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def child(index):
    # VT output is opt-in on the Windows console even when connected to a PTY.
    kernel = ctypes.windll.kernel32
    kernel.GetStdHandle.restype = wintypes.HANDLE
    stdout = wintypes.HANDLE(kernel.GetStdHandle(-11))
    mode = wintypes.DWORD()
    check(kernel.GetConsoleMode(stdout, ctypes.byref(mode)), "Not a real console")
    check(kernel.SetConsoleMode(stdout, mode.value | 4), "VT output unavailable")
    print(f"READY:{os.getpid()}!", flush=True)
    while True:
        line = input()
        if line == "go":
            break
        check(line.startswith("ping:" + TEXT + ":"), "Invalid UTF-8 input")
        print(f"PONG:{line.split(':')[-1]}:{TEXT}!", flush=True)
    for start in range(0, LINES, 64):
        sys.stdout.write("".join(
            f"\x1b[3{1 + n % 6}m#{index}:{n:05d}:{TEXT}!\x1b[0m\n"
            for n in range(start, min(start + 64, LINES))
        ))
    print(f"DONE:{index}!", flush=True)
    check(input() == "bye", "Missing exit command")


class Terminal:
    def __init__(self, exe, index):
        self.index = index
        self.log = bytearray()
        self.dsr = 0
        self.handle = None
        self.lock = threading.Lock()
        self.available = threading.Condition()
        self.error = None
        self.closed = False
        self.proc = subprocess.Popen(
            [exe, sys.executable, "-I", "-X", "utf8", "-u", Path(__file__).resolve(), "--child", str(index)],
            cwd=exe.parent, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, creationflags=subprocess.CREATE_NO_WINDOW
        )
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def send(self, text):
        with self.lock:
            self.proc.stdin.write((json.dumps(text) + "\n").encode())
            self.proc.stdin.flush()

    def read(self):
        tail = b""
        try:
            while chunk := self.proc.stdout.read1(16384):
                # The initial cursor-position request may straddle two pipe reads.
                joined = tail + chunk
                for _ in range(joined.count(b"\x1b[6n")):
                    self.send("\x1b[1;1R")
                    self.dsr += 1
                tail = joined[-3:]
                with self.available:
                    self.log.extend(chunk)
                    self.available.notify()
        except Exception as exc:
            self.error = exc
        finally:
            with self.available:
                self.closed = True
                self.available.notify()

    def wait_for(self, marker, timeout=15):
        deadline = NOW() + timeout
        offset = 0
        with self.available:
            while self.log.find(marker, offset) == -1:
                if self.closed or NOW() >= deadline:
                    raise RuntimeError(f"PTY {self.index} missing {marker!r}: {self.error}, {self.log[-240:]!r}")
                offset = max(0, len(self.log) - len(marker) + 1)
                self.available.wait(deadline - NOW())

    def ready(self, kernel):
        self.wait_for(b"!")
        found = re.search(rb"READY:(\d+)!", self.log)
        check(found, f"Bad READY from PTY {self.index}: {self.log[-160:]!r}")
        pid = int(found[1])
        self.handle = kernel.OpenProcess(0x100000, False, pid)  # SYNCHRONIZE only
        check(self.handle and kernel.WaitForSingleObject(self.handle, 0) == 258, f"No child {pid}")

    def verify(self):
        self.reader.join(timeout=5)
        check(not self.reader.is_alive() and not self.error, f"Reader failed: {self.error}")
        text = self.log.decode("utf-8", errors="strict")
        check(self.dsr, f"PTY {self.index} had no cursor query")
        check(re.search(r"\x1b\[3[1-6]m", text), f"PTY {self.index} had no ANSI colors")
        count = 0
        for match in re.finditer(r"#(\d):(\d{5}):" + TEXT + "!", text):
            check(int(match[1]) == self.index and int(match[2]) == count,
                  f"PTY {self.index} expected line {count}, got {match[0]}")
            count += 1
        check(count == LINES, f"PTY {self.index} received {count}/{LINES}")

    def close(self, kernel):
        if self.proc.poll() is None:
            self.proc.stdin.close()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3)
        if self.handle:
            kernel.CloseHandle(self.handle)


def run(exe):
    kernel = ctypes.windll.kernel32
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    terms = []
    try:
        for i in range(COUNT):
            terms.append(Terminal(exe, i))
        for term in terms:
            term.ready(kernel)
        probe, *others = terms
        start = NOW()
        for term in others:
            term.send("go\r")
        for term in others:
            term.wait_for(f"#{term.index}:00000:".encode())
        samples = []
        for i in range(PROBES):
            t = NOW()
            probe.send(f"ping:{TEXT}:{i}\r")
            probe.wait_for(f"PONG:{i}:{TEXT}!".encode())
            elapsed = (NOW() - t) * 1000
            if any(b"DONE:" in term.log[-256:] for term in others):
                break
            samples.append(elapsed)
        check(samples, "No prompt round trip while all seven producers were active")
        probe.send("go\r")
        for term in terms:
            term.wait_for(f"DONE:{term.index}!".encode(), timeout=120)
        duration = NOW() - start
        for term in terms:
            term.send("bye\r")
        for term in terms:
            check(term.proc.wait(timeout=10) == 0, f"Core {term.index} failed")
            check(kernel.WaitForSingleObject(term.handle, 2000) == 0, f"Orphan child {term.index}")
            term.verify()
        print(json.dumps({
            "core": exe.name, "ptys": COUNT, "verified_lines": COUNT * LINES,
            "dsr_answers": sum(t.dsr for t in terms), "seconds": round(duration, 3),
            "lines_per_second": round(COUNT * LINES / duration), "orphan_children": 0,
            "prompt_probes_during_7_floods": len(samples),
            "transport_rtt_median_ms": round(statistics.median(samples), 3),
            "transport_rtt_p95_ms": round(sorted(samples)[(95 * len(samples) - 1) // 100], 3),
            "transport_rtt_max_ms": round(max(samples), 3),
        }, indent=2))
    finally:
        for term in terms:
            term.close(kernel)


if __name__ == "__main__":
    check(sys.platform == "win32", "Windows required")
    if len(sys.argv) == 3 and sys.argv[1] == "--child":
        child(int(sys.argv[2]))
    else:
        build = ROOT / "native" / "target" / "debug"
        core = build / "newterminal-core.exe"
        if not core.is_file():
            core = build / "newterminal-pty.exe"
        check(core.is_file(), "Build the PTY core first")
        (ROOT / ".local").mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="pty-soak-", dir=ROOT / ".local") as temp:
            run(Path(shutil.copy2(core, temp)))
