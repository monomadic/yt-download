"""Headless end-to-end test with the installed yt-dlp, isolated config and media."""
import json
import os
import subprocess as sp
import tempfile
import threading
import time
from pathlib import Path
from http.server import ThreadingHTTPServer
from portable import BIN, Server, frames


class SlowServer(Server):
    def do_GET(self):
        if not self.server.slow:
            return super().do_GET()
        start = int(self.headers.get("Range", "bytes=0-")[6:].split("-")[0])
        data = self.server.media
        self.send_response(206 if start else 200)
        if start:
            self.server.resumed.append(start)
            self.send_header("Content-Range", f"bytes {start}-{len(data)-1}/{len(data)}")
        self.send_header("Content-Type", "video/x-matroska")
        self.send_header("Content-Length", str(len(data) - start))
        self.end_headers()
        try:
            for offset in range(start, len(data), 16384):
                self.wfile.write(data[offset:offset + 16384])
                time.sleep(.025)
        except (ConnectionResetError, BrokenPipeError):
            pass


with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), SlowServer) as server:
    root = Path(tmp)
    env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, YT_DOWNLOAD_HOME=tmp)
    env.pop("YT_DOWNLOAD_ARCHIVE", None)
    archive = root / "shared.txt"
    (root / "yt-dlp.conf").write_text(f'--download-archive "{archive}"\n')
    cmd = [BIN.absolute(), "queue"]

    def run(*args, fail=False):
        result = sp.run([*cmd, *args], cwd=root, env=env, capture_output=True,
                        text=True, timeout=50)
        assert bool(result.returncode) == fail, result
        return result.stdout.strip()

    def jobs():
        return json.loads((root / "queue.json").read_text())["jobs"]

    src = root / "input.mkv"
    sp.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
            "testsrc2=size=640x360:rate=24", "-f", "lavfi", "-i",
            "anullsrc=r=48000:cl=stereo", "-t", "6", "-c:v", "libx264",
            "-preset", "veryfast", "-g", "12", "-b:v", "2400k", "-c:a", "aac",
            "-metadata", "major_brand=isom", "-metadata", "compatible_brands=isom", src], check=True)
    server.media = src.read_bytes()
    server.requests = []
    server.changed = False
    server.slow = True
    server.resumed = []
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/media.mkv"
    print(run("inspect", url))
    assert run("add", url, "a.mkv", "--format", "best") == "1"
    run("add", url, "a.mkv", fail=True)
    run("add", "file:///tmp/example", "unsafe.mkv", fail=True)
    run("add", url, "b.mkv", "--native")
    run("pause", "2")
    child = sp.Popen([*cmd, "run"], cwd=root, env=env)
    for _ in range(900):
        if jobs()[0]["progress"]:
            break
        time.sleep(.02)
    assert jobs()[0]["progress"], jobs()
    assert json.loads((root / "metadata-1.json").read_text())["title"] == "media"
    assert not (root / "a.mkv").exists()
    run("run", fail=True)
    run("pause", "1")
    assert child.wait(timeout=20) == 0
    assert [j["state"] for j in jobs()] == ["Paused", "Paused"]
    run("resume", "1")
    run("run", "2")
    assert server.resumed, "expected Rust to resume an actual byte range"
    server.slow = False
    sp.run(["cargo", "test", "--locked", "--offline", "--test", "library", "--",
            "--ignored", "embedded_"], check=True, timeout=60,
           env=dict(os.environ, YT_TEST_URL=url, YT_DOWNLOAD_ARCHIVE="", XDG_CONFIG_HOME=tmp))
    run("resume", "2")
    run("run", "2")
    print(run("list"))
    assert all(j["state"] == "Done" for j in jobs())
    assert frames(src) == frames(root / "a.mkv") == frames(root / "b.mkv")
    tags = json.loads(sp.check_output(["ffprobe", "-v", "error", "-show_entries",
                      "format_tags", "-of", "json", root / "a.mkv"]))["format"]["tags"]
    tags = {k.lower(): v for k, v in tags.items()}
    assert tags["title"] == "media" and tags["yt_dlp_id"] == "media", tags
    assert tags["purl"] == tags["comment"] == tags["source_url"] == url, tags
    # Fields the site does not provide leave no placeholder tag.
    assert not {"keywords", "actors", "album"} & tags.keys(), tags
    assert "NA" not in tags.values(), tags
    # MP4 header labels mean nothing in an MKV.
    assert not {"major_brand", "compatible_brands"} & tags.keys(), tags
    assert archive.read_text().splitlines() == ["generic media"]
    run("add", url, "duplicate.mkv")
    run("run")
    assert jobs()[2]["state"] == "Archived" and not (root / "duplicate.mkv").exists()
    run("again", "3")
    run("run")
    assert archive.read_text().splitlines() == ["generic media"]
    assert (root / "duplicate.mkv").exists()
    run("add", url, "occupied.mkv")
    run("cancel", "4")
    run("retry", "4")
    (root / "occupied.mkv").write_bytes(b"keep")
    run("run", fail=True)
    assert jobs()[3]["state"] == "Failed"
    assert (root / "occupied.mkv").read_bytes() == b"keep"
    # A missing archive parent must not discard the published movie.
    archive.unlink()
    env["YT_DOWNLOAD_ARCHIVE"] = str(root / "missing/archive")
    run("add", url, "record.mkv")
    run("run", fail=True)
    assert jobs()[4]["published"] and jobs()[4]["state"] == "Failed"
    # Exercise two jobs simultaneously, then restart after a killed runner.
    env["YT_DOWNLOAD_ARCHIVE"] = ""
    server.slow = True
    run("add", url, "six.mkv")
    run("add", url, "seven.mkv")
    child = sp.Popen([*cmd, "run", "2"], cwd=root, env=env)
    for _ in range(900):
        if all(j["progress"] for j in jobs()[-2:]):
            break
        time.sleep(.02)
    assert all(j["state"] == "Running" and j["progress"] for j in jobs()[-2:])
    child.kill()
    child.wait(timeout=10)
    # Extraction children may still hold the runner lock until they exit.
    for _ in range(100):
        result = sp.run([*cmd, "run"], cwd=root, env=env, capture_output=True, timeout=45)
        if not result.returncode:
            break
        assert b"already running" in result.stderr, result
        time.sleep(.1)
    assert all(j["state"] == "Done" for j in jobs()[-2:])
    assert frames(src) == frames(root / "six.mkv") == frames(root / "seven.mkv")
    server.shutdown()
    (root / "missing").mkdir()
    run("retry", "5")
    run("run")
    assert (root / "missing/archive").read_text() == "generic media\n"
    print("PASS manager controls, media, archive and offline recording retry")
