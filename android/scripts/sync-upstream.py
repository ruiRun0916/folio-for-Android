#!/usr/bin/env python3
"""Upstream synchronization, versioning, compatibility audit, and release-notes helper for Folio for Android.

Upstream project: https://github.com/proclus381/folio
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
UPSTREAM_FILE = ROOT / "android" / "UPSTREAM.json"
DESKTOP_RELEASES = ROOT / "desktop" / "releases"
VERSION_RE = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z]+(?:\.[0-9A-Za-z]+)*))?$"
)


def parse_version_key(version: str):
    m = VERSION_RE.fullmatch(version.strip())
    if not m:
        raise ValueError(f"Invalid semver: {version!r}")
    major, minor, patch, pre = m.groups()
    pre_parts = (
        [(0, int(p), "") if p.isdigit() else (1, 0, p) for p in pre.split(".")]
        if pre
        else []
    )
    return (int(major), int(minor), int(patch), pre is None, pre_parts)


def compute_version_code(version: str, revision: int) -> int:
    m = VERSION_RE.fullmatch(version.strip())
    if not m:
        return max(1, revision)
    major, minor, patch, _ = m.groups()
    return int(major) * 1_000_000 + int(minor) * 10_000 + int(patch) * 100 + max(1, revision)


def format_android_version(version: str, revision: int) -> str:
    return version if revision <= 1 else f"{version}-r{revision}"


def detect_upstream_version(fallback: str = "1.0.0") -> str:
    candidates: list[str] = []
    if DESKTOP_RELEASES.is_dir():
        for md in DESKTOP_RELEASES.glob("*.md"):
            if VERSION_RE.fullmatch(md.stem):
                candidates.append(md.stem)
    if not candidates:
        return fallback
    return max(candidates, key=parse_version_key)


def load_metadata() -> dict:
    if UPSTREAM_FILE.exists():
        return json.loads(UPSTREAM_FILE.read_text("utf-8"))
    return {
        "upstream_repo": "proclus381/folio",
        "upstream_branch": "main",
        "upstream_commit": "",
        "upstream_version": detect_upstream_version(),
        "android_revision": 1,
    }


def save_metadata(data: dict) -> None:
    UPSTREAM_FILE.parent.mkdir(parents=True, exist_ok=True)
    UPSTREAM_FILE.write_text(json.dumps(data, indent=2) + "\n", "utf-8")


def write_github_output(values: dict[str, str]) -> None:
    out_path = os.environ.get("GITHUB_OUTPUT")
    if not out_path:
        return
    with open(out_path, "a", encoding="utf-8") as f:
        for k, v in values.items():
            f.write(f"{k}={v}\n")


def cmd_version_info(_args) -> int:
    meta = load_metadata()
    uv = meta.get("upstream_version") or detect_upstream_version()
    rev = int(meta.get("android_revision", 1))
    version_name = format_android_version(uv, rev)
    version_code = compute_version_code(uv, rev)
    tag = f"android-v{version_name}"
    info = {
        "upstream_version": uv,
        "android_revision": str(rev),
        "version_name": version_name,
        "version_code": str(version_code),
        "tag": tag,
        "upstream_commit": str(meta.get("upstream_commit", "")),
    }
    print(json.dumps(info, indent=2))
    write_github_output(info)
    return 0


def cmd_update_metadata(args) -> int:
    meta = load_metadata()
    prev_commit = str(meta.get("upstream_commit", ""))
    prev_version = str(meta.get("upstream_version", "1.0.0"))
    prev_rev = int(meta.get("android_revision", 1))

    new_commit = args.commit.strip()
    detected_version = detect_upstream_version(fallback=prev_version)

    changed = False
    if parse_version_key(detected_version) > parse_version_key(prev_version):
        meta["upstream_version"] = detected_version
        meta["android_revision"] = 1
        changed = True
    elif new_commit and new_commit != prev_commit:
        meta["android_revision"] = prev_rev + 1
        changed = True

    if new_commit and new_commit != prev_commit:
        meta["upstream_commit"] = new_commit
        changed = True

    if changed or not UPSTREAM_FILE.exists():
        save_metadata(meta)

    version_name = format_android_version(meta["upstream_version"], int(meta["android_revision"]))
    version_code = compute_version_code(meta["upstream_version"], int(meta["android_revision"]))
    tag = f"android-v{version_name}"

    result = {
        "changed": "true" if changed else "false",
        "prev_commit": prev_commit,
        "upstream_commit": meta["upstream_commit"],
        "upstream_version": meta["upstream_version"],
        "android_revision": str(meta["android_revision"]),
        "version_name": version_name,
        "version_code": str(version_code),
        "tag": tag,
    }
    print(json.dumps(result, indent=2))
    write_github_output(result)
    return 0


def cmd_verify_compat(_args) -> int:
    """Verify upstream Folio still exposes the HTML/JS hooks required by the Android Rust bridge."""
    checks: list[tuple[str, list[str]]] = [
        ("index.html", ['<script type="importmap">', 'src="js/main.js"', 'id="stage"']),
        (
            "js/main.js",
            [
                "window.folio",
                "lastRenderT",
                "saveNow(",
                "addFiles(",
                "takeFiles(",
                "queueImport(",
                "addFolder(",
                "pickFolder(",
                "giveFile(",
                "openBookById(",
            ],
        ),
        ("js/ui.js", ["escape(", "toast("]),
        ("js/reader.js", ["close(", "setTool(", "dropPicked(", "endSearch("]),
        ("js/store.js", ["listBooks", "countMarks"]),
        ("js/catalogue.js", ["forget"]),
    ]

    failures: list[str] = []
    for rel_path, tokens in checks:
        p = ROOT / rel_path
        if not p.exists():
            failures.append(f"Missing required upstream file: {rel_path}")
            continue
        text = p.read_text("utf-8", errors="replace")
        for token in tokens:
            if token not in text:
                failures.append(f"Missing expected symbol/hook {token!r} in {rel_path}")

    if failures:
        print("Upstream compatibility check FAILED:", file=sys.stderr)
        for item in failures:
            print(f"  - {item}", file=sys.stderr)
        return 1

    print("Upstream compatibility check PASSED (all required Folio hooks verified).")
    return 0


def git_log_between(old_commit: str, new_commit: str) -> list[str]:
    if not old_commit or not new_commit or old_commit == new_commit:
        return []
    try:
        out = subprocess.check_output(
            ["git", "log", "--oneline", "--no-merges", f"{old_commit}..{new_commit}"],
            cwd=ROOT,
            text=True,
            stderr=subprocess.DEVNULL,
        )
        return [line.strip() for line in out.splitlines() if line.strip()][:30]
    except subprocess.CalledProcessError:
        return []


def cmd_release_notes(args) -> int:
    meta = load_metadata()
    uv = meta["upstream_version"]
    rev = int(meta["android_revision"])
    version_name = format_android_version(uv, rev)
    tag = args.tag or f"android-v{version_name}"
    repo = args.repo or os.environ.get("GITHUB_REPOSITORY", "ruiRun0916/folio-for-Android")
    commit = meta.get("upstream_commit", "")
    short_commit = commit[:7] if commit else "unknown"

    lines: list[str] = [
        f"# Folio for Android {version_name}",
        "",
        f"Lightweight Rust-powered Android port synced with upstream [`proclus381/folio`](https://github.com/proclus381/folio) (`v{uv}`, commit `{short_commit}`).",
        "",
    ]

    upstream_notes = DESKTOP_RELEASES / f"{uv}.md"
    if upstream_notes.exists():
        raw = upstream_notes.read_text("utf-8").replace("<!-- download -->", "").strip()
        if raw:
            lines.extend(["## Upstream Release Notes", "", raw, ""])

    if args.prev_commit and commit:
        commits = git_log_between(args.prev_commit, commit)
        if commits:
            lines.extend(["## Synced Upstream Changes", ""])
            for c in commits:
                lines.append(f"- `{c}`")
            lines.append("")

    dl_base = f"https://github.com/{repo}/releases/download/{tag}"
    lines.extend(
        [
            "## Download APK",
            "",
            "| Device Architecture | APK |",
            "| --- | --- |",
            f"| Modern Android phones & tablets (64-bit ARM, recommended) | [Folio-{version_name}-android-arm64-v8a.apk]({dl_base}/Folio-{version_name}-android-arm64-v8a.apk) |",
            f"| Older 32-bit ARM Android devices | [Folio-{version_name}-android-armeabi-v7a.apk]({dl_base}/Folio-{version_name}-android-armeabi-v7a.apk) |",
            f"| x86_64 Android emulators / Chromebooks | [Folio-{version_name}-android-x86_64.apk]({dl_base}/Folio-{version_name}-android-x86_64.apk) |",
            f"| Universal (all ABIs) | [Folio-{version_name}-android-universal.apk]({dl_base}/Folio-{version_name}-android-universal.apk) |",
            "",
            f"Checksums: [SHA256SUMS.txt]({dl_base}/SHA256SUMS.txt)",
            "",
        ]
    )

    sys.stdout.write("\n".join(lines))
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Folio for Android upstream sync helper")
    sub = parser.add_subparsers(dest="cmd", required=True)

    sub.add_parser("version-info", help="Print current Android version info")

    p_upd = sub.add_parser("update-metadata", help="Update android/UPSTREAM.json after sync")
    p_upd.add_argument("--commit", required=True, help="Full upstream HEAD commit SHA")

    sub.add_parser("verify-compat", help="Verify upstream Folio hooks required by Android bridge")

    p_notes = sub.add_parser("release-notes", help="Generate Markdown release notes for Android release")
    p_notes.add_argument("--tag", default="", help="GitHub Release tag")
    p_notes.add_argument("--repo", default="", help="owner/repo")
    p_notes.add_argument("--prev-commit", default="", help="Previous upstream commit SHA")

    args = parser.parse_args()
    if args.cmd == "version-info":
        return cmd_version_info(args)
    if args.cmd == "update-metadata":
        return cmd_update_metadata(args)
    if args.cmd == "verify-compat":
        return cmd_verify_compat(args)
    if args.cmd == "release-notes":
        return cmd_release_notes(args)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
