"""Offline integration exercise. Requires ffmpeg with libx264 and a debug build."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import fcntl
import json
import os
import shutil
import subprocess
import tempfile
import threading
import time

BIN = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / "debug/yt-download"
CHUNK = 256 * 1024


class Server(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if not self.headers.get("Range"):
            self.send_response(200)
            self.send_header("Content-Type", "video/x-matroska")
            self.send_header("Content-Length", str(len(self.server.media)))
            self.end_headers()
            try:
                self.wfile.write(self.server.media)
            except (ConnectionResetError, BrokenPipeError):
                pass
            return
        start, end = map(int, self.headers["Range"][6:].split("-"))
        if start == CHUNK:
            time.sleep(0.08)
        body = self.server.media[start:end + 1]
        if self.server.changed:
            body = bytes([body[0] ^ 1]) + body[1:]
        self.send_response(206)
        self.send_header("Content-Range", f"bytes {start}-{end}/{len(self.server.media)}")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.server.requests.append(start)
        try:
            self.wfile.write(body)
        except (ConnectionResetError, BrokenPipeError):
            pass


def run(*args, error=None):
    result = subprocess.run([BIN, *args], capture_output=True, text=True, timeout=30)
    if error:
        assert result.returncode and error in result.stderr, result
    else:
        assert not result.returncode, result.stderr


def packets(path):
    return subprocess.check_output(["ffprobe", "-v", "error", "-show_packets",
        "-show_entries", "packet=stream_index,pts,size,data_hash", "-show_data_hash",
        "sha256", "-of", "compact", path], stderr=subprocess.STDOUT)


def frames(path):
    data = subprocess.check_output(["ffmpeg", "-loglevel", "fatal", "-i", path,
                                    "-map", "0:v", "-map", "0:a", "-f", "framemd5", "-"])
    return [line for line in data.splitlines() if not line.startswith(b"#")]


def exercise(root, server, padded):
    src = root / "source.mkv"
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                    "testsrc2=size=640x360:rate=24", "-f", "lavfi", "-i",
                    "anullsrc=r=48000:cl=stereo", "-t", "24", "-c:v", "libx264",
                    "-preset", "veryfast", "-g", "12", "-b:v", "2400k", "-c:a", "aac",
                    *(["-reserve_index_space", "65536"] if padded else []), src], check=True)
    server.media = src.read_bytes()
    server.requests = []
    server.changed = False
    url = f"http://127.0.0.1:{server.server_port}/media.mkv"
    reference = frames(src)
    encoded = packets(src)
    for percent in (10, 25, 75):
        part = root / f"{percent}.mkv"
        run("start", url, part, str(percent))
        decoded = frames(part)
        counts = [sum(line.startswith(prefix) for line in decoded) for prefix in (b"0,", b"1,")]
        assert min(counts) > 0
        partial = packets(part)
        assert partial and encoded.startswith(partial)
        print(percent, part.stat().st_size, counts)
    assert server.requests.index(2 * CHUNK) < server.requests.index(CHUNK)
    moved = root / "other" / "moved.mkv"
    moved.parent.mkdir()
    shutil.move(part, moved)
    original = moved.read_bytes()
    with moved.open("r+b") as locked:
        fcntl.flock(locked, fcntl.LOCK_EX)
        result = subprocess.run([BIN, "resume", moved], capture_output=True, timeout=5)
        assert result.returncode and moved.read_bytes() == original
    run("finish", moved, root / "too-early.mkv", error="incomplete")
    server.changed = True
    run("resume", moved, error="source mismatch")
    assert moved.read_bytes() == original
    server.changed = False
    with moved.open("r+b") as f:
        f.seek(CHUNK + 10)
        f.write(bytes([original[CHUNK + 10] ^ 1]))
    run("resume", moved, error="damaged prefix")
    # Simulate a torn newest record and trailing, uncommitted media.
    base = original.index(b"FLPART01") + 16
    records = []
    for offset in (base, base + 16384):
        generation = int.from_bytes(original[offset+32:offset+40], "little")
        size = int.from_bytes(original[offset+40:offset+44], "little")
        record = json.loads(original[offset+44:offset+44+size])
        records.append((generation, offset, record))
    older, latest = sorted(records)
    assert latest[2]["output"] == len(original)
    assert latest[2]["committed"] < len(original)
    damaged = latest[1]
    moved.write_bytes(original[:damaged] + bytes(32) + original[damaged + 32:] + b"junk")
    torn = moved.read_bytes()
    damaged = older[1]
    moved.write_bytes(torn[:damaged] + bytes(32) + torn[damaged + 32:])
    run("resume", moved, error="no valid checkpoint")
    moved.write_bytes(torn)
    server.requests.clear()
    run("resume", moved)
    assert server.requests[0] == older[2]["committed"] - 4096
    final = root / "final.mkv"
    run("finish", moved, final)
    assert b"FLPART01" not in final.read_bytes()
    assert frames(final) == reference
    assert packets(final) == encoded
    killed = root / "killed.mkv"
    with subprocess.Popen([BIN, "start", url, killed, "100"], stdout=subprocess.PIPE) as proc:
        assert proc.stdout.readline().startswith(b"committed")
        proc.kill()
        proc.wait()
    assert killed.stat().st_size < len(server.media)
    run("resume", killed)
    assert frames(killed) == reference
    print("PASS", len(reference), "decoded video/audio frames matched")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Server) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        for padded in (False, True):
            root = Path(tmp) / str(padded)
            root.mkdir()
            exercise(root, server, padded)
        server.shutdown()

