"""Check the packaged executable, separately from the source text scan."""
import argparse
import hashlib
import plistlib
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("app", type=Path)
parser.add_argument("--reference", type=Path)
args = parser.parse_args()
version = (Path(__file__).resolve().parents[1] / "packaging/macos/VERSION").read_text().strip()
contents = args.app / "Contents"
info = plistlib.loads((contents / "Info.plist").read_bytes())
binary = (contents / "MacOS/ifinder").read_bytes()
errors = []
if info["CFBundleShortVersionString"] != version or info["CFBundleVersion"] != version.split(".")[-1]:
    errors.append(f"expected {version}, got {info['CFBundleShortVersionString']}")
# Unicode tables and third-party libraries can contain a bare U+00B7.
# The old UI embeds a space on either side of the separator.
for encoding in ("utf-8", "utf-16le"):
    hits = binary.count((" " + chr(183) + " ").encode(encoding))
    if hits:
        errors.append(f"{hits} spaced U+00B7 occurrences ({encoding})")
if args.reference and binary != (args.reference / "Contents/MacOS/ifinder").read_bytes():
    errors.append("installed executable differs from signed artifact")
print(args.app, info["CFBundleShortVersionString"], hashlib.sha256(binary).hexdigest())
if errors:
    raise SystemExit("\n".join(errors))
