#!/usr/bin/env bash
# Builds shiboken6 and PySide6 (QtCore, QtGui, QtWidgets only) from source against the app's own
# shared Qt from vcpkg (ADR-0008, ADR-0009). PySide6 must load exactly that Qt: two Qts in one
# process crash, so the build is fenced off from any other Qt on the machine (Homebrew's in
# particular), and the result is checked with otool and a smoke test that lists every Qt library
# the process loads.
#
# macOS only for now (otool, the macOS libclang archive); Linux and Windows come with their builds.
#
# Everything lives under the work directory: pyside-setup sources, Qt's prebuilt libclang, a uv
# venv with the build requirements, and the build output. Downloads already present are skipped.
#
# Usage: scripts/build-pyside6.sh [--qt-prefix DIR] [--python EXE] [--work-dir DIR] [--jobs N]
#
#   --qt-prefix  Qt install prefix (default: the vcpkg tree of the frontend-qt dev preset)
#   --python     Python interpreter to build for (default: /opt/homebrew/bin/python3.13)
#   --work-dir   where sources, libclang, venv and build go (default: frontend-qt/build/pyside6)
#   --jobs       parallel compile jobs (default: number of CPUs)
#
# Result: wheels in <work-dir>/src/dist (shiboken6 and pyside6_essentials are the ones we use),
# installed into <work-dir>/venv. The unpacked packages are also in
# <work-dir>/src/build/qfp-py<ver>-qt<ver>-64bit-release/package_for_wheels.

set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
QT_PREFIX="$REPO/frontend-qt/build/dev/vcpkg_installed/arm64-osx-dynamic"
PYTHON=/opt/homebrew/bin/python3.13
WORK="$REPO/frontend-qt/build/pyside6"
JOBS="$(sysctl -n hw.ncpu 2>/dev/null || nproc)"

# The libclang version pyside-setup's macOS build docs point to.
LIBCLANG_VERSION=20.1.3
LIBCLANG_URL=https://download.qt.io/development_releases/prebuilt/libclang
PYSIDE_GIT=https://code.qt.io/pyside/pyside-setup.git
MODULES=Core,Gui,Widgets

while [[ $# -gt 0 ]]; do
    case "$1" in
        --qt-prefix) QT_PREFIX="$2"; shift 2 ;;
        --python) PYTHON="$2"; shift 2 ;;
        --work-dir) WORK="$2"; shift 2 ;;
        --jobs) JOBS="$2"; shift 2 ;;
        -h|--help) sed -n '2,21p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done

need() { command -v "$1" >/dev/null || { echo "missing tool: $1" >&2; exit 1; }; }
for tool in cmake ninja git uv curl tar shasum otool; do need "$tool"; done
QTPATHS="$QT_PREFIX/tools/Qt6/bin/qtpaths6"
[[ -x "$QTPATHS" ]] || QTPATHS="$QT_PREFIX/bin/qtpaths6"
[[ -x "$QTPATHS" ]] || { echo "no qtpaths6 under $QT_PREFIX" >&2; exit 1; }
QT_VERSION="$("$QTPATHS" --query QT_VERSION)"
QT_PREFIX="$("$QTPATHS" --query QT_INSTALL_PREFIX)"
PY_VERSION="$("$PYTHON" -c 'import sys; print(f"{sys.version_info[0]}.{sys.version_info[1]}")')"
echo "Qt $QT_VERSION at $QT_PREFIX, Python $PY_VERSION ($PYTHON), work dir $WORK"

# cmake, ninja and git are linked into a private bin dir so that /opt/homebrew/bin, which also
# holds Homebrew Qt's tools (macdeployqt, moc...), stays off PATH during the build.
mkdir -p "$WORK/downloads" "$WORK/bin"
for tool in cmake ninja git; do ln -sf "$(command -v "$tool")" "$WORK/bin/$tool"; done

# pyside-setup at the tag matching the Qt version (PySide makes no promise across Qt versions).
TAG="v$QT_VERSION"
if [[ ! -d "$WORK/src/.git" ]]; then
    git clone --depth 1 --branch "$TAG" "$PYSIDE_GIT" "$WORK/src"
fi
HAVE_TAG="$(git -C "$WORK/src" describe --tags --exact-match 2>/dev/null || true)"
if [[ "$HAVE_TAG" != "$TAG" ]]; then
    echo "$WORK/src is at '${HAVE_TAG:-?}', expected $TAG; remove it to re-clone" >&2
    exit 1
fi

