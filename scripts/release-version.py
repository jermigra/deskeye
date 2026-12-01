#!/usr/bin/env python3
"""Read a stable package version and optionally verify its release tag."""

import argparse
from pathlib import Path
import re
import tomllib


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=Path("Cargo.toml"))
    parser.add_argument("--tag", help="Expected vX.Y.Z release tag")
    args = parser.parse_args()

    with args.manifest.open("rb") as manifest:
        version = tomllib.load(manifest)["package"]["version"]
    component = r"(0|[1-9][0-9]*)"
    if not isinstance(version, str) or not re.fullmatch(
        rf"{component}\.{component}\.{component}", version
    ):
        parser.error("release packages require an X.Y.Z version without leading zeroes")
    if args.tag is not None and args.tag != f"v{version}":
        parser.error(f"tag {args.tag!r} does not match Cargo.toml version v{version}")
    print(version)


if __name__ == "__main__":
    main()
