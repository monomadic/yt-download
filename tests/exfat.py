"""Publish onto a volume without hard links, using a temporary exFAT disk image."""
import json
import os
import subprocess as sp
import tempfile
import threading
from pathlib import Path
from http.server import ThreadingHTTPServer
from portable import BIN, Server

with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Server) as server:
    root, volume = Path(tmp), Path(tmp) / "volume"
    volume.mkdir()
    env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, YT_DOWNLOAD_HOME=tmp,
               YT_DOWNLOAD_ARCHIVE="")
    src = root / "input.mkv"
    sp.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24",
            "-t", "2", "-c:v", "libx264", src], check=True)
    server.media, server.requests, server.changed = src.read_bytes(), [], False
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/media.mkv"

    def run(*args, fail=False):
        result = sp.run([BIN.absolute(), "queue", *args], cwd=root, env=env,
                        capture_output=True, text=True, timeout=50)
        assert bool(result.returncode) == fail, result

    def job():
        return json.loads((root / "queue.json").read_text())["jobs"][-1]

    image = root / "disk.dmg"
    sp.run(["hdiutil", "create", "-quiet", "-size", "64m", "-fs", "ExFAT",
            "-volname", "yttest", image], check=True)
    sp.run(["hdiutil", "attach", "-quiet", "-nobrowse", "-mountpoint", volume, image], check=True)
    try:
        (volume / "a").touch()
        try:
            os.link(volume / "a", volume / "b")
            raise SystemExit("this volume has hard links, so the test proves nothing")
        except OSError:
            pass

        movie = volume / "movie.mkv"
        run("add", url, str(movie))
        run("run")
        assert job()["state"] == "Done" and movie.stat().st_size > 1000, job()
        assert not Path(job()["work"]).exists(), list(Path(job()["work"]).iterdir())

        # Someone else's file is kept, even an empty one.
        for name, content in [("full.mkv", b"keep"), ("empty.mkv", b"")]:
            run("add", url, str(volume / name))
            (volume / name).write_bytes(content)
            run("run", fail=True)
            assert job()["error"] == "destination occupied", job()
            assert (volume / name).read_bytes() == content

        # Stopped after claiming the name, before the move.
        # The staged movie is normally still there, but may have been lost.
        for name, staged in [("claimed.mkv", True), ("lost.mkv", False)]:
            run("add", url, str(volume / name))
            work = Path(job()["work"])
            (work / "moving").touch()
            (volume / name).touch()
            if staged:
                (work / "movie.mkv").write_bytes(movie.read_bytes())
            run("run")
            assert job()["state"] == "Done" and (volume / name).stat().st_size > 1000, job()

        # Stopped after the move, before the queue recorded it.
        run("add", url, str(volume / "moved.mkv"))
        (Path(job()["work"]) / "moving").touch()
        (volume / "moved.mkv").write_bytes(movie.read_bytes())
        requests = len(server.requests)
        run("run")
        assert job()["state"] == "Done" and len(server.requests) == requests, job()
        assert (volume / "moved.mkv").read_bytes() == movie.read_bytes()

        # A failed archive record keeps the movie, and retry finishes it.
        env["YT_DOWNLOAD_ARCHIVE"] = str(root / "missing/archive")
        run("add", url, str(volume / "record.mkv"))
        run("run", fail=True)
        assert job()["published"] and job()["state"] == "Failed", job()
        (root / "missing").mkdir()
        run("retry", str(job()["id"]))
        run("run")
        assert job()["state"] == "Done" and (volume / "record.mkv").stat().st_size > 1000
    finally:
        server.shutdown()
        sp.run(["hdiutil", "detach", "-quiet", "-force", volume], check=True)
    print("PASS exFAT publication, no overwriting and interrupted moves")
