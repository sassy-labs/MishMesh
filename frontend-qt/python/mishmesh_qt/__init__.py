"""PySide6 extensions' way into the MishMesh window (ADR-0008).

Extensions build their UI from PySide6 widgets and dock them into the app's main window. They
change the document only through `mishmesh` commands, so every edit is undoable and the rest of
the app sees it; the widgets are views and inputs.

    import mishmesh, mishmesh_qt
    from PySide6 import QtWidgets

    button = QtWidgets.QPushButton("Add box")
    button.clicked.connect(lambda: mishmesh.app_document().run("node.add", name="Box"))
    mishmesh_qt.add_dock(button, "Box Tools")

Only inside the app: plain Python has no window to dock into.
"""

import mishmesh
import shiboken6
from PySide6 import QtCore, QtWidgets

__all__ = ["main_window", "add_dock", "menu"]

_AREAS = {
    "left": QtCore.Qt.DockWidgetArea.LeftDockWidgetArea,
    "right": QtCore.Qt.DockWidgetArea.RightDockWidgetArea,
    "top": QtCore.Qt.DockWidgetArea.TopDockWidgetArea,
    "bottom": QtCore.Qt.DockWidgetArea.BottomDockWidgetArea,
}


def main_window():
    """The app's main window, as a PySide6 `QMainWindow`."""
    # The app leaves its address there when it starts, so PySide6 only loads for extensions.
    address = getattr(mishmesh, "_qt_main_window", None)
    if address is None:
        raise RuntimeError("mishmesh_qt only works inside the MishMesh app")
    return shiboken6.wrapInstance(address, QtWidgets.QMainWindow)


def add_dock(widget, title, area="right", name=None):
    """Docks `widget` into the main window under `title`, in `area` ("left", "right", "top" or
    "bottom"). The window takes ownership. `name` (default: the title) identifies the dock when
    the window saves its layout; docking again under a name already used replaces that dock.
    Returns the `QDockWidget`."""
    window = main_window()
    name = name or title
    for old in window.findChildren(QtWidgets.QDockWidget, name):
        window.removeDockWidget(old)
        old.deleteLater()
    dock = QtWidgets.QDockWidget(title, window)
    dock.setObjectName(name)
    dock.setWidget(widget)
    window.addDockWidget(_AREAS[area], dock)
    return dock


def menu(path):
    """The menu at `path` ("Tools", or "Tools/Cleanup" for a submenu), created if missing. New
    top-level menus go before View, like the menus commands get. For actions that aren't
    commands; commands registered with `@mishmesh.command(menu=...)` get theirs anyway."""
    window = main_window()
    bar = window.menuBar()
    parent = None
    for part in path.split("/"):
        actions = (parent or bar).actions()
        found = next(
            (a.menu() for a in actions if a.menu() and a.menu().title().replace("&", "") == part),
            None,
        )
        if found is None:
            found = QtWidgets.QMenu(part, parent or window)
            if parent is not None:
                parent.addMenu(found)
            else:
                view = next(
                    (a for a in actions if a.text().replace("&", "") in ("View", "Help")), None
                )
                bar.insertMenu(view, found) if view else bar.addMenu(found)
        parent = found
    return parent
