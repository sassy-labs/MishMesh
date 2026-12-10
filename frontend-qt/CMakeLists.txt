cmake_minimum_required(VERSION 3.25)

# Qt has to be shared libraries (LGPL relinking; PySide6 must later load the same Qt), but vcpkg's
# default macOS and Linux triplets are static. Windows triplets are already dynamic. The host
# triplet matches the target so vcpkg doesn't treat this as cross-compiling and build Qt twice.
if(NOT DEFINED VCPKG_TARGET_TRIPLET AND NOT CMAKE_HOST_WIN32)
    cmake_host_system_information(RESULT _mishmesh_host_arch QUERY OS_PLATFORM)
    if(_mishmesh_host_arch MATCHES "^(arm64|aarch64)$")
        set(_mishmesh_arch arm64)
    else()
        set(_mishmesh_arch x64)
    endif()
    if(CMAKE_HOST_APPLE)
        set(_mishmesh_triplet "${_mishmesh_arch}-osx-dynamic")
    else()
        set(_mishmesh_triplet "${_mishmesh_arch}-linux-dynamic")
    endif()
    set(VCPKG_TARGET_TRIPLET "${_mishmesh_triplet}" CACHE STRING "vcpkg target triplet")
    set(VCPKG_HOST_TRIPLET "${_mishmesh_triplet}" CACHE STRING "vcpkg host triplet")
endif()

