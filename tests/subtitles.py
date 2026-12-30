"""HLS with subtitles becomes one MKV with only the English track embedded."""
import json
import os
import subprocess as sp
import tempfile
import threading
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from portable import BIN


class Quiet(SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    site = root / "site"
    site.mkdir()
    sp.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24",
            "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-t", "4", "-c:v", "libx264",
            "-preset", "veryfast", "-g", "24", "-c:a", "aac", "-hls_time", "1",
            "-hls_playlist_type", "vod", site / "video.m3u8"], check=True)
    master = "#EXTM3U\n"
    for lang in ("en", "fr"):
        (site / f"{lang}.vtt").write_text(
            f"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nhello {lang}\n")
        (site / f"{lang}.m3u8").write_text(
            "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-PLAYLIST-TYPE:VOD\n"
            f"#EXTINF:4,\n{lang}.vtt\n#EXT-X-ENDLIST\n")
        master += (f'#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="s",NAME="{lang}",'
                   f'LANGUAGE="{lang}",URI="{lang}.m3u8"\n')
    master += '#EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=320x180,SUBTITLES="s"\nvideo.m3u8\n'
    (site / "master.m3u8").write_text(master)
    home = root / "home"
    home.mkdir()
    env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, YT_DOWNLOAD_HOME=str(home),
               YT_DOWNLOAD_ARCHIVE="")
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(Quiet, directory=site)) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        queue = [BIN.absolute(), "queue"]
        url = f"http://127.0.0.1:{server.server_port}/master.m3u8"
        sp.run([*queue, "add", url, "movie.mkv"], cwd=root, env=env, check=True)
        sp.run([*queue, "run"], cwd=root, env=env, check=True, timeout=50)
        server.shutdown()
    job = json.loads((home / "queue.json").read_text())["jobs"][0]
    assert job["state"] == "Done", job
    movie = root / "movie.mkv"
    info = json.loads(sp.check_output(["ffprobe", "-v", "error", "-show_streams",
                                       "-show_format", "-of", "json", movie]))
    assert "matroska" in info["format"]["format_name"], info
    assert sorted(s["codec_type"] for s in info["streams"]) == ["audio", "subtitle", "video"], info
    text = sp.check_output(["ffmpeg", "-loglevel", "error", "-i", movie, "-map", "0:s",
                            "-f", "srt", "-"], text=True)
    assert "hello en" in text and "hello fr" not in text, text
    # Compare every decoded video frame and audio block, independently of the
    # different container time bases and ordering.
    def decoded(path, stream):
        data = sp.check_output(["ffmpeg", "-v", "error", "-xerror", "-i", path, "-map", stream,
                                "-f", "framemd5", "-"], text=True)
        return [line.rsplit(",", 1)[-1].strip() for line in data.splitlines() if not line.startswith("#")]

    for stream in ["0:v", "0:a"]:
        source = decoded(site / "video.m3u8", stream)
        assert source and source == decoded(movie, stream), stream
    assert not Path(job["work"]).exists(), "staging files left behind"
    print("PASS embedded English subtitles in MKV")
