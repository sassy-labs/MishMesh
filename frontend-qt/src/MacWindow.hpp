#pragma once

#include <functional>

class QColor;
class QObject;
class QWidget;

// macOS window chrome for the main window: the toolbar shares the title bar's row, like Finder's
// and Xcode's. Does nothing on other platforms.
namespace macwindow {

// The title bar's row, in points: its height, and how far from its leading edge the traffic lights
// end. Zero when there's no native window.
struct TitleBar
{
    int height = 0;
    int leading = 0;
};

// Hides the title text and gives the window a unified toolbar's height, with the traffic lights
// centred in it. The window's widgets draw under the title bar (Qt::ExpandedClientAreaHint), so the
// toolbar takes the returned row.
TitleBar unifyTitleBar(QWidget* window);

// Moves the window with the pointer until the button is released, as dragging a title bar does
// (snapping to edges and tiling included). Call it from a left button press.
void startWindowDrag(QWidget* window);

// Makes the window a Quick Look style panel: no title bar or traffic lights, its widgets over the
// whole window on a blurred, translucent material, with the native shadow, rounded corners and
// resizing kept. The widget draws its own close button and sets Qt::WA_TranslucentBackground.
void panelChrome(QWidget* window);

// Makes a frameless tool window a floating palette: a blurred, translucent material that follows
// the appearance, with rounded corners and the native shadow. Qt draws nothing behind its widgets
// (Qt::WA_TranslucentBackground).
void paletteChrome(QWidget* window, int radius);

// Makes `child` a child window of `parent`: it moves with it and stays just above it.
void attachChild(QWidget* child, QWidget* parent);

// What double-clicking a title bar does in System Settings (zoom, minimize or nothing).
void titleBarDoubleClicked(QWidget* window);

// The accent colour chosen in System Settings, and a call for each time it changes there (as
// long as the context lives). Qt reads the accent only into the platform's palette, which the
// theme replaces.
QColor systemAccent();
void onSystemColorsChanged(QObject* context, std::function<void()> changed);

} // namespace macwindow
