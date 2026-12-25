#!/usr/bin/env python3
"""Build compact GitHub release notes for a single version from TESTERS.md."""

from pathlib import Path
import sys


def extract_section(notes_text: str, version: str) -> str:
    heading = f"## Что нового в {version}"
    lines = notes_text.splitlines()
    try:
        start = lines.index(heading) + 1
    except ValueError as err:
        raise SystemExit(f"Section {heading!r} not found in release notes.") from err

    body: list[str] = []
    for line in lines[start:]:
        if line.startswith("## "):
            break
        body.append(line)

    section = "\n".join(body).strip()
    if not section:
        raise SystemExit(f"Section {heading!r} is empty.")
    return section


def format_release_notes(tag: str, notes_text: str, repo: str = "asimfali/mcadr") -> str:
    version = tag.removeprefix("v")
    section = extract_section(notes_text, version)
    return (
        f"Установщик для Windows: `mcadr-{tag}-windows-x64.msi`. "
        f"Портативные архивы: `windows-x64.zip`, `windows7-x64.zip` (Windows 7), `linux-x64.tar.gz`.\n\n"
        f"<details>\n"
        f"<summary>Что нового в {version}</summary>\n\n"
        f"{section}\n\n"
        f"</details>\n\n"
        f"[Полная история версий и инструкция по запуску (TESTERS.md)]"
        f"(https://github.com/{repo}/blob/{tag}/TESTERS.md)\n"
    )


def main(argv: list[str]) -> int:
    if len(argv) != 3:
        sys.stderr.write("Usage: release-notes.py <tag> <TESTERS.md>\n")
        return 2
    tag, notes_path = argv[1], Path(argv[2])
    sys.stdout.write(format_release_notes(tag, notes_path.read_text(encoding="utf-8")))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
