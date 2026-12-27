"""Check the installed, opted-in Finder agent without generating clicks or requesting access."""
import argparse
import hashlib
import json
import os
import plistlib
import socket
import stat
import subprocess
import time
from pathlib import Path


def probe(directory, pid):
    address = directory / f"probe-{os.getpid()}-{time.monotonic_ns()}"
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as client:
        client.settimeout(0.6)
        client.bind(str(address))
        try:
            start = time.monotonic()
            client.sendto(b"?", str(directory / "control.sock"))
            if client.recv(8) != pid.to_bytes(4, "little"):
                raise ValueError("unexpected responder")
            return (time.monotonic() - start) * 1000
        finally:
            address.unlink(missing_ok=True)


def check(app):
    contents = app / "Contents"
    info = plistlib.loads((contents / "Info.plist").read_bytes())
    identifier = info["CFBundleIdentifier"]
    key = hashlib.sha256(identifier.encode()).hexdigest()[:16]
    directory = Path(f"/tmp/ifinder-finder-{os.geteuid()}-{key}")
    meta = directory.lstat()
    if not stat.S_ISDIR(meta.st_mode) or meta.st_uid != os.geteuid() or meta.st_mode & 0o077:
        raise ValueError("unsafe status directory")
    with (directory / "status.json").open("rb") as stream:
        state = json.loads(stream.read(1025))
    pid = state["pid"]
    helper = contents / "MacOS/ifinder-finder-agent"
    image = helper.stat()
    if state.get("image") != [image.st_dev, image.st_ino]:
        raise ValueError("status belongs to a different helper build")
    if state["status"] != "Active":
        raise ValueError(f"helper status {state['status']}")
    reply = probe(directory, pid)
    service = subprocess.check_output(
        ["launchctl", "print", f"gui/{os.getuid()}/{identifier}.finder-agent"],
        stderr=subprocess.DEVNULL, text=True,
    )
    fields = {line.strip() for line in service.splitlines()}
    if f"pid = {pid}" not in fields or "state = running" not in fields:
        raise ValueError("service PID mismatch")
    print(f"Active pid={pid} version={info['CFBundleShortVersionString']} reply={reply:.2f}ms")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, default=Path("/Applications/iFinder.app"))
    parser.add_argument("--wait", type=float, default=0)
    args = parser.parse_args()
    start = time.monotonic()
    while True:
        try:
            check(args.app)
            print(f"Ready after {time.monotonic()-start:.2f}s")
            return
        except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
            if time.monotonic()-start >= args.wait:
                raise SystemExit(str(error)) from error
            time.sleep(0.1)


if __name__ == "__main__":
    main()
