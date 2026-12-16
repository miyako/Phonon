#!/usr/bin/env python3
"""Write the third-party notices of the phonon-tts executable.

Collects every crate linked into the release targets (normal dependencies only, resolved for
macOS arm64/x86_64 and Windows x64) from `cargo metadata --locked`, with the license files each
crate ships, deduplicated by text. This is a deterministic inventory, not a legal audit: review
crates whose license files are missing and anything the license expression alone does not cover.

    python3 tooling/third_party_notices.py --root . [--check]
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-msvc")
LICENSE_PREFIXES = ("license", "licence", "copying", "notice", "copyright", "authors")


def linked_packages(cli):
    packages, linked = {}, set()
    for target in TARGETS:
        metadata = json.loads(subprocess.run(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
            cwd=cli, check=True, capture_output=True, text=True).stdout)
        packages.update({p["id"]: p for p in metadata["packages"]})
        nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
        stack = [metadata["resolve"]["root"]]
        while stack:
            node = nodes[stack.pop()]
            for dep in node["deps"]:
                if any(kind["kind"] is None for kind in dep["dep_kinds"]) and dep["pkg"] not in linked:
                    linked.add(dep["pkg"])
                    stack.append(dep["pkg"])
    return sorted((packages[i] for i in linked), key=lambda p: (p["name"], p["version"]))


def license_files(package):
    folder = Path(package["manifest_path"]).parent
    found = [p for p in folder.iterdir() if p.is_file() and p.name.lower().startswith(LICENSE_PREFIXES)]
    if package.get("license_file"):
        named = folder / package["license_file"]
        if named.is_file() and named not in found:
            found.append(named)
    return sorted(found, key=lambda p: p.name)


def render(cli):
    packages = linked_packages(cli)
    texts, owners, missing = {}, {}, []
    lines = ["Third-party notices for phonon-tts", "",
             "phonon-tts links the following crates. Their license texts follow, deduplicated.",
             "The Phonon model and voices are not part of the executable; see Licensing.md.", ""]
    for package in packages:
        lines.append(f"{package['name']} {package['version']}: {package.get('license') or 'see license file'}")
        files = license_files(package)
        if not files:
            missing.append(f"{package['name']} {package['version']}")
        for path in files:
            text = path.read_text(encoding="utf-8", errors="replace").strip()
            digest = hashlib.sha256(text.encode()).hexdigest()
            texts.setdefault(digest, text)
            owners.setdefault(digest, []).append(f"{package['name']} {package['version']} ({path.name})")
    if missing:
        lines += ["", "Crates without a bundled license file (license expression above applies):"]
        lines += ["  " + name for name in missing]
    for digest in sorted(texts, key=lambda d: owners[d][0]):
        lines += ["", "=" * 78, "Used by: " + ", ".join(owners[digest]), "=" * 78, "", texts[digest]]
    return "\n".join(lines) + "\n", len(packages)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--check", action="store_true", help="fail if the committed file is stale")
    args = parser.parse_args()
    root = args.root.resolve()
    config = json.loads((root / "template.json").read_text(encoding="utf-8"))
    output = root / "component" / config["repository"] / "Resources/licenses/THIRD-PARTY-NOTICES.txt"
    text, count = render(root / "cli")
    if args.check:
        if not output.is_file() or output.read_text(encoding="utf-8") != text:
            sys.exit("THIRD-PARTY-NOTICES.txt is stale; run tooling/third_party_notices.py")
        return
    output.write_text(text, encoding="utf-8")
    print(f"{count} crates -> {output.relative_to(root)}")


if __name__ == "__main__":
    main()
