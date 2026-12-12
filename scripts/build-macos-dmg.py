#!/usr/bin/env python3
"""Package a built DataNexa.app with the same DMG layout locally and in CI."""

import argparse
import struct
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from dmgbuild import build_dmg


ASSETS = Path(__file__).resolve().parents[1] / "src-tauri"
WIDTH, HEIGHT = 660, 400


def make_background(directory: Path) -> Path:
    source = ASSETS / "dmg-background.png"
    # The PNG IHDR stores the native pixel dimensions before any DPI metadata.
    with source.open("rb") as image:
        header = image.read(24)
    if len(header) != 24 or header[:16] != b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR":
        raise ValueError(f"{source.name} must be a PNG")
    if struct.unpack(">II", header[16:]) != (WIDTH * 2, HEIGHT * 2):
        raise ValueError(f"{source.name} must be {WIDTH * 2} × {HEIGHT * 2} pixels")

    one = directory / "background-1x.png"
    two = directory / "background-2x.png"
    retina = directory / "background.tiff"
    subprocess.run(
        ["sips", "-z", str(HEIGHT), str(WIDTH), "-s", "dpiWidth", "72",
         "-s", "dpiHeight", "72", source, "--out", one],
        check=True,
    )
    subprocess.run(
        ["sips", "-s", "dpiWidth", "144", "-s", "dpiHeight", "144", source, "--out", two],
        check=True,
    )
    subprocess.run(["tiffutil", "-cathidpicheck", one, two, "-out", retina], check=True)
    return retina


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path, help="path to the built DataNexa.app")
    parser.add_argument("output", type=Path, help="path to the output .dmg")
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("DMG packaging requires macOS")
    app = args.app.resolve()
    if app.name != "DataNexa.app" or not (app / "Contents/Info.plist").is_file():
        parser.error(f"not a built DataNexa.app: {app}")
    output = args.output.resolve()
    if output.suffix.lower() != ".dmg":
        parser.error("output must end in .dmg")
    output.parent.mkdir(parents=True, exist_ok=True)

    with TemporaryDirectory(prefix="datanexa-dmg-", dir=output.parent) as scratch:
        directory = Path(scratch)
        artifact = directory / output.name
        background = make_background(directory)
        build_dmg(
            str(artifact),
            "DataNexa",
            settings={
                "format": "UDZO",
                "files": [str(app)],
                "symlinks": {"Applications": "/Applications"},
                # Leave the signed app's FinderInfo untouched. Finder normally
                # hides .app extensions unless the user chooses to show them.
                "icon": str(ASSETS / "dmg-volume.icns"),
                "background": str(background),
                # Reserve 32 pt for the Finder title bar above the background.
                "window_rect": ((100, 100), (WIDTH, HEIGHT + 32)),
                "default_view": "icon-view",
                "arrange_by": None,
                "grid_spacing": 80,
                "icon_size": 96,
                "text_size": 13,
                "label_pos": "bottom",
                "icon_locations": {app.name: (180, 196), "Applications": (480, 196)},
            },
        )
        artifact.replace(output)
    print(output)


if __name__ == "__main__":
    main()