# Two fixes for vcpkg's Qt, applied once (skipped when already applied):
# - vcpkg builds qtbase without the sessionmanager feature, so shiboken generates no
#   QSessionManager wrapper and the QtGui build fails on the missing file. Drop the class when
#   the feature is off, the way PySide already does for OpenGL.
# - vcpkg installs the metatypes JSON files at <prefix>/metatypes, not <archdata>/metatypes,
#   which makes the packaging step fail.
PATCH="$WORK/vcpkg-qt.patch"
cat > "$PATCH" <<'EOF'
--- a/build_scripts/qtinfo.py
+++ b/build_scripts/qtinfo.py
@@ -83,7 +83,12 @@ class QtInfo:
         @property
         def metatypes_dir(self):
             parent = self.arch_data if self.version_tuple >= (6, 5, 0) else self.libs_dir
-            return os.fspath(Path(parent) / "metatypes")
+            result = Path(parent) / "metatypes"
+            # vcpkg installs the metatypes at <prefix>/metatypes instead
+            vcpkg_result = Path(self.prefix_dir) / "metatypes"
+            if not result.is_dir() and vcpkg_result.is_dir():
+                result = vcpkg_result
+            return os.fspath(result)

         @property
         def lib_execs_dir(self):
--- a/sources/pyside6/PySide6/QtGui/CMakeLists.txt
+++ b/sources/pyside6/PySide6/QtGui/CMakeLists.txt
@@ -325,6 +325,11 @@ else()
          QRhiGles2InitParams QRhiGles2NativeHandles)
 endif()

+if(NOT "sessionmanager" IN_LIST QtGui_enabled_features)
+    list(REMOVE_ITEM QtGui_SRC ${QtGui_GEN_DIR}/qsessionmanager_wrapper.cpp)
+    list(APPEND QtGui_DROPPED_ENTRIES QSessionManager)
+endif()
+
 set(QtGui_private_include_dirs
     ${Qt${QT_MAJOR_VERSION}Core_PRIVATE_INCLUDE_DIRS}
     ${Qt${QT_MAJOR_VERSION}Gui_PRIVATE_INCLUDE_DIRS})
EOF
if ! git -C "$WORK/src" apply --reverse --check "$PATCH" 2>/dev/null; then
    git -C "$WORK/src" apply "$PATCH"
fi

# libclang: Qt's prebuilt archive, checked against its published sha1. macOS tar (bsdtar) reads
# 7z. The whole tree is unpacked (4.8 GB), since Clang's CMake package checks all its files exist.
ARCHIVE="libclang-release_${LIBCLANG_VERSION}-based-macos-universal.7z"
LLVM_DIR="$WORK/libclang-$LIBCLANG_VERSION/libclang"
if [[ ! -f "$LLVM_DIR/lib/libclang.dylib" ]]; then
    if [[ ! -f "$WORK/downloads/$ARCHIVE" ]]; then
        curl -fL --retry 3 -o "$WORK/downloads/$ARCHIVE.part" "$LIBCLANG_URL/$ARCHIVE"
        mv "$WORK/downloads/$ARCHIVE.part" "$WORK/downloads/$ARCHIVE"
    fi
    EXPECTED="$(curl -fsSL "$LIBCLANG_URL/$ARCHIVE.sha1" | awk '{print $1}')"
    ACTUAL="$(shasum -a 1 "$WORK/downloads/$ARCHIVE" | awk '{print $1}')"
    if [[ "$EXPECTED" != "$ACTUAL" ]]; then
        echo "sha1 mismatch for $ARCHIVE: expected $EXPECTED, got $ACTUAL" >&2
        exit 1
    fi
    rm -rf "$WORK/libclang-$LIBCLANG_VERSION"
    mkdir -p "$WORK/libclang-$LIBCLANG_VERSION"
    tar -xf "$WORK/downloads/$ARCHIVE" -C "$WORK/libclang-$LIBCLANG_VERSION"
fi

# Build venv with pyside-setup's pinned requirements.
VENV="$WORK/venv"
if [[ ! -x "$VENV/bin/python" ]]; then
    uv venv --python "$PYTHON" "$VENV"
fi
uv pip install --quiet --python "$VENV/bin/python" -r "$WORK/src/requirements.txt"

