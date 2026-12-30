"""Exercise yt-dlp thumbnail extraction with isolated local fixtures."""
import os
import subprocess
import tempfile
import threading
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    for name in ["poster.jpg", "video.mp4", "video.mkv"]:
        subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                        "testsrc2=size=320x180", "-frames:v", "1", root / name], check=True)
    for name, size in [("tall", "180x320"), ("wide", "320x180,setsar=2")]:
        subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                        f"testsrc2=size={size}", "-frames:v", "1", root / f"{name}.mp4"], check=True)
    (root / "index.html").write_text(
        '<html><head><title>Preview</title></head><body>'
        '<video poster="poster.jpg" src="video.mp4"></video></body></html>')
    handler = partial(SimpleHTTPRequestHandler, directory=folder)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        subprocess.run(["cargo", "test", "--offline", "--locked", "--features", "ui",
                        "--bin", "yt-download-ui", "--", "--ignored", "local_preview"],
                       env=dict(os.environ, PREVIEW_TEST_URL=f"http://127.0.0.1:{server.server_port}",
                                PREVIEW_TEST_MOVIE=str(root / "video.mp4")),
                       check=True, timeout=120)
