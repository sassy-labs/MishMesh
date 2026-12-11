# 0009 — Qt frontend toolchain: Qt 6 Widgets from vcpkg

- Status: Accepted
- Date: 2026-10-26

## Context

C++ dependencies come from vcpkg, and that includes Qt. Installing Qt system-wide (official installer,
aqtinstall, Homebrew) ties the build to whatever happens to be on the machine. Python Qt widgets
(PySide6) are wanted later. PySide6 has to be ABI-identical to the Qt build the application uses: two
Qt copies in one process crash, and PySide doesn't promise compatibility across Qt minor versions.

## Decision

- **Qt 6 Widgets**, minimum Qt **6.8**, C++20, CMake ≥ 3.25, Ninja, `CMakePresets.json`.
- **vcpkg in manifest mode is the only Qt provider.** `qtbase` is a plain manifest dependency, with no
  system or external Qt path. A `builtin-baseline` pins the exact Qt version for every developer and CI.
- **Qt is built as shared libraries.** vcpkg's default macOS and Linux triplets are static, so
  `frontend-qt/CMakeLists.txt` selects the `*-osx-dynamic` / `*-linux-dynamic` community triplets
  for both target and host, which stops vcpkg building Qt twice. Windows triplets are dynamic by
  default. Shared Qt keeps LGPL relinking simple and is required for PySide6.
- **vcpkg binary caching** (on by default locally, shared cache for CI later) makes the long first Qt
  build a one-time cost per Qt version and triplet.
- We don't request `qtbase`'s `opengl` feature and never use Qt's OpenGL APIs; the viewport uses
  wgpu. (vcpkg's `qtbase` port still turns `opengl` on for `gui` on macOS and pulls in system GL
  headers elsewhere. That's internal to Qt and harmless.)
- **The core is built by CMake through Corrosion** (FetchContent, pinned tag).

## Alternatives considered

- **System Qt** (official installer, aqtinstall, Homebrew): quick to set up and matches PySide6 wheels,
  but the Qt version depends on the machine and lives outside the manifest. Rejected.
- **Supporting both providers** (the first draft of this ADR): two configurations to maintain and test,
  and an easy way to end up mixing two Qts by accident. Rejected.

## Consequences

- Reproducible builds: the same Qt everywhere, pinned by the baseline.
- The first configure builds `qtbase` from source (tens of minutes). After that it comes from the
  binary cache.
- **PySide6 (UI extensions, [ADR-0008](0008-python-and-pyside6-extensions.md)) is built from source
  against our vcpkg Qt.** The official wheels bundle their own Qt and can't be mixed in. vcpkg has no
  PySide6 port, so at the Python milestone (M6) this becomes an overlay port or a separate build step
  for shiboken6 and PySide6 (needs libclang). We ship our own Qt and our own PySide6, as Maya, Houdini
  and Nuke do.
- Qt is LGPL for open-source use: dynamic linking and relinkability obligations depend on the project
  licence (MIT since 2026-12-10, so linking Qt dynamically is what's needed).
