#pragma once

#include <optional>

#include "core/MishMesh.hpp"

#include <QHash>
#include <QMainWindow>
#include <QMessageBox>

class DocumentController;
class ContentBrowserPanel;
class PreviewCache;
class QAction;
class QMenu;
class AdjustPanel;
class ViewportArea;

class MainWindow final : public QMainWindow
{
    Q_OBJECT

public:
    // `gpu` may be null (no GPU device, or a headless Qt platform); it must outlive the window.
    // `python`: the app's one Python interpreter (and its console) works with this window's
    // document; further windows go without.
    explicit MainWindow(const mishmesh::Gpu* gpu, QWidget* parent = nullptr, bool python = true);

    void openFile(const QString& path);
    /// For files the system asks the app to open (from Finder or the Dock): as a drop on the
    /// window, a glTF file opens, asking first to save unsaved changes, and an HDR image becomes
    /// the environment. Other files are ignored.
    void openFileAsked(const QString& path);
    // For screenshots from scripts: selects the first node named `node` (if given), shows the
    // first row of `assetTable` in the properties panel, and the bottom panel's view named
    // `bottomView` (Timeline, Assets, Python).
    // The Bake Textures window for the selected node's mesh, for screenshots; null if none.
    QWidget* bakeDialogForScreenshot();
    // Starts a long ambient occlusion bake of the selected node's mesh, for the status panel.
    void startOcclusionBakeForScreenshot();
    void setDisplayForScreenshot(const QString& display);
    // Quick Look on the first object of `table` in the content browser.
    QWidget* quickLookForScreenshot(const QString& table);

    // Opens the bottom panel's view menu.
    void showBottomMenuForScreenshot();
    void showForScreenshot(const QString& node, const QString& assetTable, const QString& bottomView,
                           const QStringList& commands = {});

protected:
    void closeEvent(QCloseEvent* event) override;
    // A .glb or .gltf file dropped on the window opens it.
    void dragEnterEvent(QDragEnterEvent* event) override;
    void dropEvent(QDropEvent* event) override;
    // No menu of docks and toolbars on right-click: the panels are fixed, shown from the toolbar.
    QMenu* createPopupMenu() override { return nullptr; }
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    // Once a drop has returned: opens a dropped .glb or .gltf, after offering to save changes,
    // or makes a dropped .hdr or .exr the environment, shown behind the active view. Other files
    // are ignored.
    void openDropped(const QString& path);
    // Lights every view with the HDR image at `path`, or the studio for an empty path, and
    // remembers it for next time; returns whether that worked (a warning says why not).
    bool useEnvironment(const QString& path);
    // Checks the View → Environment Image entry in use.
    void showEnvironment();
    // Centres the toolbar's status panel on the window, between its neighbours.
    void placeStatusPanel();
    class PropertiesPanel* m_properties = nullptr;
    void buildMenus();
    QMenu* menuAt(const QString& path);
    // Adds actions for commands that have none yet (Python can register commands at any time).
    void addCommandActions();
    void startPython();
    // The panels around the viewport: outliner and assets on the left, properties on the right,
    // timeline and Python below, each shown and hidden as a whole.
    void buildPanels();
    // The window's toolbar (unified with the title bar on macOS): panel toggles at the sides, the
    // gizmo modes in the middle.
    void buildToolBar();
    void updateActions();
    // Whether Copy means the asset browser's selected asset (it has focus and one is selected).
    bool copiesAsset() const;
    void copy(bool cut);
    void paste();
    // File → Import (ADR-0043): a model or materials from a glTF, images as textures, or XMP
    // metadata, each into the open document as one undo step.
    void importModel(bool materials);
    void importImages();
    void importXmp();
    // Lists the document's material variants in View → Material Variant, the shown one checked.
    void updateVariants();
    // Offers to save unsaved changes; false if the user cancelled.
    bool maybeSave();
    bool saveAs();
    // Puts `path` at the top of File → Open Recent.
    void rememberRecent(const QString& path);
    void fillRecentMenu();
    // File → Export…: options, then a file name.
    void exportCopy();
    // KHR_interactivity (ADR-0019): a notice when a file with graphs opens, and a warning when an
    // edit may change what they point to.
    void noteInteractivity();
    void warnInteractivity();
    void showNotice(QMessageBox::Icon icon, const QString& text, const QString& details);

