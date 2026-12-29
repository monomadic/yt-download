"""Headless progressive mux regression. Run after cargo build."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import json
import subprocess
import tempfile
import threading
import time

from portable import BIN, run


class PairServer(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        data = self.server.tracks[self.path]
        request = self.headers.get("Range")
        if not request:
            self.send_response(200)
            self.send_header("Content-Type", "video/x-matroska")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            # yt-dlp only needs the response headers to identify the fixture.
            return
        start, end = map(int, request[6:].split("-"))
        if self.path == "/video.mkv" and 1200000 < start < 2000000:
            self.server.gate.wait(timeout=5)
        if self.path == "/audio.mkv":
            time.sleep(0.008)
        body = data[start:end+1]
        self.send_response(206)
        self.send_header("Content-Range", f"bytes {start}-{end}/{len(data)}")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.server.ranges.append((self.path, start, end))
        try:
            self.wfile.write(body)
        except (ConnectionResetError, BrokenPipeError):
            pass


def packets(path, stream):
    data = subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", stream,
        "-show_packets", "-show_entries", "packet=pts,size,data_hash", "-show_data_hash",
        "sha256", "-of", "json", path], stderr=subprocess.STDOUT)
    return json.loads(data)["packets"]


def decoded(path, stream):
    return subprocess.check_output(["ffmpeg", "-v", "error", "-xerror", "-i", path,
        "-map", f"0:{stream}", "-f", "hash", "-hash", "sha256", "-"])


def compare(path, reference, partial=False):
    tracks = [packets(path, s) for s in "va"]
    for actual, expected in zip(tracks, reference):
        assert actual and actual == expected[:len(actual)], (path, actual[:2], expected[:2])
        assert (len(actual) < len(expected)) == partial
    if partial:
        ends = [max(pkt["pts"] for pkt in t) for t in tracks]
        assert abs(ends[0] - ends[1]) <= 160, ends
        print(path.name, [len(t) for t in tracks], ends)
    return tracks


def exercise(root, server):
    paths = [root / name for name in ("video.mkv", "audio.mkv")]
    base = ["ffmpeg", "-v", "error", "-f", "lavfi", "-i"]
    subprocess.run([*base, "testsrc2=size=640x360:rate=24", "-t", "24", "-c:v",
        "libx264", "-preset", "veryfast", "-g", "24", "-bf", "3", "-b:v", "2M", paths[0]], check=True)
    subprocess.run([*base, "anoisesrc=r=48000:seed=42:amplitude=0.02", "-t", "23.8",
        "-c:a", "aac", "-b:a", "128k", "-output_ts_offset", "0.2", paths[1]], check=True)
    server.gate = threading.Event()
    server.gate.set()
    server.tracks = {"/" + p.name: p.read_bytes() for p in paths}
    server.ranges = []
    urls = [f"http://127.0.0.1:{server.server_port}{path}" for path in server.tracks]
    reference = [packets(p, s) for p, s in zip(paths, "va")]
    assert reference[1][0]["pts"] > 0
    assert any(a["pts"] > b["pts"] for a, b in zip(reference[0], reference[0][1:]))
    for pct in (10, 25, 75):
        part = root / f"pair-{pct}.mkv"
        server.ranges.clear()
        run("pair", *urls, part, str(pct))
        compare(part, reference, partial=True)
        for s in "va":
            decoded(part, s)
        if pct == 10:
            for name, data in server.tracks.items():
                received = sum(b-a+1 for path, a, b in server.ranges if path == name)
                print(name, received, "of", len(data))
                assert 0 < received < len(data)
    run("finish", part, root / "early.mkv", error="incomplete")
    moved = part.rename(root / "relocated.mkv")
    saved = moved.read_bytes()
    audio = server.tracks["/audio.mkv"]
    server.tracks["/audio.mkv"] = audio + b"!"
    run("resume", moved, error="source size changed")
    assert saved == moved.read_bytes()
    server.tracks["/audio.mkv"] = audio
    base = saved.index(b"FLPART01") + 16
    slots = [base, base + 16384]
    newest = max(slots, key=lambda i: int.from_bytes(saved[i+32:i+40], "little"))
    length = int.from_bytes(saved[newest+40:newest+44], "little")
    state = json.loads(saved[newest+44:newest+44+length])
    pos = state["sources"][1]["next"]["offset"] - 1
    server.tracks["/audio.mkv"] = audio[:pos] + bytes([audio[pos] ^ 1]) + audio[pos+1:]
    run("resume", moved, error="source overlap changed")
    assert moved.read_bytes() == saved
    server.tracks["/audio.mkv"] = audio
    # Force fallback to the older, mutually consistent pair of cursors.
    moved.write_bytes(saved[:newest] + bytes(32) + saved[newest+32:] + b"unfinished")
    server.ranges.clear()
    run("resume", moved)
    compare(moved, reference)
    final = root / "finished.mkv"
    run("finish", moved, final)
    assert b"FLPART01" not in final.read_bytes()
    compare(final, reference)
    for path, s in zip(paths, "va"):
        assert decoded(path, s) == decoded(final, s)
    killed = root / "interrupted.mkv"
    server.gate.clear()
    with subprocess.Popen([BIN, "pair", *urls, killed, "100"], stdout=subprocess.PIPE) as proc:
        assert proc.stdout.readline().startswith(b"committed")
        try:
            for stream in "va":
                decoded(killed, stream)
            assert proc.poll() is None
        finally:
            proc.kill()
            proc.wait()
            server.gate.set()
    run("resume", killed)
    compare(killed, reference)
    print("PASS paired streams", [len(t) for t in reference])


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), PairServer) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        exercise(Path(tmp), server)
        server.shutdown()