# The app's version: MAJOR.MINOR from the repository's VERSION file, and the patch number CI counts
# up for each release (ADR-0039); local builds are .0.
file(STRINGS "${CMAKE_CURRENT_SOURCE_DIR}/../VERSION" MISHMESH_VERSION_MAJOR_MINOR LIMIT_COUNT 1)
set(MISHMESH_VERSION_PATCH 0 CACHE STRING "The release's patch number")
project(MishMeshQt VERSION ${MISHMESH_VERSION_MAJOR_MINOR}.${MISHMESH_VERSION_PATCH} LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

# Debug builds link vcpkg's release Qt: PySide6 is built against release Qt, and two Qts in one
# process crash. Our own code stays Debug. The mapping only applies to targets created while it's
# set, so Qt's and not the Rust library's (which only has a Debug location). Not with MSVC, whose
# debug and release runtimes don't mix in one C++ API; Windows will need a debug PySide6 instead.
if(NOT MSVC)
    set(CMAKE_MAP_IMPORTED_CONFIG_DEBUG Release)
endif()
find_package(Qt6 6.8 REQUIRED COMPONENTS Widgets Svg)
unset(CMAKE_MAP_IMPORTED_CONFIG_DEBUG)
qt_standard_project_setup()

# --- Core (Rust, built through Corrosion) -------------------------------------

set(MISHMESH_CORE_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../core")

include(FetchContent)
FetchContent_Declare(Corrosion
    GIT_REPOSITORY https://github.com/corrosion-rs/corrosion.git
    GIT_TAG v0.6.1
)
FetchContent_MakeAvailable(Corrosion)

# The embedded Python interpreter (ADR-0008): CPython 3.10 or newer, linked into the app, with the
# `mishmesh` module built in. Pick the interpreter with -DPython3_EXECUTABLE=...; PySide6 must be
# built for a Python of the same minor version or an older one (it's abi3).
option(MISHMESH_PYTHON "Embed Python for scripts and extensions" ON)
set(_mishmesh_features)
if(MISHMESH_PYTHON)
    find_package(Python3 3.10 REQUIRED COMPONENTS Interpreter Development.Embed)
    message(STATUS "Embedding Python ${Python3_VERSION} (${Python3_EXECUTABLE})")
    set(_mishmesh_features FEATURES python)
endif()

# Builds the `mishmesh-cxx` binding crate (target `mishmesh_cxx`) and generates the C++ side of
# its cxx bridge as the `mishmesh_core` target. C++ includes it as <mishmesh_core/lib.h>.
corrosion_import_crate(
    MANIFEST_PATH "${MISHMESH_CORE_DIR}/Cargo.toml"
    CRATES mishmesh-cxx
    CRATE_TYPES staticlib
    ${_mishmesh_features}
)
if(MISHMESH_PYTHON)
    # PyO3 builds against this interpreter; the app links its library.
    corrosion_set_env_vars(mishmesh_cxx "PYO3_PYTHON=${Python3_EXECUTABLE}")
endif()
corrosion_add_cxxbridge(mishmesh_core
    CRATE mishmesh_cxx
    FILES lib.rs
)

# A Rust staticlib doesn't carry its system link dependencies. These are wgpu's on macOS
# (from `cargo rustc -p mishmesh-cxx --crate-type staticlib -- --print native-static-libs`).
if(APPLE)
    target_link_libraries(mishmesh_core INTERFACE
        "-framework Metal"
        "-framework QuartzCore"
        "-framework CoreGraphics"
        "-framework Foundation"
        "-framework CoreFoundation"
        objc
        iconv
    )
endif()
if(MISHMESH_PYTHON)
    target_link_libraries(mishmesh_core INTERFACE Python3::Python)
endif()

# --- Application --------------------------------------------------------------

qt_add_executable(mishmesh-qt
    src/main.cpp
    src/BakeDialog.cpp
    src/BakeDialog.hpp
    src/ContentBrowserPanel.cpp
    src/PreviewCache.cpp
    src/ContentBrowserPanel.hpp
    src/DocumentController.cpp
    src/DopeSheet.cpp
    src/DocumentController.hpp
    src/AdjustPanel.cpp
    src/ToolShelf.cpp
    src/FloatingPalette.cpp
    src/ToolOptions.cpp
    src/ViewportMenu.cpp
    src/DockGrips.cpp
    src/ExportDialog.cpp
    src/AdjustPanel.hpp
    src/ToolShelf.hpp
    src/FloatingPalette.hpp
    src/ToolOptions.hpp
    src/ViewportMenu.hpp
    src/DockGrips.hpp
    src/ExportDialog.hpp
    src/MainWindow.cpp
    src/MainWindow.hpp
    src/InspectorView.cpp
    src/InspectorView.hpp
    src/OutlinerPanel.cpp
    src/OutlinerPanel.hpp
    src/PropertiesPanel.cpp
    src/PropertiesPanel.hpp
    src/PythonConsole.cpp
    src/PythonConsole.hpp
    src/QuickLook.cpp
    src/QuickLook.hpp
    src/ElementIcon.cpp
    src/ElementIcon.hpp
    src/SegmentedControl.cpp
    src/SegmentedControl.hpp
    src/StatusPanel.cpp
    src/SymbolIcon.cpp
    src/SymbolIcon.hpp
    src/StatusPanel.hpp
    src/Theme.cpp
    src/Theme.hpp
    src/TimelinePanel.cpp
    src/TimelinePanel.hpp
    src/ViewportArea.cpp
    src/ViewportArea.hpp
    src/ViewportWindow.cpp
    src/ViewportWindow.hpp
    src/core/MishMesh.hpp
)
# The app icon, drawn by resources/draw-icon.swift.
set(MISHMESH_ICON ${CMAKE_CURRENT_SOURCE_DIR}/resources/MishMesh.icns)
set_source_files_properties(${MISHMESH_ICON} PROPERTIES MACOSX_PACKAGE_LOCATION Resources)
target_sources(mishmesh-qt PRIVATE ${MISHMESH_ICON})
qt_add_resources(mishmesh-qt app_icon PREFIX / BASE resources FILES resources/MishMesh.png)
# Stand-ins for SF Symbols off macOS, and on macOS for symbols the system lacks (SymbolIcon.hpp).
file(GLOB MISHMESH_SYMBOLS RELATIVE ${CMAKE_CURRENT_SOURCE_DIR} CONFIGURE_DEPENDS resources/icons/*.svg)
qt_add_resources(mishmesh-qt symbols PREFIX / BASE resources FILES ${MISHMESH_SYMBOLS})
set_target_properties(mishmesh-qt PROPERTIES
    OUTPUT_NAME MishMesh
    MACOSX_BUNDLE ON
    MACOSX_BUNDLE_ICON_FILE MishMesh.icns
    MACOSX_BUNDLE_BUNDLE_NAME MishMesh
    MACOSX_BUNDLE_GUI_IDENTIFIER com.mob.mishmesh-qt
    # Qt's template, plus the glTF document types (opening files from Finder).
    MACOSX_BUNDLE_INFO_PLIST ${CMAKE_CURRENT_SOURCE_DIR}/resources/Info.plist.in
    WIN32_EXECUTABLE ON
    MACOSX_BUNDLE_SHORT_VERSION_STRING ${PROJECT_VERSION}
    MACOSX_BUNDLE_BUNDLE_VERSION ${PROJECT_VERSION}
)
target_compile_definitions(mishmesh-qt PRIVATE MISHMESH_VERSION="${PROJECT_VERSION}")
target_link_libraries(mishmesh-qt PRIVATE Qt6::Widgets Qt6::Svg mishmesh_core)
if(APPLE)
    enable_language(OBJCXX)
    target_sources(mishmesh-qt PRIVATE src/MacWindow.mm src/MacWindow.hpp src/MediaKeys.mm src/MediaKeys.hpp)
    target_link_libraries(mishmesh-qt PRIVATE "-framework AppKit" "-framework MediaPlayer")
else()
    target_sources(mishmesh-qt PRIVATE src/MediaKeysOther.cpp src/MediaKeys.hpp)
endif()
if(MISHMESH_PYTHON)
    # Development builds find the mishmesh_qt package in the source tree and PySide6 where
    # scripts/build-pyside6.sh builds it. A packaged app will bundle both.
    target_compile_definitions(mishmesh-qt PRIVATE
        MISHMESH_DEV_PYTHON_PATH="${CMAKE_CURRENT_SOURCE_DIR}/python"
        MISHMESH_DEV_PYSIDE6_PATH="${CMAKE_CURRENT_SOURCE_DIR}/build/pyside6/venv/lib/python${Python3_VERSION_MAJOR}.${Python3_VERSION_MINOR}/site-packages"
    )
endif()
