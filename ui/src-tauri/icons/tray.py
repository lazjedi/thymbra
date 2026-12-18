"""Writes the tray icons' sources: tray.svg, tray-red.svg, tray-yellow.svg
and tray-green.svg (docs/spec/ui.md, Tray), next to this file.

The tray icon is the app icon (icon.svg) without its margin, so the mark
fills the tray's square; a state adds a dot at the bottom right, cut out of
the icon by a transparent ring so that it reads on any taskbar. See
README.md for turning them into the PNGs the app embeds.

    python tray.py
"""

import pathlib
import re

HERE = pathlib.Path(__file__).parent

# Brighter than the theme's tokens: a dot of a few pixels must read on light
# and dark taskbars alike.
DOTS = {"red": "#DC362E", "yellow": "#F5B400", "green": "#2E9E44"}

# The dot and the ring around it, in icon.svg's coordinates.
CX = CY = 790
R = 150
RING = 50


def main() -> None:
    icon = (HERE / "icon.svg").read_text(encoding="utf-8")
    body = re.search(r"<svg[^>]*>\n(.*)</svg>", icon, re.S)
    assert body, "icon.svg has no <svg> element"
    mark = body.group(1).strip()
    for name, color in [("", None), *DOTS.items()]:
        if color is None:
            inner = mark
        else:
            inner = (
                '<mask id="cut"><rect x="0" y="0" width="1024" height="1024" fill="white"/>'
                f'<circle cx="{CX}" cy="{CY}" r="{R + RING}" fill="black"/></mask>\n'
                f'<g mask="url(#cut)">\n{mark}\n</g>\n'
                f'<circle cx="{CX}" cy="{CY}" r="{R}" fill="{color}"/>'
            )
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="72 72 880 880">\n'
            f"{inner}\n</svg>\n"
        )
        out = HERE / (f"tray-{name}.svg" if name else "tray.svg")
        out.write_text(svg, encoding="utf-8", newline="\n")
        print(out.name)


if __name__ == "__main__":
    main()
