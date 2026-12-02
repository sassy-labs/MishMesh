#pragma once

class QApplication;

// The app's look: flat and quiet like current desktop apps built on the web (Claude's, VS Code's,
// Linear's) rather than the bezels of pre-Liquid Glass AppKit, which Qt's macOS style draws. Qt's
// Fusion style with the theme's own palette and one stylesheet: warm neutral greys, hairline
// borders, 6–8 px corners, soft hover fills and the system accent for selection and focus. It
// follows the system's light or dark appearance as it changes. The menu bar and the title bar
// stay native.
namespace theme {

// Applies the theme to `app`, before any window is created.
void apply(QApplication& app);

} // namespace theme
