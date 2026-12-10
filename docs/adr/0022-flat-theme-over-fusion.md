# 0022 — A flat theme of our own over Qt's Fusion style

- Status: Accepted
- Date: 2026-10-30

## Context

The window used Qt's macOS style, which draws AppKit's controls as they were before Liquid
Glass: bezelled pop-up buttons, gradient segmented controls, menu-style combo box popups. Next to
current apps, including desktop apps built on web technology (Claude, VS Code, Linear, Figma),
it looks dated. Its combo box popups also ignore a list's icon size, so the inspector's preview
menus clipped their previews.

Qt can't draw Liquid Glass: it has no access to AppKit's materials for widgets it draws itself.
What those web-built apps share is easier to get: flat surfaces, hairline borders, 6–8 px
corners, soft hover fills, quiet greys and one accent colour.

## Decision

1. **Fusion plus our palette and one stylesheet** (`src/Theme.*`). Fusion is plain, so it
   draws the stylesheet faithfully; the palette and stylesheet come from one set of colour
   tokens per appearance, warm neutral greys in the manner of Claude's app.
2. **The system's accent colour and light or dark appearance**, followed as they change. The
   menu bar and title bar stay native, with the toolbar in the title bar's row as before.
3. **Popups are rounded lists**: menus and combo box popups draw their own rounded background
   on a transparent window, and combo boxes drop down a list below themselves, whose rows
   follow the stylesheet's item rules and icon sizes.
4. **Rows keep their icons' colours when selected**, on a soft tint of the accent in lists and
   the solid accent in popups.
5. **Panels' text is a size down** from the window's (12 pt on macOS), as dense as an editor's
   sidebars usually are.

## Alternatives considered

- **Keep the macOS style and patch it** with per-widget stylesheets: what we had. Each control
  that a stylesheet touches falls back to a generic look anyway, so the window mixes two styles.
- **Qt Quick Controls or a web frontend** for the panels: closest to those apps, but it rewrites
  every panel, and ADR-0001's Qt Widgets frontend and ADR-0008's PySide6 extensions go with it.
- **A QStyle subclass** drawing every control in C++: the most control, but much more code than
  a stylesheet for the same look.

## Consequences

- The app looks the same on every platform, which suits a later Windows or Linux build.
- Controls no longer take macOS's small size (`WA_MacSmallSize` has no effect under Fusion); the
  stylesheet sets sizes instead.
- Native details go: menus don't get macOS's blur or type-to-select, and focus rings are the
  stylesheet's.
- Stylesheet images can't be SVG in this Qt build (no Qt SVG), so the theme paints its few glyphs
  into PNGs when it starts.

## Updates, 2026-12-10

- Decision 2: the accent colour was read only at launch. On macOS it is now followed while the app runs (NSSystemColorsDidChangeNotification); on Windows and Linux it is still read at launch.
- The consequence that stylesheet images can't be SVG no longer holds: Qt Svg is a dependency since ADR-0039. The theme still paints its glyphs to PNGs, by choice.