    DocumentController* m_controller;
    // Null where the GPU couldn't start.
    const mishmesh::Gpu* m_gpu;
    QMenu* m_recentMenu = nullptr;
    PreviewCache* m_previews;
    ContentBrowserPanel* m_browser = nullptr;
    ViewportArea* m_viewports = nullptr;
    AdjustPanel* m_adjust = nullptr;
    QAction* m_undo = nullptr;
    // View → Environment Image's entries, and View → Environment Background.
    QAction* m_environmentStudio = nullptr;
    QAction* m_environmentImage = nullptr;
    QAction* m_environmentBackground = nullptr;
    QAction* m_redo = nullptr;
    // Edit → Cut, Copy and Paste (ADR-0042): the selected nodes, or the asset browser's asset.
    QAction* m_cut = nullptr;
    QAction* m_copy = nullptr;
    QAction* m_paste = nullptr;
    QAction* m_frame = nullptr;
    // The 3D view's right-click menu, at `global`.
    void viewportMenu(const QPoint& global);
    // Each submenu's pop-up key (Blender's M for Merge, Ctrl+A for Apply), by its menu.
    QHash<QMenu*, QAction*> m_popups;
    QAction* m_importModel = nullptr;
    QAction* m_importMaterials = nullptr;
    QAction* m_save = nullptr;
    // Show and hide the left, right and bottom panels.
    // The toolbar, when it's also the title bar (macOS).
    QWidget* m_titleBar = nullptr;
    // The toolbar's status panel, placed over the space between these two (placeStatusPanel).
    class StatusPanel* m_statusPanel = nullptr;
    QWidget* m_statusLeft = nullptr;
    QWidget* m_statusRight = nullptr;
    QAction* m_leftPanel = nullptr;
    QAction* m_rightPanel = nullptr;
    QAction* m_bottomPanel = nullptr;
    // The bottom panel's views (timeline, Python) and its menu of them.
    class QStackedWidget* m_bottomViews = nullptr;
    class QComboBox* m_bottomChooser = nullptr;
    // The last export's options, offered again for the session.
    mishmesh::ExportSettings m_exportSettings = mishmesh::default_export_settings();
    // Whether this document's first interactivity warning was shown as a dialog.
    bool m_interactivityWarned = false;
    // Actions for registered commands, by command id, and the menus they're in, by path.
    QHash<QString, QAction*> m_commands;
    QHash<QString, QMenu*> m_menus;
    // The toolbar's Object/Edit mode switch and, in edit mode, the point/edge/face select modes.
    class SegmentedControl* m_modeSwitch = nullptr;
    class SegmentedControl* m_selectModes = nullptr;
    QAction* m_selectModesItem = nullptr;
    // Sculpt and weight paint (brushes in edit mode): the sculpt tools (on the shelf), the joint
    // weights are painted for, and the brush's size, strength and symmetry.
    QList<QAction*> m_sculptTools;
    class QComboBox* m_joint = nullptr;
    // The brush's and proportional editing's state when the tool options were last shown.
    QString toolState() const;
    QString m_toolState;
    class ToolOptions* m_options = nullptr;
    QWidget* m_brushPage = nullptr;
    class QFormLayout* m_brushForm = nullptr;
    class QLabel* m_brushRadiusText = nullptr;
    class QLabel* m_brushStrengthText = nullptr;
    QWidget* m_proportionalPage = nullptr;
    class QComboBox* m_falloff = nullptr;
    class ValueField* m_proportionalRadius = nullptr;
    class QSlider* m_brushRadius = nullptr;
    class QSlider* m_brushStrength = nullptr;
    class QCheckBox* m_brushSymmetry = nullptr;
    void runBrush(const QJsonObject& settings);
    // The viewport's tool shelf (ADR-0031): the mode's tools down its left side, as Blender's
    // toolbar. Its buttons show only in edit mode, or only in object mode.
    class ToolShelf* m_shelf = nullptr;
    class QToolBar* m_toolShelf = nullptr;
    QList<QAction*> m_editTools;
    QList<QAction*> m_objectTools;
    // Top-level menus for commands go before this one (View).
    QAction* m_commandMenusBefore = nullptr;
    QMenu* m_variants = nullptr;
    // The toolbar's button for the same menu, enabled when the document has variants.
    QAction* m_variantButton = nullptr;
    class TimelinePanel* m_timeline = nullptr;
    // The physics simulation (ADR-0029): Simulate's action, and the timer stepping it.
    QAction* m_simulate = nullptr;
    class QTimer* m_physicsTimer = nullptr;
    class QElapsedTimer* m_physicsClock = nullptr;
    void setSimulating(bool on);
    // What the variant menu lists: (packed handle, name), the default first with handle 0.
    QList<std::pair<quint64, QString>> m_variantItems;
    class PythonConsole* m_console = nullptr;
    // The Python command registry's version the menus were last brought up to.
    quint64 m_pythonCommands = 0;
};
