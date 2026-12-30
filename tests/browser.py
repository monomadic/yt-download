"""Exercise setup and Chrome message framing entirely in a temporary home."""
import fcntl
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import time

binary = Path(os.environ.get("YT_DOWNLOAD_UI", "target/debug/yt-download-ui")).resolve()
with tempfile.TemporaryDirectory() as temp:
    home = Path(temp)
    env = dict(os.environ, HOME=temp, YT_DOWNLOAD_HOME=temp)
    ext = Path(subprocess.check_output([binary, "--setup-browser"], env=env, text=True).strip())
    assert (ext / "manifest.json").read_bytes() == Path("extension/manifest.json").read_bytes()
    host, = (home / "Library/Application Support/Google/Chrome/NativeMessagingHosts").glob("*.json")
    manifest = json.loads(host.read_text())
    subprocess.run(["codesign", "--verify", "--strict", ext.parent / "helper"], check=True)
    origin, = manifest["allowed_origins"]
    # Prevent any downloads or browser access. Exercise queue submission only.
    lease = (home / "runner.lock").open("w")
    fcntl.flock(lease, fcntl.LOCK_EX)

    def send(origin=origin, **fields):
        payload = json.dumps(dict({"title": "../An example", "url": "https://example.org/watch"}, **fields)).encode()
        reply = subprocess.run([manifest["path"], origin], env=env, capture_output=True,
                               input=struct.pack("=I", len(payload)) + payload, timeout=10)
        if reply.returncode:
            assert not reply.stdout
            return "rejected"
        assert struct.unpack("=I", reply.stdout[:4])[0] == len(reply.stdout) - 4
        return json.loads(reply.stdout[4:])["status"]

    assert send("chrome-extension://wrong/") == "rejected"
    assert send(profile="chrome:/tmp/foo") == "error"
    assert send(url="file:///tmp/movie") == "error"
    assert send(path="/tmp/movie") == "error"
    assert send(profile="chrome:Profile 2") == "queued"
    assert send() == "duplicate"
    assert send(url="https://example.org/off", profile="off") == "queued"
    assert send(url="https://example.org/second") == "queued"
    # With starting turned off in Settings, it is added paused.
    settings = home / "settings.json"
    settings.write_text('{"start":false}')
    assert send(url="https://example.org/held") == "queued"
    held = json.loads((home / "queue.json").read_text())["jobs"].pop()
    assert (held["url"], held["state"].lower()) == ("https://example.org/held", "paused")
    settings.unlink()
    jobs = json.loads((home / "queue.json").read_text())["jobs"][:3]
    assert [j["browser"] for j in jobs] == ["chrome:Profile 2", "off", None]
    assert all(Path(j["dest"]).parent == home.resolve() / "Downloads" for j in jobs)
    # Each send left a detached runner behind. Let them see the lock and go
    # before their home does.
    for _ in range(100):
        if subprocess.run(["pgrep", "-f", manifest["path"]], stdout=subprocess.DEVNULL).returncode:
            break
        time.sleep(0.1)
    print("PASS isolated browser setup, native messaging, duplicates, profiles and destination scope")
