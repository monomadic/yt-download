"""Exercise the embedded player on local MKVs. The test uses mpv's null audio device."""
import os
import subprocess
import tempfile
from pathlib import Path

with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    ffmpeg = ["ffmpeg", "-nostdin", "-loglevel", "error"]
    subprocess.run(ffmpeg + [
        "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24",
        "-f", "lavfi", "-i", "anullsrc", "-t", "6",
        "-c:v", "libx264", "-c:a", "aac", root / "movie.mkv",
    ], check=True)
    subprocess.run(ffmpeg + [
        "-i", root / "movie.mkv", "-vn", "-c:a", "copy", root / "audio.mkv",
    ], check=True)
    subprocess.run([
        "cargo", "test", *(["--release"] if os.getenv("PLAYER_CAPTURE") else []),
        "--offline", "--locked", "--features", "ui",
        "--bin", "yt-download-ui", "--", "--ignored", "embedded_playback", "--nocapture",
    ], env=dict(os.environ, PLAYER_FIXTURES=folder), check=True, timeout=120)
