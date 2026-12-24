#!/usr/bin/env python3
"""Print a hash of the [profile.*] sections of Cargo.toml.

The rust-cache key includes the profile because it changes the flags of dependency builds,
while the workspace version must not bust the cache: release PRs bump version/rust-version
in Cargo.toml and would otherwise rebuild every dependency.
"""

import hashlib
import re
from pathlib import Path

# Top-level section header: `[name]` or `[[name]]`, optionally followed by a comment.
SECTION = re.compile(r"^\[(?:\[[^\[\]]*\]|[^\[\]]*)\]\s*(?:#.*)?$")


def profile_sections(text: str) -> str:
    """Return the raw text of all `[profile.*]` sections, up to the next top-level header."""
    kept: list[str] = []
    in_profile = False
    # splitlines() normalizes CRLF/LF, so the hash is the same on Windows and Linux.
    for line in text.splitlines():
        if SECTION.match(line):
            in_profile = line.startswith("[profile.")
        if in_profile:
            kept.append(line)
    return "\n".join(kept)


def main() -> None:
    root = Path(__file__).resolve().parents[2]
    text = (root / "Cargo.toml").read_text(encoding="utf-8")
    digest = hashlib.sha256(profile_sections(text).encode("utf-8")).hexdigest()
    print(digest[:16])


if __name__ == "__main__":
    main()
