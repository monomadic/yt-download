"""Only the fixture generator and independent oracle have media tools on PATH."""
import json
import os
import shutil
import subprocess as sp
import sys
import tempfile
import threading
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from portable import BIN


class Site(SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path.startswith("/track") and self.headers.get("Referer") != "https://example.org/":
            return self.send_error(403)
        super().do_GET()


def packets(path, kind):
    data = sp.check_output(["ffprobe", "-loglevel", "error", "-select_streams", kind,
                            "-show_packets", "-show_entries", "packet=data_hash", "-show_data_hash",
                            "sha256", "-of", "json", path], text=True)
    return [p["data_hash"] for p in json.loads(data)["packets"]]


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    site = root / "site"
    site.mkdir()
    tools = root / "bin"
    tools.mkdir()
    cmd = [BIN.absolute(), "queue"]
    env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, YT_DOWNLOAD_HOME=tmp,
               YT_DOWNLOAD_ARCHIVE="", PATH=str(tools))
    for tool in ["ffmpeg", "ffprobe", "frontload"]:
        trap = tools / tool
        trap.write_text('#!/bin/sh\necho "$0" >> "$HOME/unwanted"\nexit 1\n')
        trap.chmod(0o755)

    def run(*args):
        sp.run([*cmd, *args], cwd=root, env=env, check=True, timeout=50)

    generate = ["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i"]
    video = site / "track.mp4"
    audio = site / "track.m4a"
    sp.run([*generate, "testsrc2=size=320x180:rate=24", "-t", "3", "-c:v", "libx264",
            "-g", "24", video], check=True)
    sp.run([*generate, "sine=frequency=400:sample_rate=48000", "-t", "3", "-c:a", "aac", audio], check=True)
    handler = partial(Site, directory=site)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{server.server_port}"
        # The real extractor, with a PATH that has no working merger or probe.
        shutil.copyfile(video, site / "direct.mp4")
        extractor = tools / "yt-dlp"
        extractor.symlink_to(shutil.which("yt-dlp"))
        run("add", base + "/direct.mp4", "direct.mkv", "--cookies-from-browser", "off")
        run("run")
        assert packets(video, "v") == packets(root / "direct.mkv", "v")
        assert not (root / "unwanted").exists()
        extractor.unlink()

        # Reproducible site-specific fields and split format selection.
        headers = {"Referer": "https://example.org/", "Authorization": "private"}
        fields = dict(id="movie", extractor_key="Example", title="An example", uploader="Somebody",
                      webpage_url=base + "/watch?v=42&signature=private", view_count=123,
                      description="First line\nSecond line 🎥", upload_date="20251010",
                      categories=["Art", "Nature"], custom={"size": [1, 2]},
                      chapters=[dict(start_time=0, end_time=1, title="First"),
                                dict(start_time=1, end_time=3, title="Second")],
                      requested_formats=[dict(url=base + "/" + f.name + "?token=private",
                                              format_id=str(i), http_headers=headers)
                                         for i, f in enumerate([video, audio])])
        extractor.write_text(f"""#!{sys.executable}
import sys, json
assert '--simulate' in sys.argv and '--dump-json' in sys.argv
print(json.dumps({fields!r}))
""")
        extractor.chmod(0o755)
        run("add", base + "/watch", "result.mkv", "--cookies-from-browser", "off")
        run("run")
        result = root / "result.mkv"
        assert not (root / "unwanted").exists()
        assert packets(video, "v") == packets(result, "v")
        assert packets(audio, "a") == packets(result, "a")
        info = json.loads(sp.check_output(["ffprobe", "-v", "error", "-show_format", "-show_chapters",
                                           "-of", "json", result]))
        assert [c["tags"]["title"] for c in info["chapters"]] == ["First", "Second"]
        tags = {k.lower(): v for k, v in info["format"]["tags"].items()}
        metadata = (root / "metadata-2.json").read_text()
        assert "private" not in metadata and "private" not in str(tags)
        doc = json.loads(metadata)
        assert doc == json.loads(tags["yt_dlp_metadata"])
        for key in ["custom", "view_count", "description", "categories", "chapters"]:
            assert doc[key] == fields[key]
        assert tags["date"] == "2025-10-10" and tags["actors"] == "Somebody"
        # A finite DASH representation. Initialization and media fragments
        # are resolved by yt-dlp, fetched and joined by the Rust worker.
        sp.run(["ffmpeg", "-loglevel", "error", "-i", video, "-c", "copy", "-f", "dash",
                "-seg_duration", "1", site / "movie.mpd"], check=True)
        run("add", base + "/movie.mpd", "dash.mkv", "--cookies-from-browser", "off")
        extractor.unlink()
        extractor.symlink_to(shutil.which("yt-dlp"))
        run("run")
        assert packets(video, "v") == packets(root / "dash.mkv", "v")
        assert not (root / "unwanted").exists()
        # WebM is a Matroska input. Both Opus preroll and VP9 packets matter.
        webm = site / "test.webm"
        sp.run([*generate, "testsrc2=size=320x180:rate=24", "-f", "lavfi", "-i",
                "sine=frequency=400:sample_rate=48000", "-t", "2", "-c:v", "libvpx-vp9",
                "-speed", "5", "-c:a", "libopus", webm], check=True)
        run("add", base + "/test.webm", "webm.mkv", "--cookies-from-browser", "off")
        run("run")
        for stream in ["v", "a"]:
            assert packets(webm, stream) == packets(root / "webm.mkv", stream)
        assert not (root / "unwanted").exists()
        server.shutdown()
    print("PASS extraction only, direct MP4, separate streams, DASH, WebM, packet hashes, metadata and chapters")
