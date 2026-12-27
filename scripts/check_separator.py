"""Reject the forbidden UI separator in repository text, including escaped forms."""
import re
import subprocess
import sys
from pathlib import Path

PATTERN = re.compile(
    chr(183) + r"|\\(?:u00b7|U000000b7|u\{0*b7\}|xb7)|&(?:middot|#0*183|#x0*b7);",
    re.IGNORECASE,
)


def self_test():
    slash, amp = chr(92), chr(38)
    for value in (chr(183), slash+"u00B7", slash+"u{B7}", slash+"u{00b7}", slash+"U000000B7",
                  amp+"middot;", amp+"#183;", amp+"#xB7;"):
        assert PATTERN.fullmatch(value), value
    for value in ("u00B7", "U+00B7", " ", r"\u00B8", "&#1830;"):
        assert not PATTERN.search(value), value


def main():
    self_test()
    failed = False
    for raw in subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"]
    ).split(b"\0"):
        if not raw:
            continue
        path = Path(raw.decode("utf8", "surrogateescape"))
        if path.is_symlink() or not path.is_file():
            continue
        data = path.read_bytes()
        if b"\0" in data:
            continue
        for number, line in enumerate(data.decode("utf8", "replace").splitlines(), 1):
            if PATTERN.search(line):
                print(f"{path}:{number}: forbidden separator")
                failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
