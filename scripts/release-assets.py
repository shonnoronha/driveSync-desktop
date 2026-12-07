#!/usr/bin/env python3
"""Collects the Linux packages of a release build for upload, and writes the updater's feed.

Usage: scripts/release-assets.py <bundle dir> <out dir> <tag, e.g. v0.2.0> <owner/repo>

Copies the AppImage, deb and rpm to <out dir> under names without spaces, writes SHA256SUMS, and writes
latest.json: what installed copies of Drive Sync read (from the latest published release) to find an update.
Every package must have its updater signature (<package>.sig, made when TAURI_SIGNING_PRIVATE_KEY is set);
without them there is no latest.json and the script fails, so a release can't ship unsigned updates.
"""

import datetime
import hashlib
import json
import pathlib
import shutil
import sys


def main() -> int:
    if len(sys.argv) != 5:
        print(__doc__, file=sys.stderr)
        return 2
    bundle, out, tag, repo = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), sys.argv[3], sys.argv[4]
    version = tag.removeprefix("v")
    out.mkdir(parents=True, exist_ok=True)

    # (updater installer name, file suffix, name on the release)
    kinds = [
        ("appimage", ".AppImage", f"drive-sync_{version}_amd64.AppImage"),
        ("deb", ".deb", f"drive-sync_{version}_amd64.deb"),
        ("rpm", ".rpm", f"drive-sync-{version}-1.x86_64.rpm"),
    ]
    platforms = {}
    sums = []
    for installer, suffix, name in kinds:
        found = [p for p in bundle.rglob(f"*{suffix}") if p.is_file() and version in p.name]
        if len(found) != 1:
            print(f"expected one {suffix} for version {version}, found {len(found)}", file=sys.stderr)
            return 1
        package = found[0]
        signature = package.with_name(package.name + ".sig")
        if not signature.is_file():
            print(f"{package.name} has no updater signature ({signature.name})", file=sys.stderr)
            return 1
        shutil.copyfile(package, out / name)
        sums.append(f"{hashlib.sha256((out / name).read_bytes()).hexdigest()}  {name}")
        platforms[f"linux-x86_64-{installer}"] = {
            "signature": signature.read_text().strip(),
            "url": f"https://github.com/{repo}/releases/download/{tag}/{name}",
        }
    # Copies that can't tell how they were installed get the AppImage.
    platforms["linux-x86_64"] = platforms["linux-x86_64-appimage"]

    feed = {
        "version": version,
        "notes": f"https://github.com/{repo}/releases/tag/{tag}",
        "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platforms": platforms,
    }
    (out / "latest.json").write_text(json.dumps(feed, indent=2) + "\n")
    (out / "SHA256SUMS").write_text("\n".join(sums) + "\n")
    print(f"{len(kinds)} packages, latest.json and SHA256SUMS in {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
