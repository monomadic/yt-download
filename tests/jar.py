"""Exercise the native host and real yt-dlp on synthetic, local-only cookies."""
import json
import os
from pathlib import Path
import struct
import subprocess as sp
import tempfile
import threading
import time
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer

class Protected(SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.headers.get("Cookie") != "fixture=only":
            self.send_error(403)
            return
        super().do_GET()

with tempfile.TemporaryDirectory() as tmp:
    home = Path(tmp)
    binary = Path("target/debug/yt-download-ui").resolve()
    env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=tmp, YT_DOWNLOAD_HOME=tmp, YT_DOWNLOAD_ARCHIVE="")
    os.chdir(tmp)
    sp.run([binary, "--setup-browser"], env=env, check=True)
    jar = home / "test.txt"
    original = "# Netscape HTTP Cookie File\n127.0.0.1\tFALSE\t/\tFALSE\t2147483647\tfixture\tonly\n"
    jar.write_text(original)
    (home / "yt-dlp.conf").write_text('--cookies ~/test.txt\n')
    sp.run(["ffmpeg","-v","error","-f","lavfi","-i","testsrc2","-t","1","-c:v","libx264","sample.mkv"],check=True)
    host = json.loads(next(home.glob("Library/Application Support/Google/Chrome/NativeMessagingHosts/*.json")).read_text())
    with ThreadingHTTPServer(("127.0.0.1",0),Protected) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}/sample.mkv"
        # The jar is also the default. Off must really send no cookies.
        for n, (profile, expected) in enumerate((("configured-jar","Done"),(None,"Done"),("off","Failed"))):
            data = json.dumps(dict(url=url,title="Test",profile=profile)).encode()
            result = sp.check_output([host["path"],host["allowed_origins"][0]],env=env,input=struct.pack("=I",len(data))+data)
            assert json.loads(result[4:])["status"] == "queued"
            for _ in range(200):
                queue = Path("queue.json").read_text()
                job = json.loads(queue)["jobs"][n]
                if job["state"] in ("Failed","Done"):
                    break
                time.sleep(.1)
            assert job["state"]==expected,(profile,job["error"])
            # The previous runner must exit before the next send starts one.
            time.sleep(.5)
        assert "fixture=only" not in queue and jar.read_text()==original
        print("PASS authenticated loopback, default jar, opt-out and unchanged source jar")