# CMake fence. pyside-setup adds <qt prefix>/lib/cmake to CMAKE_PREFIX_PATH, but vcpkg keeps Qt's
# CMake packages in <prefix>/share, so without help find_package(Qt6) falls through to the system
# prefixes and finds Homebrew's Qt. The env CMAKE_PREFIX_PATH points it at our prefix, and the
# toolchain file makes CMake ignore /opt/homebrew and /usr/local altogether.
TOOLCHAIN="$WORK/no-system-prefixes.cmake"
cat > "$TOOLCHAIN" <<'EOF'
# Written by scripts/build-pyside6.sh. Keeps Homebrew and /usr/local packages, a second Qt among
# them, out of every find_package call.
set(CMAKE_IGNORE_PREFIX_PATH "/opt/homebrew;/usr/local")
EOF

# The build runs in a clean environment: a developer shell may carry CPPFLAGS/LDFLAGS for another
# Qt, conda variables and so on, all of which leak into the compile.
clean_env() {
    env -i HOME="$HOME" USER="${USER:-}" TMPDIR="${TMPDIR:-/tmp}" LANG=en_US.UTF-8 \
        PATH="$VENV/bin:$WORK/bin:/usr/bin:/bin:/usr/sbin:/sbin" "$@"
}
cd "$WORK/src"
START=$(date +%s)
clean_env LLVM_INSTALL_DIR="$LLVM_DIR" CMAKE_PREFIX_PATH="$QT_PREFIX" \
    CMAKE_TOOLCHAIN_FILE="$TOOLCHAIN" \
    "$VENV/bin/python" setup.py build \
        --qtpaths="$QTPATHS" \
        --cmake="$WORK/bin/cmake" \
        --module-subset="$MODULES" \
        --no-qt-tools \
        --parallel="$JOBS"
echo "build took $(( $(date +%s) - START ))s"

BUILD="$WORK/src/build/qfp-py$PY_VERSION-qt$QT_VERSION-64bit-release"
grep -q "^Qt6_DIR:PATH=$QT_PREFIX/" "$BUILD/build/pyside6/CMakeCache.txt" || {
    echo "PySide6 was configured against a Qt outside $QT_PREFIX" >&2
    exit 1
}

# Wheels, then shiboken6 and pyside6_essentials into the venv (the PySide6 meta wheel would pull
# in pyside6_addons, which is empty here).
rm -rf "$WORK/src/dist"
clean_env "$VENV/bin/python" create_wheels.py --build-dir="$BUILD" --no-examples >/dev/null
uv pip install --quiet --python "$VENV/bin/python" --no-deps --reinstall \
    "$WORK"/src/dist/shiboken6-"$QT_VERSION"-*.whl \
    "$WORK"/src/dist/pyside6_essentials-"$QT_VERSION"-*.whl
SITE="$VENV/lib/python$PY_VERSION/site-packages"

# Every Qt library the built binaries link must be an @rpath/libQt6* name (resolved through the
# rpath into QT_PREFIX), never a framework or absolute path to another Qt.
STRAY=0
while IFS= read -r -d '' bin; do
    if otool -L "$bin" | tail -n +2 | grep -E 'Qt' | grep -v '@rpath/libQt6' >/dev/null; then
        echo "unexpected Qt reference in $bin:" >&2
        otool -L "$bin" | grep -E 'Qt' >&2
        STRAY=1
    fi
done < <(find "$SITE/PySide6" "$SITE/shiboken6" \( -name '*.so' -o -name '*.dylib' \) -print0)
[[ $STRAY -eq 0 ]] || exit 1

# Smoke test with the venv's interpreter, offscreen, recording every library dyld loads.
SMOKE_LOG="$WORK/smoke-dyld.log"
cd "$WORK"
clean_env QT_QPA_PLATFORM=offscreen DYLD_PRINT_LIBRARIES=1 "$VENV/bin/python" -I -c '
import sys
from PySide6 import QtCore, QtWidgets
app = QtWidgets.QApplication(sys.argv)
w = QtWidgets.QWidget()
w.show()
app.processEvents()
print("qVersion", QtCore.qVersion(), "platform", app.platformName(), "visible", w.isVisible())
' 2> "$SMOKE_LOG"
LOADED="$(sed -n 's/^dyld\[[0-9]*\]: <[^>]*> //p' "$SMOKE_LOG" | grep -E 'libQt6|Qt[A-Za-z0-9]*\.framework' | sort -u)"
echo "Qt libraries loaded:"
echo "$LOADED"
if echo "$LOADED" | grep -v "^$QT_PREFIX/" >/dev/null; then
    echo "a Qt library outside $QT_PREFIX was loaded" >&2
    exit 1
fi
echo "PySide6 $QT_VERSION OK: $SITE"
