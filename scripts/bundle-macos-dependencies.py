#!/usr/bin/env python3
"""Copy a Mach-O executable's complete non-system dylib closure into its app.

Run after linking and before signing. Fail closed for unresolved dependencies or
architecture mismatches, rather than producing a package that opens only on the
build machine.
"""
import argparse
import functools
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path


def run(*args):
    return subprocess.check_output(args, text=True, stderr=subprocess.STDOUT)


def dependencies(path):
    lines = run("otool", "-L", str(path)).splitlines()[1:]
    return [re.sub(r"\s+\(compatibility version .*", "", line.strip()) for line in lines]


@functools.lru_cache(maxsize=None)
def architectures(path):
    return set(run("lipo", "-archs", str(path)).strip().split())


@functools.lru_cache(maxsize=None)
def minimum_os(path, arch):
    output = run("vtool", "-arch", arch, "-show-build", str(path))
    match = re.search(r"^\s*minos\s+(\d+(?:\.\d+)*)\s*$", output, re.MULTILINE)
    if not match and "LC_VERSION_MIN_MACOSX" in output:
        match = re.search(r"^\s*version\s+(\d+(?:\.\d+)*)\s*$", output, re.MULTILINE)
    if not match:
        raise RuntimeError(f"Cannot determine minimum macOS version for {path} ({arch})")
    parts = [int(part) for part in match.group(1).split(".")]
    return tuple((parts + [0, 0, 0])[:3])


def system(path):
    return path.startswith(("/usr/lib/", "/System/Library/"))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("app", type=Path)
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args()
    app = args.app.resolve()
    executables = [app / "Contents/MacOS/ifinder"]
    for exe in executables:
        if not exe.is_file():
            raise RuntimeError(f"Missing executable: {exe}")
    frameworks = app / "Contents/Frameworks"
    if not args.verify:
        frameworks.mkdir(parents=True, exist_ok=True)
    queue = [(exe, {arch: minimum_os(exe, arch) for arch in architectures(exe)}) for exe in executables]
    visited = set()
    sources = {}
    while queue:
        path, required = queue.pop(0)
        key = (path, tuple(sorted(required.items())))
        if key in visited:
            continue
        visited.add(key)
        refs = dependencies(path)
        # A dylib's first otool entry is its own install name.
        if path.suffix == ".dylib":
            refs = refs[1:]
        for ref in refs:
            if system(ref):
                continue
            if ref.startswith("@loader_path/"):
                source = (path.parent / ref[len("@loader_path/"):]).resolve()
            elif ref.startswith("@executable_path/"):
                source = (executables[0].parent / ref[len("@executable_path/"):]).resolve()
            elif ref.startswith("@rpath/"):
                source = (frameworks / ref[len("@rpath/"):]).resolve()
            elif ref.startswith("/"):
                source = Path(ref).resolve()
            else:
                raise RuntimeError(f"Unsupported dependency {ref} in {path}")
            if not source.is_file():
                raise RuntimeError(f"Missing dependency {ref} in {path}")
            missing = set(required) - architectures(source)
            if missing:
                raise RuntimeError(f"{source} lacks required architectures: {', '.join(sorted(missing))}")
            for arch, target in required.items():
                library_minimum = minimum_os(source, arch)
                if library_minimum > target:
                    format_version = lambda v: ".".join(str(n) for n in v)
                    print(
                        f"warning: {source} ({arch}) requires macOS {format_version(library_minimum)}, "
                        f"but the executable targets {format_version(target)}",
                        file=sys.stderr,
                    )
            name = Path(ref).name
            dest = frameworks / name
            if args.verify:
                if source.parent != frameworks.resolve():
                    raise RuntimeError(f"External dependency {ref} in {path}")
                queue.append((source, required))
                continue
            prior = sources.get(name)
            if prior and prior != source and source != dest.resolve():
                raise RuntimeError(f"Conflicting libraries named {name}: {prior} and {source}")
            if source != dest.resolve():
                if name not in sources:
                    shutil.copy2(source, dest)
                    dest.chmod(dest.stat().st_mode | 0o200)
                sources[name] = source
            replacement = ("@loader_path/" if path.parent == frameworks else "@executable_path/../Frameworks/") + name
            if ref != replacement:
                subprocess.check_call(["install_name_tool", "-change", ref, replacement, str(path)])
            queue.append((dest, required))
        if not args.verify and path.parent == frameworks:
            subprocess.check_call(["install_name_tool", "-id", "@rpath/" + path.name, str(path)])
    print(f"{'Verified' if args.verify else 'Bundled'} dependencies for {', '.join(str(p) for p in executables)}")
    for path in sorted(frameworks.glob("*.dylib")):
        print(f"  {path.name}: {', '.join(sorted(architectures(path)))}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        print(f"Dependency packaging failed: {error}", file=sys.stderr)
        sys.exit(1)
