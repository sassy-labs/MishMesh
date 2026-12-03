#!/usr/bin/env bash
# Packages a release build of the Qt app for the platform it runs on, with Qt bundled (ADR-0039):
# macOS a .dmg (macdeployqt), Windows a .zip (Qt's DLLs and plugins copied in), Linux an AppImage
# (linuxdeploy).
# Without the embedded Python for now: its runtime isn't bundled yet.
#
# Usage: scripts/package.sh BUILD_DIR VERSION OUT_DIR
#   BUILD_DIR  a configured and built release tree of frontend-qt (vcpkg_installed inside it)
#   VERSION    the version for the file name, e.g. 0.1.4
#   OUT_DIR    where the package goes

set -euo pipefail

BUILD="$(cd "$1" && pwd)"
VERSION="$2"
mkdir -p "$3"
OUT="$(cd "$3" && pwd)"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# vcpkg's Qt tools (macdeployqt, qmake) live in its installed tree's tools/Qt6/bin.
QT_BIN="$(find "$BUILD/vcpkg_installed" -path '*/tools/Qt6/bin' -type d | head -1)"
QT_LIB="$(dirname "$(dirname "$(dirname "$QT_BIN")")")/lib"
echo "Qt tools: $QT_BIN"

case "$(uname -s)" in
Darwin)
    STAGE="$BUILD/package"
    rm -rf "$STAGE" && mkdir -p "$STAGE"
    cp -R "$BUILD/MishMesh.app" "$STAGE/"
    DYLD_LIBRARY_PATH="$QT_LIB" "$QT_BIN/macdeployqt" "$STAGE/MishMesh.app" -libpath="$QT_LIB" -verbose=1
    # Ad hoc signature: Apple silicon refuses unsigned code, and macdeployqt's edits break the
    # linker's signature. Not a Developer ID: Gatekeeper still asks on first open.
    codesign --force --deep --sign - "$STAGE/MishMesh.app"
    ln -s /Applications "$STAGE/Applications"
    hdiutil create -volname "MishMesh $VERSION" -srcfolder "$STAGE" -format UDZO -ov \
        "$OUT/MishMesh-$VERSION-macos-$(uname -m).dmg"
    ;;
MINGW* | MSYS* | CYGWIN*)
    STAGE="$BUILD/package/MishMesh-$VERSION"
    rm -rf "$BUILD/package" && mkdir -p "$STAGE"
    cp "$BUILD/MishMesh.exe" "$STAGE/"
    # vcpkg's Qt has no windeployqt. Its release DLLs (Qt's and what Qt's plugins load) go next to
    # the exe, and the plugin folders too, where Qt looks for them by default.
    VCPKG_TREE="$(dirname "$(dirname "$(dirname "$QT_BIN")")")"
    cp "$VCPKG_TREE"/bin/*.dll "$STAGE/"
    for kind in platforms styles imageformats iconengines; do
        [ -d "$VCPKG_TREE/Qt6/plugins/$kind" ] && cp -R "$VCPKG_TREE/Qt6/plugins/$kind" "$STAGE/"
    done
    # Debug symbols stay out of the download.
    find "$STAGE" -name '*.pdb' -delete
    ls "$STAGE" "$STAGE/platforms"
    (cd "$BUILD/package" && 7z a -tzip "$OUT/MishMesh-$VERSION-windows-x64.zip" "MishMesh-$VERSION" >/dev/null)
    ;;
Linux)
    TOOLS="$BUILD/linuxdeploy"
    mkdir -p "$TOOLS"
    for tool in linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage \
        linuxdeploy-plugin-qt/releases/download/continuous/linuxdeploy-plugin-qt-x86_64.AppImage; do
        [ -f "$TOOLS/$(basename "$tool")" ] || curl -fsSL -o "$TOOLS/$(basename "$tool")" "https://github.com/linuxdeploy/$tool"
        chmod +x "$TOOLS/$(basename "$tool")"
    done
    APPDIR="$BUILD/AppDir"
    rm -rf "$APPDIR"
    export APPIMAGE_EXTRACT_AND_RUN=1 QMAKE="$QT_BIN/qmake" LD_LIBRARY_PATH="$QT_LIB" LINUXDEPLOY_OUTPUT_VERSION="$VERSION"
    (cd "$OUT" && "$TOOLS/linuxdeploy-x86_64.AppImage" --appdir "$APPDIR" \
        --executable "$BUILD/MishMesh" \
        --desktop-file "$REPO/frontend-qt/resources/mishmesh.desktop" \
        --icon-file "$REPO/frontend-qt/resources/MishMesh-512.png" --icon-filename mishmesh \
        --plugin qt --output appimage)
    mv "$OUT"/MishMesh-*.AppImage "$OUT/MishMesh-$VERSION-linux-x86_64.AppImage"
    ;;
esac

ls -l "$OUT"
