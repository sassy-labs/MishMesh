#!/usr/bin/env python3
"""Fetches the app's icons for Windows and Linux from Lucide (ISC licence).

On macOS the app asks for SF Symbols by name (`QIcon::fromTheme("plus")`). Other platforms have
no SF Symbols, so each symbol the app uses gets a Lucide icon saved under the symbol's own name in
frontend-qt/resources/icons, and `inspectorstyle::symbol` falls back to it, tinted to the palette.

Run it again after using a new symbol: add the symbol to SYMBOLS, then
    python3 scripts/fetch-icons.py
"""

import pathlib
import re
import urllib.request

LUCIDE_VERSION = "0.469.0"
BASE = f"https://unpkg.com/lucide-static@{LUCIDE_VERSION}/icons"
OUT = pathlib.Path(__file__).resolve().parent.parent / "frontend-qt" / "resources" / "icons"

# SF Symbol -> Lucide icon. A trailing "+fill" fills the icon's shapes (SF Symbols' ".fill").
SYMBOLS = {
    "arrow.down.right.and.arrow.up.left": "minimize-2",
    "arrow.right.circle": "circle-arrow-right",
    "arrow.triangle.merge": "merge",
    "arrow.up.square": "square-arrow-up",
    "arrowtriangle.left.fill": "play+fill+flip",
    "arrowtriangle.right.fill": "play+fill",
    "atom": "atom",
    "backward.end.fill": "skip-back+fill",
    "camera": "camera",
    "chevron.down": "chevron-down",
    "chevron.left": "chevron-left",
    "chevron.right": "chevron-right",
    "circle.circle": "circle-dot",
    "circle.dashed": "circle-dashed",
    "circle.dashed.inset.filled": "circle-dashed",
    "circle.lefthalf.filled": "contrast",
    "cube": "box",
    "cube.transparent": "axis-3d",
    "cursorarrow.rays": "mouse-pointer-click",
    "doc.on.doc": "copy",
    "doc.text": "file-text",
    "drop": "droplet",
    "ellipsis.circle": "circle-ellipsis",
    "eraser": "eraser",
    "exclamationmark.triangle.fill": "triangle-alert",
    "eye": "eye",
    "eye.fill": "eye+fill",
    "figure.stand": "person-standing",
    "film": "film",
    "forward.end.fill": "skip-forward+fill",
    "globe": "globe",
    "hand.raised": "hand",
    "lightbulb": "lightbulb",
    "line.3.horizontal.decrease": "list-filter",
    "line.3.horizontal.decrease.circle": "filter",
    "link": "link",
    "minus.circle": "circle-minus",
    "move.3d": "move-3d",
    "paintbrush.pointed": "paintbrush",
    "pause.fill": "pause+fill",
    "pencil.circle": "pencil",
    "pencil.circle.fill": "pencil+fill",
    "photo": "image",
    "photo.on.rectangle": "images",
    "play.fill": "play+fill",
    "plus": "plus",
    "rectangle": "rectangle-horizontal",
    "rectangle.bottomthird.inset.filled": "panel-bottom",
    "rectangle.dashed": "square-dashed",
    "rectangle.compress.vertical": "fold-vertical",
    "rectangle.roundedtop": "squircle",
    "rectangle.split.2x1": "columns-2",
    "rectangle.split.2x2": "grid-2x2",
    "rotate.3d": "rotate-3d",
    "scale.3d": "scale-3d",
    "scalemass": "weight",
    "scissors": "scissors",
    "shippingbox": "package",
    "sidebar.left": "panel-left",
    "sidebar.right": "panel-right",
    "smallcircle.filled.circle": "circle-dot",
    "square.dashed": "square-dashed",
    "square.dashed.inset.filled": "square-square",
    "square.grid.2x2": "layout-grid",
    "square.grid.3x3": "grid-3x3",
    "square.on.circle": "shapes",
    "square.split.diagonal": "square-slash",
    "square.stack.3d.up": "layers",
    "swatchpalette": "palette",
    "trash": "trash-2",
    "triangle": "triangle",
    "viewfinder": "scan",
    "xmark.circle.fill": "circle-x",
}

# Symbols with a letter in a rounded square (the Python console's completion kinds).
LETTERS = {
    "c.square": "C",
    "f.square": "F",
    "k.square": "K",
    "m.square": "M",
    "p.square": "P",
    "v.square": "V",
    "questionmark.square": "?",
}

LETTER_SVG = """<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">
  <rect x="3" y="3" width="18" height="18" rx="4"/>
  <text x="12" y="16.5" text-anchor="middle" font-family="sans-serif" font-size="12" font-weight="bold" fill="currentColor" stroke="none">{letter}</text>
</svg>
"""


def lucide(name: str) -> str:
    with urllib.request.urlopen(f"{BASE}/{name}.svg") as response:
        return response.read().decode()


def adapt(svg: str, fill: bool, flip: bool) -> str:
    # Thinner strokes, nearer SF Symbols' regular weight at toolbar sizes.
    svg = svg.replace('stroke-width="2"', 'stroke-width="1.75"')
    # Drop Lucide's CSS class: Qt's SVG renderer ignores it.
    svg = re.sub(r'\s*class="[^"]*"', "", svg)
    if fill:
        svg = svg.replace('fill="none"', 'fill="currentColor"', 1)
    if flip:
        svg = re.sub(r"(<svg[^>]*>)", r'\1\n  <g transform="translate(24 0) scale(-1 1)">', svg, count=1)
        svg = svg.replace("</svg>", "  </g>\n</svg>")
    return svg


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for symbol, spec in SYMBOLS.items():
        name, *flags = spec.split("+")
        svg = adapt(lucide(name), "fill" in flags, "flip" in flags)
        (OUT / f"{symbol}.svg").write_text(svg)
        print(f"{symbol:40} <- {spec}")
    for symbol, letter in LETTERS.items():
        (OUT / f"{symbol}.svg").write_text(LETTER_SVG.format(letter=letter))
    (OUT / "LICENSE").write_text(lucide_license())


def lucide_license() -> str:
    with urllib.request.urlopen(f"https://unpkg.com/lucide-static@{LUCIDE_VERSION}/LICENSE") as response:
        return (
            f"The SVG icons in this directory (except the letter squares) are from Lucide {LUCIDE_VERSION}\n"
            "(https://lucide.dev), renamed after the SF Symbols they stand in for.\n\n" + response.read().decode()
        )


if __name__ == "__main__":
    main()
