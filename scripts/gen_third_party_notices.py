#!/usr/bin/env python3
"""Generate THIRD_PARTY_NOTICES.md from Cargo metadata and crate license files.

Usage: python scripts/gen_third_party_notices.py

Reads the locked dependency graph (`cargo metadata --locked`), collects the
license metadata and license texts shipped in each crate archive, deduplicates
identical texts and writes a deterministic notice file for binary releases.
Python's standard library only.
"""

from __future__ import annotations

import hashlib
import json
import re
import subprocess
import sys
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "THIRD_PARTY_NOTICES.md"

LICENSE_PREFIXES = ("license", "licence", "copying", "notice")
SPDX_TOKENS = {
    "MIT": "MIT",
    "Apache-2.0": "Apache-2.0",
    "BSD-2-Clause": "BSD-2-Clause",
    "BSD-3-Clause": "BSD-3-Clause",
    "ISC": "ISC",
    "Zlib": "Zlib",
    "BSL-1.0": "BSL-1.0",
    "Unicode-3.0": "Unicode-3.0",
    "Unlicense": "Unlicense",
    "MPL-2.0": "MPL-2.0",
    "LGPL-2.1-or-later": "LGPL-2.1-or-later",
}


def main() -> int:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1"], cwd=ROOT
    )
    metadata = json.loads(raw)
    packages = sorted(
        (p for p in metadata["packages"] if p.get("source")),
        key=lambda p: (p["name"].lower(), p["name"], p["version"]),
    )

    blob_texts: dict[str, bytes] = {}
    blob_names: dict[str, set[str]] = defaultdict(set)
    package_files: dict[tuple[str, str], list[tuple[str, str]]] = {}
    fallback_blobs: dict[str, str] = {}

    def read_license_files(directory: Path) -> list[tuple[str, str]]:
        found = []
        if not directory.is_dir():
            return found
        for entry in sorted(directory.iterdir()):
            if entry.is_file() and entry.name.lower().startswith(LICENSE_PREFIXES):
                data = entry.read_bytes()
                digest = hashlib.sha256(data).hexdigest()
                blob_texts.setdefault(digest, data)
                blob_names[digest].add(entry.name)
                found.append((entry.name, digest))
        return found

    for package in packages:
        key = (package["name"], package["version"])
        directory = Path(package["manifest_path"]).parent
        files = read_license_files(directory)
        package_files[key] = files
        for name, digest in files:
            lower = name.lower()
            if "mit" in lower:
                fallback_blobs.setdefault("MIT", digest)
            if "apache" in lower:
                fallback_blobs.setdefault("Apache-2.0", digest)
            if "bsd" in lower:
                for token in ("BSD-2-Clause", "BSD-3-Clause"):
                    if token.lower().split("-")[1] in lower:
                        fallback_blobs.setdefault(token, digest)

    # Some crates declare an SPDX license without shipping its text in the
    # archive. Link a standard text from another crate carrying that license.
    for package in packages:
        key = (package["name"], package["version"])
        if package_files[key]:
            continue
        expression = package.get("license") or ""
        tokens = [t.strip() for t in re.split(r"\s+(?:OR|AND|WITH)\s+", expression)]
        fallback = []
        for token in tokens:
            mapped = SPDX_TOKENS.get(token)
            if mapped and mapped in fallback_blobs:
                digest = fallback_blobs[mapped]
                fallback.append((f"standard-{mapped}.txt", digest))
        package_files[key] = fallback

    blobs = sorted(blob_texts.items(), key=lambda item: item[0])
    blob_ids = {digest: f"L{index:03d}" for index, (digest, _) in enumerate(blobs, 1)}

    lines: list[str] = []
    lines.append("# Sorter — сторонние компоненты и лицензии")
    lines.append("")
    lines.append(
        "Этот файл сгенерирован из `Cargo.lock` командой "
        "`python scripts/gen_third_party_notices.py`. Он входит в бинарные "
        "дистрибутивы Sorter вместе с `LICENSE` (GPL-3.0-only)."
    )
    lines.append("")
    lines.append(
        "Sorter распространяется под **GPL-3.0-only**. Сторонние крейты "
        "распространяются на условиях, указанных в их метаданных; ниже "
        "перечислены пакеты, их лицензии и ссылки на тексты лицензий."
    )
    lines.append("")
    lines.append("## Пакеты")
    lines.append("")
    for package in packages:
        key = (package["name"], package["version"])
        license_text = package.get("license") or "UNKNOWN"
        lines.append(f"### {package['name']} {package['version']}")
        lines.append("")
        lines.append(f"- Лицензия: `{license_text}`")
        authors = package.get("authors") or []
        if authors:
            lines.append(f"- Авторы: {', '.join(authors)}")
        repository = package.get("repository")
        if repository:
            lines.append(f"- Репозиторий: {repository}")
        source = package.get("source") or ""
        lines.append(f"- Источник: {source}")
        files = package_files.get(key, [])
        if files:
            refs = []
            for name, digest in files:
                refs.append(f"{blob_ids[digest]} (`{name}`)")
            lines.append(f"- Тексты лицензий: {', '.join(refs)}")
        else:
            lines.append("- Тексты лицензий: см. SPDX-идентификатор и репозиторий")
        lines.append("")

    lines.append("## Тексты лицензий")
    lines.append("")
    for digest, data in blobs:
        names = ", ".join(sorted(blob_names.get(digest, set())))
        lines.append(f"### {blob_ids[digest]}" + (f" — {names}" if names else ""))
        lines.append("")
        lines.append("~~~~text")
        text = data.decode("utf-8", errors="replace").replace("\r\n", "\n").replace("\r", "\n")
        lines.append(text.rstrip("\n"))
        lines.append("~~~~")
        lines.append("")

    lines.append("## Sorter")
    lines.append("")
    lines.append(
        "Sorter — GPL-3.0-only, полный текст в `LICENSE`. Исходный код: "
        "https://github.com/MrKruizer/File_Sorter"
    )
    lines.append("")

    OUT.write_text("\n".join(lines), encoding="utf-8", newline="\n")
    print(f"wrote {OUT} ({OUT.stat().st_size} bytes, {len(packages)} packages, {len(blobs)} texts)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
