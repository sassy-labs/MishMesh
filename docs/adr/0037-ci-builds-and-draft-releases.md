# 0037 — CI builds on three platforms, icon stand-ins and draft releases

- Status: Proposed
- Date: 2026-12-02

## Context

The repository moved to GitHub. Until now only macOS was built, by hand. The app asks for its icons
as SF Symbols (`QIcon::fromTheme`), which only macOS has, so on Windows and Linux every icon button
would be blank or fall back to text. Nothing produced a build someone else could download.

## Decision

1. **GitHub Actions builds every push** (`.github/workflows/build.yml`) on macOS, Windows and
   Linux: the Rust core (build, then all tests, with the Khronos samples fetched and cached) and
   the Qt app (vcpkg builds Qt, Corrosion the core). vcpkg's binary cache lives in an Actions cache,
   saved even when the app fails and only when vcpkg built something new, so Qt is built once per
   platform, not per run. Corrosion's Cargo output (in the CMake build tree) is cached too, saved
   from `main` and restored on every branch, so a run recompiles the core's own crates rather than
   its ~300 dependencies; the package build reconfigures the same tree rather than a second one,
   and the cache, saved after it, holds both its variant and the Python one. The two variants
   share every crate but the binding crate: PyO3's macros turn on syn's `extra-traits`, which
   would otherwise rebuild every derive macro and the crates using them, so `store-derive` asks
   for that feature too through an unused dependency. The Windows jobs prefer a self-hosted
   runner (a workstation with 32 threads; the hosted one has 4 cores) when the API says it's
   online, which takes a token that can read the repository's runners (`RUNNER_TOKEN`), and fall
   back to `windows-latest`. It has caches of its own, since its paths and Visual Studio differ.
   Pull requests from forks always run hosted.
2. **Lucide icons stand in for SF Symbols** off macOS. `scripts/fetch-icons.py` saves a Lucide icon
   (ISC) under each symbol's name in `frontend-qt/resources/icons`; `inspectorstyle::symbol` uses
   the SF Symbol where the system has it and the stand-in otherwise, drawn in the palette's text
   colour (`src/SymbolIcon.*`) so it follows light, dark and disabled. `MISHMESH_BUNDLED_SYMBOLS=1`
   shows the stand-ins on macOS.
3. **One version, in `VERSION`** at the root: `MAJOR.MINOR`, edited by hand. The patch number is
   counted by CI: one more than the highest published `vMAJOR.MINOR.N` tag, 0 for a new minor.
   CMake reads `VERSION` and takes the patch as `MISHMESH_VERSION_PATCH` (0 locally); the app
   shows it in About. The core crates keep their own Cargo version; CI checks it starts with
   `VERSION`.
4. **One draft release, kept current from `main`.** Each push to `main` packages the app on all
   three platforms (macOS `.app` in a `.dmg` through `macdeployqt`, Windows folder in a `.zip`
   with Qt's DLLs and plugins copied in (vcpkg's Qt has no `windeployqt`), Linux AppImage through `linuxdeploy`), replaces any earlier draft with a
   draft `vX.Y.N` holding the three packages and the commits since the last release. Publishing the
   draft on GitHub creates the tag, which moves the next draft to `N+1`.

## Alternatives considered

- **`package.json` for the version**: would bring Node in for one number; the repository only uses
  Node for a test tool.
- **The Cargo workspace version as the source**: Cargo can't read it from elsewhere and CMake
  would have to parse TOML; the core's crate version is an internal detail anyway.
- **A release per push**: dozens of releases nobody chose; a draft waits for a person.
- **An icon font or system icon themes on Linux**: fonts can't be tinted per mode as easily, and
  freedesktop themes don't name most of these symbols and differ between desktops.

## Consequences

- Packages are built with `MISHMESH_PYTHON=OFF`: the embedded Python needs its runtime bundled
  (e.g. python-build-standalone), which is left for later, so released builds have no Python
  console yet.
- The macOS package is unsigned and not notarized (no Developer ID yet): Gatekeeper asks before
  first opening it. Windows packages are unsigned too.
- A fork's pull request runs the workflow as the fork changed it, so it could name the
  self-hosted runner itself. Once the repository is public it has to require approval before
  running workflows from outside contributors, and a maintainer has to read a pull request's
  changes to `.github/` before approving its run.
- The first run on a fresh cache builds Qt (most of an hour per platform); later runs reuse it
  unless GitHub evicts the cache after a week unused.
