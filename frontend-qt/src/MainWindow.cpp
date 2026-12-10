#include "MainWindow.hpp"
#include "ToolOptions.hpp"
#include "ViewportMenu.hpp"
#include "DockGrips.hpp"
#include "ToolShelf.hpp"

#include "AdjustPanel.hpp"
#include "DocumentController.hpp"
#include "ExportDialog.hpp"
#include "InspectorStyle.hpp"
#include "SegmentedControl.hpp"
#include "StatusPanel.hpp"
#include "ElementIcon.hpp"
#ifdef Q_OS_MACOS
#include "MacWindow.hpp"
#endif
#include "BakeDialog.hpp"
#include "ContentBrowserPanel.hpp"
#include "ObjectDrag.hpp"
#include "PreviewCache.hpp"
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include "OutlinerPanel.hpp"
#include "PropertiesPanel.hpp"
#include "PythonConsole.hpp"
#include "TimelinePanel.hpp"
#include "ViewportArea.hpp"
#include "core/MishMesh.hpp"

#include <QAbstractEventDispatcher>
#include <QApplication>
#include <QCursor>
#include <QCloseEvent>
#include <QActionGroup>
#include <QDir>
#include <QCheckBox>
#include <QComboBox>
#include <QFormLayout>
#include <QSlider>
#include <QWidgetAction>
#include <QDockWidget>
#include <QHBoxLayout>
#include <QStackedWidget>
#include <QToolButton>
#include <QAbstractScrollArea>
#include <array>
#include <QVBoxLayout>
#include <QFileDialog>
#include <QSettings>
#include <QFileInfo>
#include <QFile>
#include <QJsonObject>
#include <QLabel>
#include <QMouseEvent>
#include <QWindow>
#include <QMenuBar>
#include <QMessageBox>
#include <QStatusBar>
#include <QStandardPaths>
#include <QAbstractItemView>
#include <QFontMetrics>
#include <QClipboard>
#include <QLineEdit>
#include <QMimeData>
#include <QPlainTextEdit>
#include <QTextEdit>
#include <QUrl>
#include <QDragEnterEvent>
#include <QDropEvent>
#include <QElapsedTimer>
#include <QPainter>
#include <QStyledItemDelegate>
#include <QToolBar>

#include <algorithm>
#include <functional>
#include <tuple>
#include <utility>

namespace {

/// An action's keys with the ones a Mac keyboard reaches easily first on macOS, Blender's first
/// elsewhere: a menu shows only the first, and a MacBook has no numpad, Home key or easy F-keys.
QList<QKeySequence> keysFor(const QList<QKeySequence>& blender, const QList<QKeySequence>& mac)
{
#ifdef Q_OS_MACOS
    return mac + blender;
#else
    return blender + mac;
#endif
}

// Where the bottom panel menu keeps each view's shortcuts, as shown text.
constexpr int ShortcutRole = Qt::UserRole + 1;

const QString FileFilter = QStringLiteral("glTF (*.glb *.gltf)");

QLabel* placeholder(const QString& text)
{
    auto* label = new QLabel(text);
    label->setAlignment(Qt::AlignCenter);
    label->setEnabled(false);
    return label;
}

} // namespace

MainWindow::MainWindow(const mishmesh::Gpu* gpu, QWidget* parent, bool python)
    : QMainWindow(parent)
    , m_controller(new DocumentController(this))
    , m_gpu(gpu)
    // Before the panels, so it hears of each edit before they ask for previews again.
    , m_previews(new PreviewCache(*m_controller, gpu, this))
{
    resize(1280, 800);
    setAcceptDrops(true);

    if (gpu) {
        m_viewports = new ViewportArea(*gpu, *m_controller, this);
        setCentralWidget(m_viewports);
        // The tool shelf floating over the views' left edge; buildToolBar fills it.
        m_shelf = new ToolShelf(this, m_viewports);
        m_toolShelf = m_shelf->toolBar();
        // Adjust Last Operation (ADR-0049), in the active view's bottom left corner.
        m_adjust = new AdjustPanel(*m_controller, this);
        const auto anchor = [this] { m_adjust->setAnchor(m_viewports->activeContainer()); };
        connect(m_viewports, &ViewportArea::activeViewportChanged, this, anchor);
        connect(m_viewports, &ViewportArea::layoutChanged, this, anchor);
        m_adjust->setObstacle(m_shelf);
        anchor();
    } else {
        setCentralWidget(placeholder(tr("Viewport unavailable")));
    }

    // Python first: startup scripts may register commands, which the menus then list.
    if (python)
        startPython();
    buildPanels();
    buildMenus();
    buildToolBar();
    connect(m_controller, &DocumentController::changed, this, &MainWindow::updateActions);
    connect(m_controller, &DocumentController::documentReplaced, this, &MainWindow::updateActions);
    connect(m_controller, &DocumentController::error, this, [this](const QString& message) {
        QMessageBox::warning(this, tr("MishMesh"), message);
    });
    connect(m_controller, &DocumentController::documentReplaced, this, &MainWindow::noteInteractivity);
    connect(m_controller, &DocumentController::interactivityAffected, this, &MainWindow::warnInteractivity);
    // Tool settings are session state, which changes without the document reporting it (O, the
    // wheel during a proportional drag, [ and ]): the tool options catch up when the event loop
    // goes idle.
    connect(QAbstractEventDispatcher::instance(), &QAbstractEventDispatcher::aboutToBlock, this, [this] {
        if (toolState() != m_toolState)
            updateActions();
    });
    updateActions();
}

QString MainWindow::toolState() const
{
    const mishmesh::Document& document = m_controller->document();
    return mishmesh::toQString(mishmesh::brush_state(document)) + mishmesh::toQString(mishmesh::proportional_state(document))
        + (document.checked_command("mesh.proportional") ? u'1' : u'0');
}

namespace {

// The bottom panel menu's rows, each with its view's shortcuts right-aligned and dimmed, as menus
// show theirs.
class ShortcutDelegate final : public QStyledItemDelegate
{
public:
    using QStyledItemDelegate::QStyledItemDelegate;

    QSize sizeHint(const QStyleOptionViewItem& option, const QModelIndex& index) const override
    {
        QSize size = QStyledItemDelegate::sizeHint(option, index);
        const QString keys = index.data(ShortcutRole).toString();
        if (!keys.isEmpty())
            size.rwidth() += option.fontMetrics.horizontalAdvance(keys) + 32;
        return size;
    }

    void paint(QPainter* painter, const QStyleOptionViewItem& option, const QModelIndex& index) const override
    {
        QStyledItemDelegate::paint(painter, option, index);
        const QString keys = index.data(ShortcutRole).toString();
        if (keys.isEmpty())
            return;
        painter->save();
        const bool selected = option.state & QStyle::State_Selected;
        // On the accent fill, the theme's stylesheet draws the name white.
        painter->setPen(selected ? QColor(255, 255, 255, 210) : option.palette.color(QPalette::PlaceholderText));
        painter->setFont(option.font);
        painter->drawText(option.rect.adjusted(0, 0, -12, 0), Qt::AlignRight | Qt::AlignVCenter, keys);
        painter->restore();
    }
};

} // namespace

void MainWindow::noteInteractivity()
{
    m_interactivityWarned = false;
    if (!m_controller->document().has_interactivity())
        return;
    showNotice(QMessageBox::Information, tr("This file has behaviour graphs"),
               tr("Its KHR_interactivity graphs are kept and saved unchanged, but MishMesh doesn't run "
                  "them. Graphs name objects by their position in the file, so deleting nodes, "
                  "materials, meshes, lights, cameras or animations can change what they point to."));
}

void MainWindow::warnInteractivity()
{
    const QString message = tr("The file's behaviour graphs may now point to different objects.");
    statusBar()->showMessage(message, 10000);
    // A dialog the first time per document; the status bar after that.
    if (m_interactivityWarned)
        return;
    m_interactivityWarned = true;
    showNotice(QMessageBox::Warning, message,
               tr("Graphs name objects by their position in the file, and deleting objects moves the "
                  "ones after them. Undo puts them back."));
}

void MainWindow::showNotice(QMessageBox::Icon icon, const QString& text, const QString& details)
{
    // Not blocking: the edit has happened, and the user may carry on.
    auto* box = new QMessageBox(icon, tr("MishMesh"), text, QMessageBox::Ok, this);
    box->setInformativeText(details);
    box->setAttribute(Qt::WA_DeleteOnClose);
    box->open();
}

void MainWindow::buildMenus()
{
    auto* file = menuBar()->addMenu(tr("&File"));
    file->addAction(tr("&New"), QKeySequence::New, this, [this] {
        if (maybeSave())
            m_controller->newDocument();
    });
    // Another window with its own document, as Finder's and Safari's New Window (Blender's New
    // Main Window has no key); assets drag between windows.
    file->addAction(tr("New &Window"), QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_N), this, [this] {
        auto* window = new MainWindow(m_gpu, nullptr, false);
        window->setAttribute(Qt::WA_DeleteOnClose);
        window->move(pos() + QPoint(30, 30));
        window->show();
    });
    file->addAction(tr("&Open…"), QKeySequence::Open, this, [this] {
        if (!maybeSave())
            return;
        const QString path = QFileDialog::getOpenFileName(this, tr("Open glTF"), QString(), FileFilter);
        if (!path.isEmpty())
            m_controller->open(path);
    });
    // Open Recent, as macOS apps have it: the latest first, missing files left out, and Clear
    // Menu at the bottom.
    m_recentMenu = file->addMenu(tr("Open &Recent"));
    connect(m_recentMenu, &QMenu::aboutToShow, this, &MainWindow::fillRecentMenu);
    fillRecentMenu();
    connect(m_controller, &DocumentController::documentReplaced, this, [this] { rememberRecent(m_controller->path()); });
    file->addSeparator();
    m_save = file->addAction(tr("&Save"), QKeySequence::Save, this, [this] {
        if (m_controller->path().isEmpty())
            saveAs();
        else
            m_controller->save(m_controller->path());
    });
    file->addAction(tr("Save &As…"), QKeySequence::SaveAs, this, &MainWindow::saveAs);
    // Into the open document, as Blender's File → Import (which has no keys either).
    auto* import = file->addMenu(tr("&Import"));
    m_importModel = import->addAction(tr("&Model…"), this, [this] { importModel(false); });
    m_importMaterials = import->addAction(tr("M&aterials…"), this, [this] { importModel(true); });
    import->addAction(tr("&Image…"), this, &MainWindow::importImages);
    import->addAction(tr("&XMP Metadata…"), this, &MainWindow::importXmp);
    // Blender has no default key for exporting; Cmd+Shift+E (Ctrl+Shift+E) is the usual one.
    file->addAction(tr("&Export…"), QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_E), this,
                    &MainWindow::exportCopy);
    // Every image at once; one image, or the selected ones, from the content browser.
    {
        auto* convert = file->addMenu(tr("Convert &Images To"));
        const std::pair<QString, QString> formats[] = {
            {QStringLiteral("png"), tr("PNG (lossless)")},
            {QStringLiteral("jpeg"), tr("JPEG (images without transparency)")},
            {QStringLiteral("webp"), tr("WebP (lossless, EXT_texture_webp)")},
        };
        // Encoding takes a while with many large images: on other threads, its progress in the
        // tool bar's status, cancellable there, and one undo step when it's done.
        for (const auto& [format, label] : formats)
            convert->addAction(label, this, [this, format] {
                const QByteArray args = QJsonDocument(QJsonObject{{QStringLiteral("format"), format}})
                                            .toJson(QJsonDocument::Compact);
                try {
                    m_controller->startTask(mishmesh::start_image_conversion(m_controller->document(),
                                                                             args.toStdString()));
                } catch (const rust::Error& e) {
                    emit m_controller->error(QString::fromUtf8(e.what()));
                }
            });
        connect(convert, &QMenu::aboutToShow, this, [this, convert] {
            const bool any = !QJsonDocument::fromJson(
                                   mishmesh::toQString(m_controller->document().rows("Image")).toUtf8())
                                   .array()
                                   .isEmpty();
            // One task at a time.
            for (QAction* action : convert->actions())
                action->setEnabled(any && !m_controller->hasTask());
        });
    }
    // Commands fill it (Remove Unused Objects), as in Blender's File → Clean Up.
    m_menus[QStringLiteral("File/Clean Up")] = file->addMenu(tr("Clean &Up"));
    file->addSeparator();
    auto* quit = file->addAction(tr("&Quit"), QKeySequence::Quit, this, &QWidget::close);
    quit->setMenuRole(QAction::QuitRole);

    auto* edit = menuBar()->addMenu(tr("&Edit"));
    m_undo = edit->addAction(tr("&Undo"), QKeySequence::Undo, m_controller, &DocumentController::undo);
    m_redo = edit->addAction(tr("&Redo"), QKeySequence::Redo, m_controller, &DocumentController::redo);
    edit->addSeparator();
    // The platform's keys (Cmd+X, C, V on macOS; Ctrl elsewhere): Ctrl+C and Ctrl+V are Blender's
    // too, and Blender's Ctrl+X deletes, as Cut does. In edit mode Ctrl+X stays Dissolve: Cut is
    // disabled there, so the two never compete.
    m_cut = edit->addAction(tr("Cu&t"), QKeySequence::Cut, this, [this] { copy(true); });
    m_copy = edit->addAction(tr("&Copy"), QKeySequence::Copy, this, [this] { copy(false); });
    m_paste = edit->addAction(tr("&Paste"), QKeySequence::Paste, this, &MainWindow::paste);
    edit->addSeparator();
    // Blender's F9, and Option-Command-L (for "last") as F-keys take fn on a MacBook.
    edit->addAction(tr("Adjust &Last Operation"), this, [this] {
        if (m_adjust)
            m_adjust->focusFirstField();
    })->setShortcuts(keysFor({QKeySequence(Qt::Key_F9)}, {QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_L)}));
    connect(QGuiApplication::clipboard(), &QClipboard::dataChanged, this, &MainWindow::updateActions);
    connect(qApp, &QApplication::focusChanged, this, &MainWindow::updateActions);

    addCommandActions();
    // Submenus with shortcuts of their own pop up at the pointer, as Blender's M does for merge.
    for (const mishmesh::MenuInfo& info : m_controller->document().menus()) {
        QMenu* menu = m_menus.value(mishmesh::toQString(info.path));
        if (!menu)
            continue;
        QList<QKeySequence> shortcuts;
        for (const rust::String& shortcut : info.shortcuts)
            shortcuts << QKeySequence(mishmesh::toQString(shortcut));
        auto* popup = new QAction(this);
        popup->setShortcuts(shortcuts);
        addAction(popup);
        // Its key works only while its menu has something to run, so it never clashes with a
        // command's key of another mode (Apply's Ctrl+A, edit mode's Select All).
        m_popups.insert(menu, popup);
        connect(popup, &QAction::triggered, this, [menu] {
            const QList<QAction*> actions = menu->actions();
            if (std::any_of(actions.begin(), actions.end(), [](QAction* a) { return a->isEnabled(); }))
                menu->popup(QCursor::pos());
        });
    }

    auto* view = menuBar()->addMenu(tr("&View"));
    m_commandMenusBefore = view->menuAction();
    view->addAction(m_leftPanel);
    view->addAction(m_rightPanel);
    view->addAction(m_bottomPanel);
    // Each of the bottom panel's views, shown in it: Blender's editor keys (Shift+F12 the dope
    // sheet and timeline, Shift+F1 the file and asset browser, Shift+F4 the Python console) and
    // Option-Command-1, 2, 3 in the panel's order, as Xcode's inspector tabs.
    for (int i = 0; i < m_bottomChooser->count(); ++i) {
        auto* action = view->addAction(m_bottomChooser->itemText(i), this, [this, i] {
            m_bottomChooser->setCurrentIndex(i);
            m_bottomPanel->setChecked(true);
        });
        const QString name = m_bottomChooser->itemText(i);
        QList<QKeySequence> blender;
        if (name == tr("Timeline"))
            blender << QKeySequence(Qt::SHIFT | Qt::Key_F12);
        else if (name == tr("Assets"))
            blender << QKeySequence(Qt::SHIFT | Qt::Key_F1);
        else if (name == tr("Python"))
            blender << QKeySequence(Qt::SHIFT | Qt::Key_F4);
        QList<QKeySequence> mac;
        if (i < 9)
            mac << QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key(Qt::Key_1 + i));
        const QList<QKeySequence> keys = keysFor(blender, mac);
        action->setShortcuts(keys);
        QStringList shown;
        for (const QKeySequence& key : keys)
            shown << key.toString(QKeySequence::NativeText);
        m_bottomChooser->setItemData(i, shown.join(QStringLiteral("  ")), ShortcutRole);
    }
    // The list is as wide as a name and its shortcuts side by side, with room between: a combo
    // box's list is otherwise only as wide as the box.
    {
        const QFontMetrics metrics(m_bottomChooser->view()->font());
        int widest = 0;
        for (int i = 0; i < m_bottomChooser->count(); ++i)
            widest = std::max(widest, metrics.horizontalAdvance(m_bottomChooser->itemText(i))
                                          + metrics.horizontalAdvance(m_bottomChooser->itemData(i, ShortcutRole).toString()));
        m_bottomChooser->view()->setMinimumWidth(widest + 72);
    }
    view->addSeparator();
    if (m_viewports) {
        auto* layouts = view->addMenu(tr("&Layout"));
        auto* layoutGroup = new QActionGroup(this);
        for (const auto& [layout, text] : {std::pair{ViewportArea::Single, tr("&Single")},
                                           std::pair{ViewportArea::SideBySide, tr("&Two Side by Side")},
                                           std::pair{ViewportArea::Quad, tr("&Four")}}) {
            auto* action = layouts->addAction(text);
            action->setCheckable(true);
            action->setChecked(layout == m_viewports->viewportLayout());
            layoutGroup->addAction(action);
            connect(action, &QAction::triggered, m_viewports,
                    [this, layout] { m_viewports->setViewportLayout(layout); });
            connect(m_viewports, &ViewportArea::layoutChanged, action,
                    [action, layout](ViewportArea::Layout shown) { action->setChecked(shown == layout); });
        }
        // Where the active viewport looks from: Blender's numpad keys, and Option with the number
        // row in the same layout for keyboards without a numpad (Shift for the opposite side,
        // as Blender's Ctrl).
        auto* viewpoint = view->addMenu(tr("&Viewpoint"));
        const auto key = [](Qt::Key key, Qt::KeyboardModifiers modifiers) {
            return QKeySequence(QKeyCombination(modifiers, key));
        };
        for (const auto& [axis, text, digit, opposite] :
             {std::tuple{QStringLiteral("Front"), tr("&Front"), Qt::Key_1, false},
              std::tuple{QStringLiteral("Back"), tr("&Back"), Qt::Key_1, true},
              std::tuple{QStringLiteral("Right"), tr("&Right"), Qt::Key_3, false},
              std::tuple{QStringLiteral("Left"), tr("&Left"), Qt::Key_3, true},
              std::tuple{QStringLiteral("Top"), tr("&Top"), Qt::Key_7, false},
              std::tuple{QStringLiteral("Bottom"), tr("B&ottom"), Qt::Key_7, true}}) {
            auto* action = viewpoint->addAction(text, this, [this, axis] { m_viewports->activeViewport()->viewFrom(axis); });
            action->setShortcuts({key(digit, opposite ? Qt::AltModifier | Qt::ShiftModifier : Qt::AltModifier),
                                  key(digit, opposite ? Qt::KeypadModifier | Qt::MetaModifier : Qt::KeypadModifier)});
        }
        viewpoint->addSeparator();
        // Framing: Blender's numpad period and Home, and F as Unity and Unreal frame the
        // selection; orbiting around the selection (Blender has no key for it) on Option+F.
        m_frame = viewpoint->addAction(tr("Frame &Selected"), this,
                                       [this] { m_viewports->activeViewport()->frameSelection(); });
        m_frame->setShortcuts({QKeySequence(Qt::Key_F), key(Qt::Key_Period, Qt::KeypadModifier)});
        viewpoint->addAction(tr("Frame &All"), this, [this] { m_viewports->activeViewport()->frameScene(); })
            ->setShortcuts(keysFor({QKeySequence(Qt::Key_Home)}, {QKeySequence(Qt::SHIFT | Qt::Key_F)}));
        viewpoint->addAction(tr("Orbit Around Se&lection"), this,
                             [this] { m_viewports->activeViewport()->centerOnSelection(); })
            ->setShortcut(QKeySequence(Qt::ALT | Qt::Key_F));
        // Fly mode (ADR-0057): Blender's Shift+` (~ on layouts where that's the key; macOS reports
        // it as Shift+~), and Option+Shift+F as the Mac-native one, beside Option+F's orbit around
        // the selection, shown in the menu on the Mac.
        viewpoint->addAction(tr("F&ly"), this, [this] { m_viewports->activeViewport()->startFly(); })
            ->setShortcuts(keysFor({QKeySequence(Qt::SHIFT | Qt::Key_QuoteLeft), QKeySequence(Qt::Key_AsciiTilde),
                                    QKeySequence(Qt::SHIFT | Qt::Key_AsciiTilde)},
                                   {key(Qt::Key_F, Qt::AltModifier | Qt::ShiftModifier)}));
        // The views are native windows, so files dropped on them don't reach this window's
        // dropEvent: they hand on the glTF ones.
        for (int i = 0; i < 4; ++i)
            connect(m_viewports->viewport(i), &ViewportWindow::fileDropped, this, &MainWindow::openDropped);
        for (int i = 0; i < 4; ++i)
            connect(m_viewports->viewport(i), &ViewportWindow::flyingChanged, this, [this](bool flying) {
                if (flying)
                    statusBar()->showMessage(
                        tr("Fly: W A S D to move, Q E down and up, the pointer to look, the wheel for speed, "
                           "Shift faster, Option slower. Click or Return to keep, Esc to go back."));
                else
                    statusBar()->clearMessage();
            });
        // How dragging orbits every view (ADR-0056), a choice remembered between sessions as
        // Blender's Orbit Method preference: the turntable (the default) keeps +Y up, the arcball
        // tumbles and rolls.
        {
            auto* method = viewpoint->addMenu(tr("Orbit &Method"));
            auto* group = new QActionGroup(method);
            const bool arcball = QSettings().value(QStringLiteral("arcballOrbit"), false).toBool();
            for (const auto& [text, tip, on] :
                 {std::tuple{tr("&Turntable"), tr("Dragging turns the view about the up axis, keeping +Y up"), false},
                  std::tuple{tr("&Arcball"),
                             tr("Dragging tumbles the view freely, rolling it near the edges of the view"), true}}) {
                auto* action = method->addAction(text, this, [this, on] {
                    QSettings().setValue(QStringLiteral("arcballOrbit"), on);
                    for (int i = 0; i < 4; ++i)
                        m_viewports->viewport(i)->setArcball(on);
                });
                action->setCheckable(true);
                action->setToolTip(tip);
                action->setChecked(on == arcball);
                group->addAction(action);
            }
            method->setToolTipsVisible(true);
            for (int i = 0; i < 4; ++i)
                m_viewports->viewport(i)->setArcball(arcball);
        }
        viewpoint->addSeparator();
        auto* orthographic = viewpoint->addAction(tr("&Orthographic"), this, [this](bool on) {
            m_viewports->activeViewport()->lookThrough(0);
            m_viewports->activeViewport()->setOrthographic(on);
        });
        orthographic->setCheckable(true);
        orthographic->setShortcuts({key(Qt::Key_5, Qt::AltModifier), key(Qt::Key_5, Qt::KeypadModifier)});
        auto* camera = viewpoint->addAction(tr("Look Through &Camera"), this, [this] {
            ViewportWindow* viewport = m_viewports->activeViewport();
            // Again, back to the view's own camera.
            viewport->lookThrough(viewport->lookingThrough() ? 0 : m_viewports->cameraToLookThrough());
        });
        camera->setShortcuts({key(Qt::Key_0, Qt::AltModifier), key(Qt::Key_0, Qt::KeypadModifier)});
        // Blender's Ctrl+Alt+Numpad 0 (Cmd+Option+0 on macOS): the active camera moves to the
        // view, which then looks through it.
        auto* align = viewpoint->addAction(tr("&Align Active Camera to View"), this, [this] {
            ViewportWindow* viewport = m_viewports->activeViewport();
            viewport->lookThrough(0);
            viewport->placeAtTarget();
            if (m_controller->run(QStringLiteral("camera.align_to_view"))) {
                const rust::Vec<uint64_t> selection = m_controller->document().selection();
                if (!selection.empty())
                    viewport->lookThrough(selection.back());
            }
        });
        align->setShortcuts({key(Qt::Key_0, Qt::ControlModifier | Qt::AltModifier),
                             key(Qt::Key_0, Qt::KeypadModifier | Qt::ControlModifier | Qt::AltModifier)});
        m_commands.insert(QStringLiteral("camera.align_to_view"), align);
        const auto syncViewpoint = [this, orthographic] {
            orthographic->setChecked(m_viewports->activeViewport()->isOrthographic());
        };
        connect(viewpoint, &QMenu::aboutToShow, this, syncViewpoint);
        syncViewpoint();
        // View toggles follow whichever viewport is active.
        auto addToggle = [this, view](const QString& text, bool (ViewportWindow::*get)() const,
                                      void (ViewportWindow::*set)(bool)) -> QAction* {
            auto* action = view->addAction(text);
            action->setCheckable(true);
            action->setChecked((m_viewports->activeViewport()->*get)());
            connect(action, &QAction::toggled, this,
                    [this, set](bool on) { (m_viewports->activeViewport()->*set)(on); });
            connect(m_viewports, &ViewportArea::activeViewportChanged, action,
                    [action, get](ViewportWindow* viewport) { action->setChecked((viewport->*get)()); });
            return action;
        };
        addToggle(tr("&Grid"), &ViewportWindow::isGridVisible, &ViewportWindow::setGridVisible);
        view->addSeparator();
        // As Blender's wireframe overlay and wireframe shading (Shift+Z), and a UV checker on
        // every surface for judging UV layouts. No Mac convention exists for these.
        addToggle(tr("&Wireframe"), &ViewportWindow::wireframe, &ViewportWindow::setWireframe)
            ->setShortcut(key(Qt::Key_W, Qt::AltModifier | Qt::ShiftModifier));
        addToggle(tr("Wireframe &Only"), &ViewportWindow::wireframeOnly, &ViewportWindow::setWireframeOnly)
            ->setShortcut(key(Qt::Key_Z, Qt::ShiftModifier));
        addToggle(tr("&UV Checker"), &ViewportWindow::uvChecker, &ViewportWindow::setUvChecker);
        view->addSeparator();
        // As Blender's Material Preview: the scene's own lights and the studio, separately.
        addToggle(tr("Scene &Lights"), &ViewportWindow::sceneLights, &ViewportWindow::setSceneLights);
        addToggle(tr("&Environment Light"), &ViewportWindow::studioEnvironment,
                  &ViewportWindow::setStudioEnvironment);
        // As Blender's World background in Material Preview: the environment behind the scene,
        // per view. Dropping an HDR image on the window turns it on.
        m_environmentBackground = addToggle(tr("Environment &Background"), &ViewportWindow::environmentBackground,
                                            &ViewportWindow::setEnvironmentBackground);
        // What the environment is: the built-in studio, or an HDR image (viewing state,
        // remembered between sessions rather than saved in the file).
        auto* environment = view->addMenu(tr("Environment &Image"));
        m_environmentStudio = environment->addAction(tr("Studio"));
        m_environmentStudio->setCheckable(true);
        m_environmentImage = environment->addAction(QString());
        m_environmentImage->setCheckable(true);
        environment->addSeparator();
        auto* load = environment->addAction(tr("Load HDRI…"));
        connect(m_environmentStudio, &QAction::triggered, this, [this] { useEnvironment(QString()); });
        connect(m_environmentImage, &QAction::triggered, this, &MainWindow::showEnvironment);
        connect(load, &QAction::triggered, this, [this] {
            const QString path = QFileDialog::getOpenFileName(this, tr("Load HDRI"), QString(),
                                                              tr("HDR Images (*.hdr *.exr)"));
            if (!path.isEmpty())
                useEnvironment(path);
        });
        showEnvironment();
        if (const QString path = QSettings().value(QStringLiteral("environmentImage")).toString();
            !path.isEmpty() && QFileInfo::exists(path))
            useEnvironment(path);
        view->addSeparator();
        // KHR_materials_variants: which variant every viewport shows (viewing state, not saved).
        // Physics (ADR-0029): simulating the rigid bodies as viewing state, and keeping the result.
        {
            auto* physics = menuAt(QStringLiteral("Physics"));
            m_simulate = physics->addAction(tr("&Simulate"));
            m_simulate->setCheckable(true);
            // Blender has no key for this; Option-Command-P on the Mac.
            m_simulate->setShortcut(QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_P));
            m_simulate->setToolTip(tr("Simulate Physics (%1)").arg(m_simulate->shortcut().toString(QKeySequence::NativeText)));
            connect(m_simulate, &QAction::toggled, this, &MainWindow::setSimulating);
            physics->addAction(tr("&Apply Simulation"), this, [this] {
                m_controller->run(QStringLiteral("physics.apply"));
                m_simulate->setChecked(false);
            });
            physics->addAction(tr("&Restart Simulation"), this, [this] {
                m_controller->edit([](mishmesh::Document& document) { document.physics_start(); });
                m_simulate->setChecked(true);
            });
            m_physicsTimer = new QTimer(this);
            m_physicsTimer->setInterval(16);
            m_physicsClock = new QElapsedTimer;
            connect(m_physicsTimer, &QTimer::timeout, this, [this] {
                const float seconds = float(m_physicsClock->restart()) / 1000.0f;
                m_controller->edit([seconds](mishmesh::Document& document) { document.physics_step(seconds); });
            });
            connect(m_controller, &DocumentController::documentReplaced, this, [this] { m_simulate->setChecked(false); });
        }
        m_variants = view->addMenu(tr("Material &Variant"));
        connect(m_controller, &DocumentController::changed, this,
                [this](bool document, bool, bool, bool shown) {
                    if (document || shown)
                        updateVariants();
                });
        connect(m_controller, &DocumentController::documentReplaced, this, &MainWindow::updateVariants);
        updateVariants();
    }

    auto* help = menuBar()->addMenu(tr("&Help"));
    auto* about = help->addAction(tr("&About MishMesh"), this, [this] {
        QMessageBox::about(this, tr("About MishMesh"),
                           tr("MishMesh %1\nCore %2")
                               .arg(QApplication::applicationVersion(), mishmesh::toQString(mishmesh::version_string())));
    });
    about->setMenuRole(QAction::AboutRole);
}

void MainWindow::updateVariants()
{
    if (!m_variants)
        return;
    const mishmesh::Document& document = m_controller->document();
    QList<std::pair<quint64, QString>> items{{0, tr("Default")}};
    int unnamed = 0;
    for (const mishmesh::VariantInfo& variant : document.material_variants()) {
        const QString name = mishmesh::toQString(variant.name);
        items.append({variant.id, name.isEmpty() ? tr("Variant %1").arg(++unnamed) : name});
    }
    // Rebuilt only when the list changes: picking a variant lands here from inside its action's
    // signal, which mustn't delete the action.
    if (items != m_variantItems) {
        m_variantItems = items;
        m_variants->clear();
        m_variants->setEnabled(items.size() > 1);
        auto* group = new QActionGroup(m_variants);
        for (const auto& [id, text] : items) {
            auto* action = m_variants->addAction(text);
            action->setCheckable(true);
            action->setData(id);
            group->addAction(action);
            connect(action, &QAction::triggered, this, [this, id] {
                m_controller->run(QStringLiteral("variant.show"),
                                  {{"variant", id == 0 ? QJsonValue() : QJsonValue(QString::number(id))}});
            });
            if (id == 0)
                m_variants->addSeparator();
        }
    }
    const quint64 shown = document.shown_variant();
    QString shownName = items.first().second;
    for (QAction* action : m_variants->actions()) {
        if (!action->isCheckable())
            continue;
        action->setChecked(action->data().toULongLong() == shown);
        if (action->isChecked())
            shownName = action->text();
    }
    if (m_variantButton) {
        m_variantButton->setEnabled(items.size() > 1);
        m_variantButton->setToolTip(items.size() > 1 ? tr("Material Variant: %1").arg(shownName)
                                                     : tr("Material Variant (the document has none)"));
    }
}

QMenu* MainWindow::menuAt(const QString& path)
{
    QMenu*& menu = m_menus[path];
    if (!menu) {
        const qsizetype slash = path.lastIndexOf(u'/');
        if (slash >= 0) {
            menu = menuAt(path.left(slash))->addMenu(path.mid(slash + 1));
        } else {
            // Menus that commands add later (from Python) go before View and Help, like the rest.
            menu = new QMenu(path, this);
            if (m_commandMenusBefore)
                menuBar()->insertMenu(m_commandMenusBefore, menu);
            else
                menuBar()->addMenu(menu);
        }
    }
    return menu;
}

void MainWindow::addCommandActions()
{
    // Every registered command with a menu gets an action; menus and shortcuts come from the core.
    // A menu path such as "Mesh/Merge" is a submenu. Commands that already have one keep it.
    for (const mishmesh::CommandInfo& info : m_controller->document().commands()) {
        const QString id = mishmesh::toQString(info.id);
        if (info.menu.empty() || m_commands.contains(id))
            continue;
        QMenu* menu = menuAt(mishmesh::toQString(info.menu));
        auto* action = menu->addAction(mishmesh::toQString(info.label));
        QList<QKeySequence> shortcuts;
        for (const rust::String& shortcut : info.shortcuts) {
            // Tab stays with focus navigation; the viewport handles it itself.
            if (shortcut != "Tab")
                shortcuts << QKeySequence(mishmesh::toQString(shortcut));
        }
        action->setShortcuts(shortcuts);
        // Some commands are modal tools in the viewport (inset follows the mouse); the rest run.
        connect(action, &QAction::triggered, this, [this, id] {
            if (!m_viewports) {
                m_controller->run(id);
                return;
            }
            ViewportWindow* viewport = m_viewports->activeViewport();
            if (viewport->startTool(id))
                return;
            // New objects go where the active view looks.
            viewport->placeAtTarget();
            m_controller->run(id);
        });
        m_commands.insert(id, action);
    }
}

void MainWindow::startPython()
{
    if (!mishmesh::python_available())
        return;
    // MISHMESH_PYTHONPATH adds module directories, PySide6's for instance, ahead of the defaults.
    rust::Vec<rust::String> paths;
    QStringList folders = qEnvironmentVariable("MISHMESH_PYTHONPATH").split(QDir::listSeparator(), Qt::SkipEmptyParts);
#ifdef MISHMESH_DEV_PYTHON_PATH
    folders << QStringLiteral(MISHMESH_DEV_PYTHON_PATH) << QStringLiteral(MISHMESH_DEV_PYSIDE6_PATH);
#endif
    for (const QString& folder : folders) {
        if (QDir(folder).exists())
            paths.push_back(rust::String(mishmesh::utf8(folder)));
    }
    try {
        mishmesh::python_start(m_controller->document(), std::move(paths));
    } catch (const rust::Error& e) {
        qWarning("python: %s", e.what());
        return;
    }

    // mishmesh_qt wraps this window for PySide6 extensions (it reads the address from here).
    try {
        mishmesh::python_exec(mishmesh::utf8(
            QStringLiteral("import mishmesh\nmishmesh._qt_main_window = %1").arg(reinterpret_cast<quintptr>(this))));
    } catch (const rust::Error& e) {
        qWarning("python: %s", e.what());
    }

    m_console = new PythonConsole(this);
    connect(m_console, &PythonConsole::ran, this, [this] {
        m_controller->refresh();
        addCommandActions();
        updateActions();
    });
    connect(m_controller, &DocumentController::documentReplaced, this,
            [this] { mishmesh::python_set_document(m_controller->document()); });
    // Python widgets and callbacks change the document, and register commands, outside any of
    // our calls: catch up whenever the event loop goes idle.
    connect(QAbstractEventDispatcher::instance(), &QAbstractEventDispatcher::aboutToBlock, this, [this] {
        m_controller->refreshIfChanged();
        const quint64 version = mishmesh::python_commands_version();
        if (version != m_pythonCommands) {
            m_pythonCommands = version;
            addCommandActions();
            updateActions();
        }
    });

    // Startup scripts, in name order: MISHMESH_SCRIPTS, or "scripts" in the app's data folder.
    QString folder = qEnvironmentVariable("MISHMESH_SCRIPTS");
    if (folder.isEmpty())
        folder = QStandardPaths::writableLocation(QStandardPaths::AppDataLocation) + QStringLiteral("/scripts");
    const QDir scripts(folder);
    for (const QString& name : scripts.entryList({QStringLiteral("*.py")}, QDir::Files, QDir::Name)) {
        const QString path = scripts.filePath(name);
        try {
            mishmesh::python_run_file(mishmesh::utf8(path));
            m_console->print(tr("Ran %1").arg(path));
        } catch (const rust::Error& e) {
            m_console->print(QString::fromUtf8(e.what()));
            qWarning("python: %s failed:\n%s", qUtf8Printable(path), e.what());
        }
    }
    m_controller->refresh();
}

void MainWindow::buildPanels()
{
    // Like Xcode's: the side panels run the window's full height, the bottom one sits under the
    // viewport.
    setCorner(Qt::TopLeftCorner, Qt::LeftDockWidgetArea);
    setCorner(Qt::BottomLeftCorner, Qt::LeftDockWidgetArea);
    setCorner(Qt::TopRightCorner, Qt::RightDockWidgetArea);
    setCorner(Qt::BottomRightCorner, Qt::RightDockWidgetArea);

    const auto addPanel = [this](const QString& name, const QString& title, QWidget* widget,
                                 Qt::DockWidgetArea area) {
        auto* dock = new QDockWidget(title, this);
        dock->setObjectName(name);
        dock->setWidget(widget);
        // Fixed in place, without a title bar: the toolbar and the keyboard show and hide it.
        dock->setFeatures(QDockWidget::NoDockWidgetFeatures);
        dock->setTitleBarWidget(new QWidget(dock));
        addDockWidget(area, dock);
        return dock;
    };
    // Every panel has the window's background: lists drop their darker base and their frames.
    const auto panelBackground = [](QWidget* panel) {
        for (QAbstractScrollArea* area : panel->findChildren<QAbstractScrollArea*>()) {
            area->setFrameShape(QFrame::NoFrame);
            QPalette palette = area->palette();
            palette.setColor(QPalette::Base, palette.color(QPalette::Window));
            area->setPalette(palette);
        }
    };

    // Left: the outliner.
    auto* outliner = new OutlinerPanel(*m_controller, this);
    panelBackground(outliner);
    auto* leftDock = addPanel(QStringLiteral("Outliner"), tr("Outliner"), outliner, Qt::LeftDockWidgetArea);

    // Right: the properties.
    m_properties = new PropertiesPanel(*m_controller, m_previews, this);
    auto* rightDock = addPanel(QStringLiteral("Properties"), tr("Properties"), m_properties, Qt::RightDockWidgetArea);
    connect(outliner, &OutlinerPanel::componentChosen, m_properties, &PropertiesPanel::inspectAsset);
    // No narrower than their rows fit: three number fields side by side beside a label in the
    // properties, a name beside its icon in the outliner.
    leftDock->setMinimumWidth(180);
    rightDock->setMinimumWidth(300);
    resizeDocks({leftDock, rightDock}, {260, 340}, Qt::Horizontal);

    // Bottom: the timeline, the assets or the Python console, chosen from a menu, and a button
    // that hides the panel.
    auto* bottom = new QWidget(this);
    auto* bottomLayout = new QVBoxLayout(bottom);
    bottomLayout->setContentsMargins(8, 6, 8, 0);
    bottomLayout->setSpacing(4);
    m_bottomChooser = new QComboBox(bottom);
    m_bottomChooser->setAttribute(Qt::WA_MacSmallSize);
    m_bottomChooser->setSizeAdjustPolicy(QComboBox::AdjustToContents);
    auto* hide = new QToolButton(bottom);
    inspectorstyle::flat(hide);
    // The header: the view menu, the view's own controls (the assets' filters), the hide button.
    auto* accessories = new QStackedWidget(bottom);
    auto* bottomHeader = new QHBoxLayout;
    bottomHeader->addWidget(m_bottomChooser);
    bottomHeader->addStretch();
    bottomHeader->addWidget(accessories);
    bottomHeader->addWidget(hide);
    bottomLayout->addLayout(bottomHeader);
    m_bottomViews = new QStackedWidget(bottom);
    bottomLayout->addWidget(m_bottomViews, 1);
    const auto addView = [this, accessories, bottom](const QString& name, QWidget* view, QWidget* accessory) {
        m_bottomChooser->addItem(name);
        m_bottomViews->addWidget(view);
        accessories->addWidget(accessory ? accessory : new QWidget(bottom));
    };
    auto* timeline = new TimelinePanel(*m_controller, bottom);
    m_timeline = timeline;
    addView(tr("Timeline"), timeline, timeline->controls());
    // The content browser (ADR-0020): a grid of the file's objects, dragged onto properties.
    auto* browser = new ContentBrowserPanel(*m_controller, *m_previews, bottom);
    m_browser = browser;
    connect(browser, &ContentBrowserPanel::assetChosen, m_properties, &PropertiesPanel::inspectAsset);
    connect(browser, &ContentBrowserPanel::assetChosen, this, &MainWindow::updateActions);
    connect(browser, &ContentBrowserPanel::animationOpened, this, [this] {
        m_bottomChooser->setCurrentIndex(m_bottomChooser->findText(tr("Timeline")));
    });
    addView(tr("Assets"), browser, browser->filters());
    if (m_console)
        addView(tr("Python"), m_console, nullptr);
    panelBackground(bottom);
    // After the theme's own delegate, which polishing gives combo boxes.
    m_bottomChooser->ensurePolished();
    m_bottomChooser->setItemDelegate(new ShortcutDelegate(m_bottomChooser));
    connect(m_bottomChooser, &QComboBox::currentIndexChanged, m_bottomViews, &QStackedWidget::setCurrentIndex);
    connect(m_bottomChooser, &QComboBox::currentIndexChanged, accessories, &QStackedWidget::setCurrentIndex);
    // The header takes the shown view's controls' width, not the widest view's: a stack sizes
    // to its largest page, and the bottom panel's minimum width (the Timeline's controls) would
    // squeeze the side panels even while the assets show.
    const auto sizeToCurrent = [accessories](int current) {
        for (int i = 0; i < accessories->count(); ++i) {
            const auto policy = i == current ? QSizePolicy::Preferred : QSizePolicy::Ignored;
            accessories->widget(i)->setSizePolicy(policy, policy);
        }
        accessories->updateGeometry();
    };
    connect(accessories, &QStackedWidget::currentChanged, accessories, sizeToCurrent);
    sizeToCurrent(accessories->currentIndex());
    // The assets show first.
    m_bottomChooser->setCurrentIndex(m_bottomChooser->findText(tr("Assets")));
    bottom->setObjectName(QStringLiteral("BottomPanel"));
    auto* bottomDock = addPanel(QStringLiteral("Bottom"), tr("Bottom Panel"), bottom, Qt::BottomDockWidgetArea);
    resizeDocks({bottomDock}, {190}, Qt::Vertical);
    // The lines between the panels and the views grab a few points either side of them.
    auto* grips = new DockGrips(this);
    grips->add(leftDock, Qt::LeftDockWidgetArea);
    grips->add(rightDock, Qt::RightDockWidgetArea);
    grips->add(bottomDock, Qt::BottomDockWidgetArea);

    // Command-key shortcuts, as in Xcode (Cmd+0, Cmd+Option+0, Cmd+Shift+Y), plus the Mac's Show
    // Sidebar (Ctrl+Cmd+S).
    const auto toggle = [this](QDockWidget* dock, const QString& show, const QString& hide,
                               const QList<QKeySequence>& keys) {
        // Docks that can't be closed ignore their own toggle action (it closes them).
        auto* action = new QAction(this);
        action->setCheckable(true);
        action->setChecked(true);
        action->setShortcuts(keys);
        QStringList shortcuts;
        for (const QKeySequence& key : keys)
            shortcuts << key.toString(QKeySequence::NativeText);
        const auto label = [action, show, hide, shortcuts](bool shown) {
            action->setText(shown ? hide : show);
            action->setToolTip(QStringLiteral("%1 (%2)").arg(shown ? hide : show, shortcuts.join(QStringLiteral(", "))));
        };
        label(true);
        connect(action, &QAction::toggled, dock, &QDockWidget::setVisible);
        connect(action, &QAction::toggled, action, label);
        return action;
    };
    m_leftPanel = toggle(leftDock, tr("Show Outliner"), tr("Hide Outliner"),
                         {QKeySequence(Qt::CTRL | Qt::Key_0), QKeySequence(Qt::META | Qt::CTRL | Qt::Key_S)});
    m_rightPanel = toggle(rightDock, tr("Show Properties"), tr("Hide Properties"),
                          {QKeySequence(Qt::CTRL | Qt::ALT | Qt::Key_0)});
    m_bottomPanel = toggle(bottomDock, tr("Show Bottom Panel"), tr("Hide Bottom Panel"),
                           {QKeySequence(Qt::CTRL | Qt::SHIFT | Qt::Key_Y)});
    connect(hide, &QToolButton::clicked, m_bottomPanel, &QAction::trigger);
    hide->setToolTip(m_bottomPanel->toolTip());
    // As the toolbar's side panel toggles: the panel's own symbol, the toolbar buttons' size.
    hide->setIconSize(QSize(16, 16));
    hide->setFixedSize(28, 28);
    if (const QIcon icon = inspectorstyle::symbol(QStringLiteral("rectangle.bottomthird.inset.filled")); !icon.isNull())
        hide->setIcon(icon);
    else
        hide->setText(tr("Hide"));
    // Hidden, the panel comes back from the same corner, drawn in the bottom right view.
    if (m_viewports) {
        connect(m_bottomPanel, &QAction::toggled, m_viewports, [this](bool shown) { m_viewports->setBottomPanelHidden(!shown); });
        connect(m_viewports, &ViewportArea::bottomPanelRequested, m_bottomPanel, &QAction::trigger);
        connect(m_viewports, &ViewportArea::contextMenuRequested, this, &MainWindow::viewportMenu);
    }
}

void MainWindow::buildToolBar()
{
    auto* toolBar = addToolBar(tr("Toolbar"));
    toolBar->setObjectName(QStringLiteral("Toolbar"));
    toolBar->setMovable(false);
    toolBar->setFloatable(false);
    toolBar->setToolButtonStyle(Qt::ToolButtonIconOnly);
    toolBar->setIconSize(QSize(16, 16));
#ifdef Q_OS_MACOS
    // In the title bar's row, after the traffic lights; dragging its empty space moves the window.
    if (const macwindow::TitleBar titleBar = macwindow::unifyTitleBar(this); titleBar.height > 0) {
        setAttribute(Qt::WA_ContentsMarginsRespectsSafeArea, false);
        toolBar->setFixedHeight(titleBar.height);
        auto* lights = new QWidget(toolBar);
        lights->setFixedWidth(titleBar.leading);
        lights->setAttribute(Qt::WA_TransparentForMouseEvents);
        toolBar->addWidget(lights);
        toolBar->installEventFilter(this);
        m_titleBar = toolBar;
    }
#endif
    const auto symbol = [](const QString& name) { return inspectorstyle::symbol(name); };
    // The side panels' toggles as plain buttons: native ones don't stay pressed while their panel
    // shows. The View menu's checkable actions keep the shortcuts.
    const auto panelButton = [toolBar, symbol](QAction* toggle, const QString& icon) {
        auto* button = toolBar->addAction(toggle->text(), toggle, &QAction::trigger);
        button->setIcon(symbol(icon));
        button->setToolTip(toggle->toolTip());
        connect(toggle, &QAction::changed, button, [button, toggle] { button->setToolTip(toggle->toolTip()); });
    };
    const auto spacer = [toolBar] {
        auto* space = new QWidget(toolBar);
        space->setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Preferred);
        // Empty space is title bar: presses go straight to the toolbar, which moves the window.
        space->setAttribute(Qt::WA_TransparentForMouseEvents);
        toolBar->addWidget(space);
    };

    panelButton(m_leftPanel, QStringLiteral("sidebar.left"));
    toolBar->addSeparator();

    // The menus' tools as buttons on the tool shelf: in object mode adding and deleting, in edit
    // mode the modelling tools. Each runs its menu command, modal tools starting from the active
    // view's centre.
    const auto commandButton = [this, symbol](QToolBar* toolBar, const QString& id, const QString& icon,
                                              QMenu* menu = nullptr) {
        QAction* command = m_commands.value(id);
        auto* button = toolBar->addAction(command ? command->text() : menu->title().remove(u'&'));
        if (const QIcon i = symbol(icon); !i.isNull())
            button->setIcon(i);
        else if (auto* tool = qobject_cast<QToolButton*>(toolBar->widgetForAction(button)))
            tool->setToolButtonStyle(Qt::ToolButtonTextOnly);
        if (command) {
            const QString key = command->shortcut().toString(QKeySequence::NativeText);
            button->setToolTip(key.isEmpty() ? command->text() : QStringLiteral("%1 (%2)").arg(command->text(), key));
            connect(button, &QAction::triggered, command, &QAction::trigger);
            const auto sync = [button, command] { button->setEnabled(command->isEnabled()); };
            connect(command, &QAction::changed, button, sync);
            sync();
        } else if (menu) {
            button->setToolTip(button->text());
            button->setMenu(menu);
            if (auto* tool = qobject_cast<QToolButton*>(toolBar->widgetForAction(button)))
                tool->setPopupMode(QToolButton::InstantPopup);
        }
        return button;
    };
    // Without a viewport (no GPU) the tools stay in the toolbar.
    QToolBar* shelf = m_toolShelf ? m_toolShelf : toolBar;
    if (QMenu* add = m_menus.value(QStringLiteral("Add")))
        m_objectTools << commandButton(shelf, QString(), QStringLiteral("plus"), add);
    m_objectTools << commandButton(shelf, QStringLiteral("node.delete"), QStringLiteral("trash"));
    // In edit mode selecting by area (B, C), then Blender's modelling tools, grouped: growing the
    // selection's shape (E, I, Ctrl+B), cutting it finer or slicing it (Ctrl+R, K, bisect), and
    // removing (M, Ctrl+X, X).
    const auto group = [shelf] { return shelf->addSeparator(); };
    m_editTools << commandButton(shelf, QStringLiteral("mesh.select_box"), QStringLiteral("rectangle.dashed"))
                << commandButton(shelf, QStringLiteral("mesh.select_paint"), QStringLiteral("circle.dashed"))
                << group();
    // Proportional editing (O, ADR-0054): on or off, and its falloff from the arrow's menu. The
    // wheel sizes its radius during a gizmo drag.
    if (QAction* proportional = commandButton(shelf, QStringLiteral("mesh.proportional"),
                                              QStringLiteral("smallcircle.filled.circle"))) {
        proportional->setCheckable(true);
        if (QAction* command = m_commands.value(QStringLiteral("mesh.proportional")))
            connect(command, &QAction::changed, proportional,
                    [proportional, command] { proportional->setChecked(command->isChecked()); });
        // The button's own click runs the command, which updateActions shows as checked.
        connect(proportional, &QAction::triggered, proportional,
                [this, proportional] { proportional->setChecked(m_controller->document().checked_command("mesh.proportional")); });
        auto* falloffs = new QMenu(this);
        auto* falloffGroup = new QActionGroup(falloffs);
        const std::pair<const char*, QString> names[] = {
            {"smooth", tr("Smooth")},   {"sphere", tr("Sphere")}, {"root", tr("Root")},
            {"inverse_square", tr("Inverse Square")}, {"sharp", tr("Sharp")}, {"linear", tr("Linear")},
            {"constant", tr("Constant")},
        };
        for (const auto& [name, label] : names) {
            QAction* falloff = falloffs->addAction(label);
            falloff->setCheckable(true);
            falloff->setData(QString::fromLatin1(name));
            falloffGroup->addAction(falloff);
            connect(falloff, &QAction::triggered, this, [this, name = QString::fromLatin1(name)] {
                m_controller->run(QStringLiteral("proportional.set"), {{"falloff", name}});
            });
        }
        // Shows the falloff in effect when the menu opens.
        connect(falloffs, &QMenu::aboutToShow, this, [this, falloffs] {
            const QJsonObject state = QJsonDocument::fromJson(
                mishmesh::toQString(mishmesh::proportional_state(m_controller->document())).toUtf8()).object();
            for (QAction* falloff : falloffs->actions())
                falloff->setChecked(falloff->data().toString() == state[QStringLiteral("falloff")].toString());
        });
        proportional->setMenu(falloffs);
        // A click toggles it; holding the button or a right click opens the falloffs, as the
        // corner triangle shows, so the button is as square as the rest.
        if (auto* tool = qobject_cast<QToolButton*>(shelf->widgetForAction(proportional))) {
            tool->setPopupMode(QToolButton::DelayedPopup);
            tool->setContextMenuPolicy(Qt::CustomContextMenu);
            connect(tool, &QWidget::customContextMenuRequested, falloffs,
                    [tool, falloffs](const QPoint& at) { falloffs->popup(tool->mapToGlobal(at)); });
        }
        m_editTools << proportional;
    }
    m_editTools << group()
                << commandButton(shelf, QStringLiteral("mesh.extrude"), QStringLiteral("arrow.up.square"))
                << commandButton(shelf, QStringLiteral("mesh.inset"), QStringLiteral("square.dashed.inset.filled"))
                << commandButton(shelf, QStringLiteral("mesh.bevel"), QStringLiteral("rectangle.roundedtop"))
                << group()
                << commandButton(shelf, QStringLiteral("mesh.loop_cut"), QStringLiteral("rectangle.split.2x1"))
                << commandButton(shelf, QStringLiteral("mesh.knife"), QStringLiteral("scissors"))
                << commandButton(shelf, QStringLiteral("mesh.bisect"), QStringLiteral("square.split.diagonal"))
                << commandButton(shelf, QStringLiteral("mesh.subdivide"), QStringLiteral("square.grid.2x2"))
                << group();
    if (QMenu* merge = m_menus.value(QStringLiteral("Mesh/Merge")))
        m_editTools << commandButton(shelf, QString(), QStringLiteral("arrow.triangle.merge"), merge);
    m_editTools << commandButton(shelf, QStringLiteral("mesh.dissolve"), QStringLiteral("eraser"))
                << commandButton(shelf, QStringLiteral("mesh.delete"), QStringLiteral("trash"));
    // A fixed gap: the free space goes to the middle, for the status panel.
    if (shelf == toolBar)
        toolBar->addSeparator();

    // Object or edit mode, as Blender's mode menu; Tab switches too. The buttons run the same
    // commands as the Mesh menu, and show the mode in effect (updateActions).
    const auto run = [this](const QString& id) {
        if (QAction* action = m_commands.value(id); action && action->isEnabled())
            action->trigger();
        updateActions();
    };
    m_modeSwitch = new SegmentedControl(toolBar);
    m_modeSwitch->addSegment(QIcon(), tr("Object"), tr("Object Mode (Tab)"));
    m_modeSwitch->addSegment(QIcon(), tr("Edit"), tr("Edit Mode (Tab)"));
    // Brushes on the edited mesh: sculpting its shape, painting its skin weights.
    m_modeSwitch->addSegment(QIcon(), tr("Sculpt"), tr("Sculpt Mode: drag on the mesh to shape it (Ctrl carves, Shift smooths)"));
    m_modeSwitch->addSegment(QIcon(), tr("Weights"), tr("Weight Paint Mode: drag on the mesh to paint a joint's weights (Ctrl removes, Shift smooths)"));
    connect(m_modeSwitch, &SegmentedControl::activated, this, [this, run](int index) {
        const mishmesh::Document& document = m_controller->document();
        const bool editing = document.checked_command("mesh.edit");
        const bool sculpting = document.checked_command("mesh.sculpt");
        const bool painting = document.checked_command("mesh.weight_paint");
        switch (index) {
        case 0:
            if (editing)
                run(QStringLiteral("mesh.edit"));
            break;
        case 1:
            if (!editing)
                run(QStringLiteral("mesh.edit"));
            else if (sculpting)
                run(QStringLiteral("mesh.sculpt"));
            else if (painting)
                run(QStringLiteral("mesh.weight_paint"));
            break;
        case 2:
            if (!sculpting)
                run(QStringLiteral("mesh.sculpt"));
            break;
        case 3:
            if (!painting)
                run(QStringLiteral("mesh.weight_paint"));
            break;
        }
    });
    toolBar->addWidget(m_modeSwitch);

    // Which elements clicks select in edit mode: Blender's 1, 2 and 3.
    m_selectModes = new SegmentedControl(toolBar);
    const std::array selectModes{std::tuple{elementicon::Point, QStringLiteral("mesh.select_points"), tr("Vertex Select (1)")},
                                 std::tuple{elementicon::Edge, QStringLiteral("mesh.select_edges"), tr("Edge Select (2)")},
                                 std::tuple{elementicon::Face, QStringLiteral("mesh.select_faces"), tr("Face Select (3)")}};
    for (const auto& [kind, id, text] : selectModes)
        m_selectModes->addSegment(elementicon::icon(kind), text, text);
    connect(m_selectModes, &SegmentedControl::activated, this,
            [run, selectModes](int index) { run(std::get<1>(selectModes[index])); });
    m_selectModesItem = toolBar->addWidget(m_selectModes);

    // Sculpt Mode's brushes on the shelf, one checked, as Blender's toolbar has them.
    QToolBar* brushShelf = m_toolShelf ? m_toolShelf : toolBar;
    auto* sculptGroup = new QActionGroup(this);
    const std::array sculptTools{std::tuple{QStringLiteral("draw"), tr("Draw"), QStringLiteral("paintbrush.pointed")},
                                 std::tuple{QStringLiteral("inflate"), tr("Inflate"), QStringLiteral("circle.dashed.inset.filled")},
                                 std::tuple{QStringLiteral("smooth"), tr("Smooth"), QStringLiteral("drop")},
                                 std::tuple{QStringLiteral("flatten"), tr("Flatten"), QStringLiteral("rectangle.compress.vertical")},
                                 std::tuple{QStringLiteral("pinch"), tr("Pinch"), QStringLiteral("arrow.down.right.and.arrow.up.left")},
                                 std::tuple{QStringLiteral("grab"), tr("Grab"), QStringLiteral("hand.raised")}};
    for (const auto& [id, text, icon] : sculptTools) {
        QAction* tool = brushShelf->addAction(symbol(icon), text);
        tool->setCheckable(true);
        tool->setData(id);
        sculptGroup->addAction(tool);
        // Checked, not clicked: VoiceOver's press checks it without a click.
        connect(tool, &QAction::toggled, this, [this, id](bool on) {
            if (on)
                runBrush({{"tool", id}});
        });
        m_sculptTools << tool;
    }
    if (m_shelf)
        m_shelf->fit();

    // The tool in use's settings, beside the shelf (or, without a viewport, nowhere: the brushes
    // need one): a brush's radius, strength and mirroring, and in Weight Paint Mode the joint;
    // proportional editing's falloff and radius.
    m_options = new ToolOptions(this, m_shelf ? static_cast<QWidget*>(m_shelf) : this);
    const auto keyboardBack = [this] { m_options->giveBackKeyboard(); };
    const auto valueRow = [](QSlider* slider, QLabel* value) {
        auto* row = new QHBoxLayout;
        row->setSpacing(8);
        slider->setMinimumWidth(150);
        value->setMinimumWidth(value->fontMetrics().horizontalAdvance(QStringLiteral("400 px")));
        value->setAlignment(Qt::AlignRight | Qt::AlignVCenter);
        row->addWidget(slider, 1);
        row->addWidget(value);
        return row;
    };
    m_brushPage = new QWidget;
    m_brushForm = new QFormLayout(m_brushPage);
    m_brushForm->setContentsMargins(0, 0, 0, 0);
    m_brushForm->setLabelAlignment(Qt::AlignRight | Qt::AlignVCenter);
    // Weight Paint Mode's joint: whose weights the brush paints (and the mesh shows).
    m_joint = new QComboBox(m_brushPage);
    m_joint->setToolTip(tr("The joint whose weights the brush paints"));
    connect(m_joint, &QComboBox::activated, this, [this, keyboardBack](int index) {
        runBrush({{"joint", index}});
        keyboardBack();
    });
    m_brushRadius = new QSlider(Qt::Horizontal, m_brushPage);
    m_brushRadius->setRange(4, 400);
    m_brushRadius->setToolTip(tr("The brush's radius on screen ([ and ])"));
    m_brushRadiusText = new QLabel(m_brushPage);
    m_brushStrength = new QSlider(Qt::Horizontal, m_brushPage);
    m_brushStrength->setRange(0, 100);
    m_brushStrength->setToolTip(tr("How strongly each dab works (Shift+[ and Shift+])"));
    m_brushStrengthText = new QLabel(m_brushPage);
    m_brushSymmetry = new QCheckBox(tr("Mirror across X"), m_brushPage);
    m_brushForm->addRow(tr("Joint"), m_joint);
    m_brushForm->addRow(tr("Radius"), valueRow(m_brushRadius, m_brushRadiusText));
    m_brushForm->addRow(tr("Strength"), valueRow(m_brushStrength, m_brushStrengthText));
    m_brushForm->addRow(QString(), m_brushSymmetry);
    connect(m_brushRadius, &QSlider::valueChanged, this, [this](int v) {
        m_brushRadiusText->setText(tr("%1 px").arg(v));
        runBrush({{"radius", v}});
    });
    connect(m_brushStrength, &QSlider::valueChanged, this, [this](int v) {
        m_brushStrengthText->setText(tr("%1%").arg(v));
        runBrush({{"strength", v / 100.0}});
    });
    connect(m_brushRadius, &QSlider::sliderReleased, this, keyboardBack);
    connect(m_brushStrength, &QSlider::sliderReleased, this, keyboardBack);
    connect(m_brushSymmetry, &QCheckBox::toggled, this, [this, keyboardBack](bool on) {
        runBrush({{"symmetry", on}});
        keyboardBack();
    });
    m_options->addPage(m_brushPage);

    // Proportional editing (ADR-0054): how the effect fades, and how far it reaches in the
    // scene's units (the wheel also changes it during a drag).
    m_proportionalPage = new QWidget;
    auto* proportionalForm = new QFormLayout(m_proportionalPage);
    proportionalForm->setContentsMargins(0, 0, 0, 0);
    proportionalForm->setLabelAlignment(Qt::AlignRight | Qt::AlignVCenter);
    m_falloff = new QComboBox(m_proportionalPage);
    for (const auto& [name, label] : {std::pair{"smooth", tr("Smooth")}, std::pair{"sphere", tr("Sphere")},
                                      std::pair{"root", tr("Root")}, std::pair{"inverse_square", tr("Inverse Square")},
                                      std::pair{"sharp", tr("Sharp")}, std::pair{"linear", tr("Linear")},
                                      std::pair{"constant", tr("Constant")}})
        m_falloff->addItem(label, QString::fromLatin1(name));
    connect(m_falloff, &QComboBox::activated, this, [this, keyboardBack](int index) {
        m_controller->run(QStringLiteral("proportional.set"), {{"falloff", m_falloff->itemData(index).toString()}});
        updateActions();
        keyboardBack();
    });
    m_proportionalRadius = new ValueField(QStringLiteral("length"), m_proportionalPage);
    m_proportionalRadius->setRange(0.0001, 1.0e6);
    m_proportionalRadius->setMinimumWidth(110);
    m_proportionalRadius->setToolTip(tr("How far from the selection points move along (the wheel changes it while dragging)"));
    connect(m_proportionalRadius, &QAbstractSpinBox::editingFinished, this, [this, keyboardBack] {
        m_controller->run(QStringLiteral("proportional.set"), {{"radius", m_proportionalRadius->value()}});
        updateActions();
        keyboardBack();
    });
    proportionalForm->addRow(tr("Falloff"), m_falloff);
    proportionalForm->addRow(tr("Radius"), m_proportionalRadius);
    m_options->addPage(m_proportionalPage);
    const auto brushKey = [this](const QKeySequence& key, auto change) {
        auto* action = new QAction(this);
        action->setShortcut(key);
        connect(action, &QAction::triggered, this, [this, change] {
            const QJsonObject brush =
                QJsonDocument::fromJson(mishmesh::toQString(mishmesh::brush_state(m_controller->document())).toUtf8()).object();
            if (brush[QStringLiteral("mode")].toString() != QLatin1String("none"))
                runBrush(change(brush));
        });
        addAction(action);
    };
    brushKey(QKeySequence(Qt::Key_BracketLeft), [](const QJsonObject& b) {
        return QJsonObject{{"radius", b[QStringLiteral("radius")].toDouble() / 1.25}};
    });
    brushKey(QKeySequence(Qt::Key_BracketRight), [](const QJsonObject& b) {
        return QJsonObject{{"radius", b[QStringLiteral("radius")].toDouble() * 1.25}};
    });
    brushKey(QKeySequence(Qt::SHIFT | Qt::Key_BraceLeft), [](const QJsonObject& b) {
        return QJsonObject{{"strength", b[QStringLiteral("strength")].toDouble() - 0.1}};
    });
    brushKey(QKeySequence(Qt::SHIFT | Qt::Key_BraceRight), [](const QJsonObject& b) {
        return QJsonObject{{"strength", b[QStringLiteral("strength")].toDouble() + 0.1}};
    });

    if (m_viewports) {
        // The gizmo modes as one segmented control, with G/R/S (Blender's grab, rotate and scale
        // keys; E is extrude) as window shortcuts. Text fields still get these keys while focused.
        auto* modes = new SegmentedControl(toolBar);
        const std::array entries{std::tuple{ViewportWindow::Move, tr("Move"), Qt::Key_G, QStringLiteral("move.3d")},
                                 std::tuple{ViewportWindow::Rotate, tr("Rotate"), Qt::Key_R, QStringLiteral("rotate.3d")},
                                 std::tuple{ViewportWindow::Scale, tr("Scale"), Qt::Key_S, QStringLiteral("scale.3d")}};
        for (int i = 0; i < int(entries.size()); ++i) {
            const auto& [mode, text, key, icon] = entries[i];
            modes->addSegment(symbol(icon), text, QStringLiteral("%1 (%2)").arg(text, QKeySequence(key).toString()));
            if (mode == m_viewports->gizmoMode())
                modes->setCurrentIndex(i);
            auto* shortcut = new QAction(text, this);
            shortcut->setShortcut(QKeySequence(key));
            addAction(shortcut);
            connect(shortcut, &QAction::triggered, m_viewports, [this, mode = mode] { m_viewports->setGizmoMode(mode); });
        }
        connect(modes, &SegmentedControl::activated, m_viewports,
                [this, entries](int index) { m_viewports->setGizmoMode(std::get<0>(entries[index])); });
        // Shown from the mode in effect: a switch refused mid-drag snaps back.
        connect(m_viewports, &ViewportArea::gizmoModeChanged, modes, [modes, entries](ViewportWindow::GizmoMode mode) {
            for (int i = 0; i < int(entries.size()); ++i) {
                if (std::get<0>(entries[i]) == mode)
                    modes->setCurrentIndex(i);
            }
        });
        toolBar->addWidget(modes);

        // Which way the gizmo points: the world's axes or the node's own (the selection's normal
        // in edit mode, which extrude follows too). Comma toggles, after Blender's orientation
        // menu on that key.
        auto* orientation = new SegmentedControl(toolBar);
        orientation->addSegment(symbol(QStringLiteral("globe")), tr("Global"), tr("Global Orientation (,)"));
        orientation->addSegment(symbol(QStringLiteral("cube")), tr("Local"), tr("Local Orientation (,)"));
        orientation->setCurrentIndex(m_viewports->isLocalOrientation() ? 1 : 0);
        connect(orientation, &SegmentedControl::activated, m_viewports,
                [this](int index) { m_viewports->setLocalOrientation(index == 1); });
        connect(m_viewports, &ViewportArea::orientationChanged, orientation,
                [orientation](bool local) { orientation->setCurrentIndex(local ? 1 : 0); });
        auto* toggleOrientation = new QAction(tr("Toggle Orientation"), this);
        toggleOrientation->setShortcut(QKeySequence(Qt::Key_Comma));
        addAction(toggleOrientation);
        connect(toggleOrientation, &QAction::triggered, m_viewports,
                [this] { m_viewports->setLocalOrientation(!m_viewports->isLocalOrientation()); });
        toolBar->addWidget(orientation);
    }
    // The document and what's going on, as Xcode's activity view: centred on the window over the
    // space between the mode controls and the layouts (placeStatusPanel), not in the toolbar's
    // row, which would centre it between its neighbours instead.
    m_statusLeft = toolBar->widgetForAction(toolBar->actions().constLast());
    spacer();
    const qsizetype afterStatus = toolBar->actions().size();
    if (m_viewports) {
        // The viewport layouts, as the View menu has them, and framing the selection.
        auto* layouts = new SegmentedControl(toolBar);
        const std::array layoutEntries{std::tuple{ViewportArea::Single, tr("Single View"), QStringLiteral("rectangle")},
                                       std::tuple{ViewportArea::SideBySide, tr("Two Views"), QStringLiteral("rectangle.split.2x1")},
                                       std::tuple{ViewportArea::Quad, tr("Four Views"), QStringLiteral("rectangle.split.2x2")}};
        for (const auto& [layout, text, icon] : layoutEntries)
            layouts->addSegment(symbol(icon), text, text);
        layouts->setCurrentIndex(0);
        connect(layouts, &SegmentedControl::activated, m_viewports,
                [this, layoutEntries](int index) { m_viewports->setViewportLayout(std::get<0>(layoutEntries[index])); });
        connect(m_viewports, &ViewportArea::layoutChanged, layouts, [layouts, layoutEntries](ViewportArea::Layout shown) {
            for (int i = 0; i < int(layoutEntries.size()); ++i)
                if (std::get<0>(layoutEntries[i]) == shown)
                    layouts->setCurrentIndex(i);
        });
        toolBar->addWidget(layouts);
        auto* frame = toolBar->addAction(symbol(QStringLiteral("viewfinder")), tr("Frame Selected"), this,
                                         [this] { m_viewports->activeViewport()->frameSelection(); });
        frame->setToolTip(tr("Frame Selected (F)"));
    }
    if (m_simulate) {
        m_simulate->setIcon(symbol(QStringLiteral("atom")));
        toolBar->addAction(m_simulate);
    }
    // Which material variant the viewports show: View → Material Variant's menu.
    if (m_variants) {
        m_variantButton = toolBar->addAction(symbol(QStringLiteral("swatchpalette")), tr("Material Variant"));
        m_variantButton->setMenu(m_variants);
        if (auto* tool = qobject_cast<QToolButton*>(toolBar->widgetForAction(m_variantButton)))
            tool->setPopupMode(QToolButton::InstantPopup);
        updateVariants();
    }
    panelButton(m_rightPanel, QStringLiteral("sidebar.right"));
    m_statusRight = toolBar->widgetForAction(toolBar->actions().at(afterStatus));
    m_statusPanel = new StatusPanel(*m_controller, toolBar);
    for (QWidget* watched : {static_cast<QWidget*>(toolBar), m_statusLeft, m_statusRight})
        if (watched)
            watched->installEventFilter(this);
    QTimer::singleShot(0, this, &MainWindow::placeStatusPanel);
    // Separators are title bar too.
    for (QWidget* child : toolBar->findChildren<QWidget*>())
        if (child->inherits("QToolBarSeparator"))
            child->setAttribute(Qt::WA_TransparentForMouseEvents);
}

void MainWindow::placeStatusPanel()
{
    if (!m_statusPanel)
        return;
    const QWidget* bar = m_statusPanel->parentWidget();
    constexpr int Margin = 12;
    const int left = (m_statusLeft ? m_statusLeft->geometry().right() : 0) + Margin;
    const int right = (m_statusRight ? m_statusRight->geometry().left() : bar->width()) - Margin;
    const int centre = bar->width() / 2;
    const int minimum = m_statusPanel->minimumSizeHint().width();
    const int height = m_statusPanel->sizeHint().height();
    // A good share of the window's width, centred on it; where the neighbours come too close for
    // that, as much of the space between them as it can have.
    const int wanted = std::clamp(bar->width() * 2 / 5, minimum, 900);
    const int half = std::min({wanted / 2, centre - left, right - centre});
    QRect place;
    if (2 * half >= minimum) {
        place = QRect(centre - half, 0, 2 * half, height);
    } else {
        const int width = std::min(wanted, right - left);
        place = QRect(left + (right - left - width) / 2, 0, width, height);
    }
    place.moveTop((bar->height() - height) / 2);
    m_statusPanel->setGeometry(place);
    m_statusPanel->setVisible(place.width() >= 120);
}

bool MainWindow::eventFilter(QObject* watched, QEvent* event)
{
    if (m_statusPanel && (event->type() == QEvent::Resize || event->type() == QEvent::Move || event->type() == QEvent::Show)
        && (watched == m_statusPanel->parentWidget() || watched == m_statusLeft || watched == m_statusRight))
        placeStatusPanel();
#ifdef Q_OS_MACOS
    // The toolbar's empty space is the title bar: it moves and zooms the window.
    if (watched == m_titleBar) {
        const auto* mouse = static_cast<QMouseEvent*>(event);
        if (event->type() == QEvent::MouseButtonPress && mouse->button() == Qt::LeftButton) {
            // AppKit moves it, as it does dragging a title bar (Qt's startSystemMove refuses when
            // the press arrives after AppKit's event has passed).
            macwindow::startWindowDrag(this);
            return true;
        }
        if (event->type() == QEvent::MouseButtonDblClick && mouse->button() == Qt::LeftButton) {
            macwindow::titleBarDoubleClicked(this);
            return true;
        }
    }
#endif
    return QMainWindow::eventFilter(watched, event);
}

void MainWindow::runBrush(const QJsonObject& settings)
{
    m_controller->run(QStringLiteral("brush.set"), settings);
    updateActions();
}

// The focused text field, which keeps its own Cut, Copy and Paste.
static QWidget* focusedText()
{
    QWidget* focus = QApplication::focusWidget();
    if (qobject_cast<QLineEdit*>(focus) || qobject_cast<QTextEdit*>(focus) || qobject_cast<QPlainTextEdit*>(focus))
        return focus;
    return nullptr;
}

bool MainWindow::copiesAsset() const
{
    return m_browser && m_browser->isAncestorOf(QApplication::focusWidget()) && !m_browser->currentAsset().first.isEmpty();
}

void MainWindow::copy(bool cut)
{
    if (QWidget* text = focusedText()) {
        QMetaObject::invokeMethod(text, cut ? "cut" : "copy");
        return;
    }
    // An asset goes as a drag does (ADR-0026); it can't be cut.
    if (copiesAsset()) {
        if (cut)
            return;
        const auto [table, row] = m_browser->currentAsset();
        QGuiApplication::clipboard()->setMimeData(objectdrag::encode(*m_controller, table, row));
        return;
    }
    const rust::Vec<uint8_t> package = mishmesh::package_selection(m_controller->document());
    if (package.empty())
        return;
    const QByteArray bytes(reinterpret_cast<const char*>(package.data()), qsizetype(package.size()));
    // As a glTF binary any app can read, and as MishMesh's object (naming the document it came from).
    auto* data = new QMimeData;
    data->setData(QStringLiteral("model/gltf-binary"), bytes);
    data->setData(objectdrag::MimeType, QJsonDocument(QJsonObject{{"table", "Node"},
                                                                  {"document", m_controller->documentId()},
                                                                  {"package", QString::fromLatin1(bytes.toBase64())}})
                                            .toJson(QJsonDocument::Compact));
    QGuiApplication::clipboard()->setMimeData(data);
    if (cut) {
        m_controller->beginInteraction(tr("Cut"));
        m_controller->run(QStringLiteral("node.delete"));
        m_controller->endInteraction();
    }
}

void MainWindow::paste()
{
    if (QWidget* text = focusedText()) {
        QMetaObject::invokeMethod(text, "paste");
        return;
    }
    const QMimeData* data = QGuiApplication::clipboard()->mimeData();
    if (!data)
        return;
    const auto object = objectdrag::decode(data);
    if (object && object->table != QLatin1String("Node")) {
        // An asset: copied in, even into the document it came from (a paste makes a copy).
        m_controller->beginInteraction(tr("Paste"));
        const auto row = objectdrag::receive(*m_controller, object->table, object->package);
        m_controller->endInteraction();
        if (row && m_browser)
            m_browser->showReceived(object->table, *row);
        return;
    }
    const QByteArray bytes = object ? object->package : data->data(QStringLiteral("model/gltf-binary"));
    if (bytes.isEmpty())
        return;
    m_controller->beginInteraction(tr("Paste"));
    m_controller->run(QStringLiteral("node.paste"), {{"data", QString::fromLatin1(bytes.toBase64())}});
    m_controller->endInteraction();
}

// The rows of `table`, for finding what a command made.
static QList<quint64> rowsOf(const mishmesh::Document& document, const QString& table)
{
    QList<quint64> rows;
    const QJsonArray list = QJsonDocument::fromJson(
        mishmesh::toQString(document.rows(table.toStdString())).toUtf8()).array();
    for (const QJsonValue& item : list)
        rows << quint64(item[QStringLiteral("row")].toInteger());
    return rows;
}

void MainWindow::importModel(bool materials)
{
    const QString path = QFileDialog::getOpenFileName(
        this, materials ? tr("Import Materials") : tr("Import Model"), QString(), FileFilter);
    if (path.isEmpty())
        return;
    QByteArray bytes;
    try {
        const rust::Vec<std::uint8_t> package = mishmesh::package_gltf_file(path.toStdString());
        bytes = QByteArray(reinterpret_cast<const char*>(package.data()), qsizetype(package.size()));
    } catch (const rust::Error& e) {
        QMessageBox::warning(this, tr("Import"), tr("Could not read %1:\n%2").arg(path, QString::fromUtf8(e.what())));
        return;
    }
    const QJsonObject args{{"data", QString::fromLatin1(bytes.toBase64())}};
    if (!materials) {
        m_controller->beginInteraction(tr("Import Model"));
        m_controller->run(QStringLiteral("import.model"), args);
        m_controller->endInteraction();
        return;
    }
    const QString table = QStringLiteral("Material");
    const QList<quint64> before = rowsOf(m_controller->document(), table);
    m_controller->beginInteraction(tr("Import Materials"));
    const bool imported = m_controller->run(QStringLiteral("import.materials"), args);
    m_controller->endInteraction();
    if (!imported || !m_browser)
        return;
    QList<quint64> made = rowsOf(m_controller->document(), table);
    made.removeIf([&before](quint64 row) { return before.contains(row); });
    if (!made.isEmpty())
        m_browser->showReceived(table, made.last());
    else
        statusBar()->showMessage(tr("The document has these materials already."), 4000);
}

void MainWindow::importImages()
{
    const QStringList files = QFileDialog::getOpenFileNames(this, tr("Import Images"), QString(),
                                                            tr("Images (*.png *.jpg *.jpeg *.webp)"));
    if (files.isEmpty())
        return;
    m_controller->beginInteraction(files.size() == 1 ? tr("Import Image") : tr("Import Images"));
    const QList<quint64> made = objectdrag::addTextures(*m_controller, files);
    m_controller->endInteraction();
    if (!made.isEmpty() && m_browser)
        m_browser->showReceived(QStringLiteral("Texture"), made.last());
}

void MainWindow::importXmp()
{
    const QString path = QFileDialog::getOpenFileName(this, tr("Import XMP Metadata"), QString(),
                                                      tr("JSON-LD (*.jsonld *.json)"));
    if (path.isEmpty())
        return;
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        QMessageBox::warning(this, tr("Import"), tr("Could not read %1:\n%2").arg(path, file.errorString()));
        return;
    }
    QJsonParseError error;
    const QJsonDocument json = QJsonDocument::fromJson(file.readAll(), &error);
    if (!json.isObject()) {
        QMessageBox::warning(this, tr("Import"),
                             tr("%1 isn't a JSON-LD object:\n%2").arg(path, error.errorString()));
        return;
    }
    m_controller->beginInteraction(tr("Import XMP Metadata"));
    const bool imported = m_controller->run(QStringLiteral("import.xmp"), {{"packet", json.object()}});
    m_controller->endInteraction();
    const QList<quint64> packets = rowsOf(m_controller->document(), QStringLiteral("XmpPacket"));
    if (imported && m_browser && !packets.isEmpty())
        m_browser->showReceived(QStringLiteral("XmpPacket"), packets.last());
}

void MainWindow::updateActions()
{
    const mishmesh::Document& document = m_controller->document();
    const QString undo = mishmesh::toQString(document.undo_label());
    const QString redo = mishmesh::toQString(document.redo_label());
    m_undo->setEnabled(!undo.isEmpty());
    m_undo->setText(undo.isEmpty() ? tr("&Undo") : tr("&Undo %1").arg(undo));
    m_redo->setEnabled(!redo.isEmpty());
    m_redo->setText(redo.isEmpty() ? tr("&Redo") : tr("&Redo %1").arg(redo));
    {
        const bool asset = copiesAsset();
        const QMimeData* clipboard = QGuiApplication::clipboard()->mimeData();
        const bool pastable = clipboard
            && (clipboard->hasFormat(objectdrag::MimeType) || clipboard->hasFormat(QStringLiteral("model/gltf-binary")));
        m_copy->setEnabled(asset || document.can_run("node.duplicate"));
        m_cut->setEnabled(!asset && document.can_run("node.delete"));
        m_paste->setEnabled(pastable && document.can_run("node.paste"));
        m_importModel->setEnabled(document.can_run("import.model"));
        m_importMaterials->setEnabled(document.can_run("import.materials"));
    }
    for (const mishmesh::CommandInfo& info : document.commands()) {
        if (QAction* action = m_commands.value(mishmesh::toQString(info.id))) {
            action->setEnabled(info.enabled);
            // Modes and toggles show whether they're on.
            action->setCheckable(info.has_check);
            action->setChecked(info.checked);
        }
    }
    for (auto it = m_popups.cbegin(); it != m_popups.cend(); ++it) {
        const QList<QAction*> actions = it.key()->actions();
        it.value()->setEnabled(
            std::any_of(actions.begin(), actions.end(), [](QAction* a) { return a->isEnabled(); }));
    }
    m_toolState = toolState();
    if (m_modeSwitch) {
        const bool editing = document.checked_command("mesh.edit");
        const bool sculpting = document.checked_command("mesh.sculpt");
        const bool painting = document.checked_command("mesh.weight_paint");
        m_modeSwitch->setCurrentIndex(painting ? 3 : sculpting ? 2 : editing ? 1 : 0);
        m_modeSwitch->setSegmentEnabled(1, editing || document.can_run("mesh.edit"));
        const bool brushes = document.can_run("mesh.sculpt");
        m_modeSwitch->setSegmentEnabled(2, brushes);
        m_modeSwitch->setSegmentEnabled(3, brushes);
        // Editing a mesh shows the modelling tools; editing a light's or camera's values (its
        // handles in the viewport) keeps the object tools; a brush, its own.
        const bool brush = sculpting || painting;
        const bool mesh = editing && document.can_run("mesh.select_points");
        m_selectModesItem->setVisible(mesh && !brush);
        for (QAction* tool : std::as_const(m_editTools))
            tool->setVisible(mesh && !brush);
        for (QAction* tool : std::as_const(m_sculptTools))
            tool->setVisible(sculpting);
        m_brushForm->setRowVisible(m_joint, painting);
        if (brush) {
            const QJsonObject state =
                QJsonDocument::fromJson(mishmesh::toQString(mishmesh::brush_state(document)).toUtf8()).object();
            const QSignalBlocker a(m_brushRadius), b(m_brushStrength), c(m_brushSymmetry), d(m_joint);
            m_brushRadius->setValue(int(std::lround(state[QStringLiteral("radius")].toDouble())));
            m_brushRadiusText->setText(tr("%1 px").arg(m_brushRadius->value()));
            m_brushStrength->setValue(int(std::lround(state[QStringLiteral("strength")].toDouble() * 100)));
            m_brushStrengthText->setText(tr("%1%").arg(m_brushStrength->value()));
            m_brushSymmetry->setChecked(state[QStringLiteral("symmetry")].toBool());
            const QString tool = state[QStringLiteral("tool")].toString();
            for (QAction* action : std::as_const(m_sculptTools))
                if (action->isCheckable()) {
                    const QSignalBlocker quiet(action);
                    action->setChecked(action->data().toString() == tool);
                }
            QStringList joints;
            for (const QJsonValue& joint : state[QStringLiteral("joints")].toArray())
                joints << joint.toString();
            if (joints.isEmpty())
                joints << tr("No Skin: Bind to Joints First");
            QStringList shown;
            for (int i = 0; i < m_joint->count(); ++i)
                shown << m_joint->itemText(i);
            if (shown != joints) {
                m_joint->clear();
                m_joint->addItems(joints);
            }
            m_joint->setCurrentIndex(std::min(state[QStringLiteral("joint")].toInt(), int(m_joint->count()) - 1));
            QString title = tr("Weight Paint");
            if (sculpting)
                for (QAction* action : std::as_const(m_sculptTools))
                    if (action->data().toString() == tool)
                        title = tr("%1 Brush").arg(action->text());
            m_options->showPage(m_brushPage, title);
        } else if (mesh && document.checked_command("mesh.proportional")) {
            const QJsonObject state = QJsonDocument::fromJson(
                mishmesh::toQString(mishmesh::proportional_state(document)).toUtf8()).object();
            const QSignalBlocker a(m_falloff), b(m_proportionalRadius);
            m_falloff->setCurrentIndex(std::max(0, m_falloff->findData(state[QStringLiteral("falloff")].toString())));
            if (!m_proportionalRadius->hasFocus())
                m_proportionalRadius->setValue(state[QStringLiteral("radius")].toDouble());
            m_options->showPage(m_proportionalPage, tr("Proportional Editing"));
        } else {
            m_options->showPage(nullptr, QString());
        }
        for (QAction* tool : std::as_const(m_objectTools))
            tool->setVisible(!mesh);
        if (m_shelf)
            m_shelf->refresh();
        for (const auto& [index, id] : {std::pair{0, "mesh.select_points"}, std::pair{1, "mesh.select_edges"},
                                        std::pair{2, "mesh.select_faces"}}) {
            if (document.checked_command(id))
                m_selectModes->setCurrentIndex(index);
        }
    }
    const QString name = m_controller->path().isEmpty() ? tr("Untitled") : QFileInfo(m_controller->path()).fileName();
    setWindowTitle(QStringLiteral("%1[*] — MishMesh").arg(name));
    setWindowModified(m_controller->isModified());
}

void MainWindow::openFile(const QString& path)
{
    m_controller->open(path);
}

void MainWindow::openFileAsked(const QString& path)
{
    openDropped(path);
}

bool MainWindow::saveAs()
{
    QString path = QFileDialog::getSaveFileName(this, tr("Save glTF"), m_controller->path(), FileFilter);
    if (path.isEmpty())
        return false;
    if (QFileInfo(path).suffix().isEmpty())
        path += QStringLiteral(".glb");
    if (!m_controller->save(path))
        return false;
    rememberRecent(path);
    return true;
}

namespace {

constexpr int MaxRecent = 10;
const QString RecentKey = QStringLiteral("recentFiles");

} // namespace

void MainWindow::rememberRecent(const QString& path)
{
    // Screenshot runs leave the user's list alone.
    if (path.isEmpty() || qEnvironmentVariableIsSet("MISHMESH_SCREENSHOT"))
        return;
    const QString absolute = QFileInfo(path).absoluteFilePath();
    QSettings settings;
    QStringList recent = settings.value(RecentKey).toStringList();
    recent.removeAll(absolute);
    recent.prepend(absolute);
    settings.setValue(RecentKey, recent.mid(0, MaxRecent));
    fillRecentMenu();
}

void MainWindow::fillRecentMenu()
{
    m_recentMenu->clear();
    QSettings settings;
    QStringList recent = settings.value(RecentKey).toStringList();
    recent.erase(std::remove_if(recent.begin(), recent.end(), [](const QString& path) { return !QFileInfo::exists(path); }),
                 recent.end());
    // Names alone, with the folder where two share a name.
    QHash<QString, int> names;
    for (const QString& path : recent)
        ++names[QFileInfo(path).fileName()];
    for (const QString& path : recent) {
        const QFileInfo info(path);
        QString text = info.fileName();
        if (names.value(text) > 1)
            text += QStringLiteral(" — ") + info.dir().dirName();
        QAction* action = m_recentMenu->addAction(text, this, [this, path] {
            if (maybeSave())
                m_controller->open(path);
        });
        action->setToolTip(QDir::toNativeSeparators(path));
        action->setStatusTip(QDir::toNativeSeparators(path));
    }
    m_recentMenu->addSeparator();
    QAction* clear = m_recentMenu->addAction(tr("Clear Menu"), this, [this] {
        QSettings().remove(RecentKey);
        fillRecentMenu();
    });
    clear->setEnabled(!recent.isEmpty());
}

void MainWindow::exportCopy()
{
    ExportDialog dialog(m_exportSettings, !m_controller->document().selection().empty(), this);
    if (dialog.exec() != QDialog::Accepted)
        return;
    m_exportSettings = dialog.settings();

    // Next to the document, named after the compression, so the copy doesn't replace it.
    const QFileInfo document(m_controller->path().isEmpty() ? QStringLiteral("untitled.glb")
                                                            : m_controller->path());
    QString suffix = m_exportSettings.selection_only ? QStringLiteral("-selection") : QString();
    switch (m_exportSettings.compression) {
    case mishmesh::ExportCompression::Meshopt:
        suffix = QStringLiteral("-meshopt");
        break;
    case mishmesh::ExportCompression::Draco:
        suffix = QStringLiteral("-draco");
        break;
    default:
        break;
    }
    if (m_exportSettings.textures != mishmesh::ExportTextures::Keep)
        suffix += QStringLiteral("-ktx2");
    const QString suggested = document.dir().filePath(document.completeBaseName() + suffix + QStringLiteral(".glb"));
    QString path = QFileDialog::getSaveFileName(this, tr("Export glTF"), suggested, FileFilter);
    if (path.isEmpty())
        return;
    if (QFileInfo(path).suffix().isEmpty())
        path += QStringLiteral(".glb");
    m_controller->exportTo(path, m_exportSettings);
}

bool MainWindow::maybeSave()
{
    if (!m_controller->isModified())
        return true;
    const auto answer = QMessageBox::question(this, tr("MishMesh"), tr("Save changes to the document?"),
                                              QMessageBox::Save | QMessageBox::Discard | QMessageBox::Cancel);
    if (answer == QMessageBox::Cancel)
        return false;
    if (answer == QMessageBox::Save)
        return m_controller->path().isEmpty() ? saveAs() : m_controller->save(m_controller->path());
    return true;
}

void MainWindow::dragEnterEvent(QDragEnterEvent* event)
{
    if (!objectdrag::gltfFile(event->mimeData()).isEmpty() || !objectdrag::hdrFile(event->mimeData()).isEmpty())
        event->acceptProposedAction();
}

void MainWindow::dropEvent(QDropEvent* event)
{
    QString path = objectdrag::gltfFile(event->mimeData());
    if (path.isEmpty())
        path = objectdrag::hdrFile(event->mimeData());
    if (path.isEmpty())
        return;
    event->acceptProposedAction();
    openDropped(path);
}

void MainWindow::openDropped(const QString& path)
{
    // After the drop returns: asking to save, or a warning, mustn't run inside the platform's
    // drag.
    QTimer::singleShot(0, this, [this, path] {
        const QString suffix = QFileInfo(path).suffix().toLower();
        if (suffix == u"hdr" || suffix == u"exr") {
            // No views without a GPU, so nothing to light.
            if (m_viewports && useEnvironment(path))
                m_environmentBackground->setChecked(true);
        } else if ((suffix == u"gltf" || suffix == u"glb") && maybeSave()) {
            openFile(path);
        }
        // Anything else is left alone: macOS opens each file of a drop on the Dock icon, so a
        // .gltf's .bin and textures come too.
    });
}

bool MainWindow::useEnvironment(const QString& path)
{
    QByteArray bytes;
    if (!path.isEmpty()) {
        QFile file(path);
        if (!file.open(QIODevice::ReadOnly)) {
            QMessageBox::warning(this, tr("MishMesh"), tr("Couldn't open %1.").arg(path));
            return false;
        }
        bytes = file.readAll();
    }
    try {
        m_gpu->set_environment(rust::Slice<const uint8_t>(reinterpret_cast<const uint8_t*>(bytes.constData()),
                                                          size_t(bytes.size())));
    } catch (const rust::Error& error) {
        QMessageBox::warning(this, tr("MishMesh"), tr("Couldn't use %1: %2").arg(QFileInfo(path).fileName(), error.what()));
        return false;
    }
    QSettings().setValue(QStringLiteral("environmentImage"), path);
    showEnvironment();
    for (int i = 0; i < 4; ++i)
        m_viewports->viewport(i)->requestUpdate();
    return true;
}

void MainWindow::showEnvironment()
{
    const QString path = QSettings().value(QStringLiteral("environmentImage")).toString();
    m_environmentStudio->setChecked(path.isEmpty());
    m_environmentImage->setVisible(!path.isEmpty());
    m_environmentImage->setChecked(!path.isEmpty());
    m_environmentImage->setText(QFileInfo(path).fileName());
}

void MainWindow::closeEvent(QCloseEvent* event)
{
    if (maybeSave())
        event->accept();
    else
        event->ignore();
}

QWidget* MainWindow::bakeDialogForScreenshot()
{
    const QJsonObject choices =
        QJsonDocument::fromJson(mishmesh::toQString(mishmesh::uv_choices(m_controller->document())).toUtf8()).object();
    const quint64 mesh = choices[QStringLiteral("mesh")].toString().toULongLong();
    return mesh ? new BakeDialog(*m_controller, mesh, 0, this) : nullptr;
}

void MainWindow::startOcclusionBakeForScreenshot()
{
    const QJsonObject choices =
        QJsonDocument::fromJson(mishmesh::toQString(mishmesh::uv_choices(m_controller->document())).toUtf8()).object();
    const QString mesh = choices[QStringLiteral("mesh")].toString();
    if (mesh.isEmpty() || !m_gpu)
        return;
    const QByteArray args = QJsonDocument(QJsonObject{{"mesh", mesh}, {"size", 2048}, {"samples", 1024}})
                                .toJson(QJsonDocument::Compact);
    m_controller->startTask(m_gpu->start_occlusion_bake(m_controller->document(), args.toStdString()));
}

void MainWindow::setDisplayForScreenshot(const QString& display)
{
    ViewportWindow* viewport = m_viewports->activeViewport();
    if (display == u"wireframe")
        viewport->setWireframe(true);
    else if (display == u"wireframe-only")
        viewport->setWireframeOnly(true);
    else if (display == u"uv-checker")
        viewport->setUvChecker(true);
}

QWidget* MainWindow::quickLookForScreenshot(const QString& table)
{
    return m_browser ? m_browser->quickLookFirst(table) : nullptr;
}

void MainWindow::setSimulating(bool on)
{
    if (on) {
        m_controller->edit([](mishmesh::Document& document) {
            if (!document.physics_running())
                document.physics_start();
        });
        m_physicsClock->start();
        m_physicsTimer->start();
    } else {
        m_physicsTimer->stop();
        m_controller->edit([](mishmesh::Document& document) { document.physics_stop(); });
    }
}

void MainWindow::showBottomMenuForScreenshot()
{
    m_bottomChooser->showPopup();
}

void MainWindow::showForScreenshot(const QString& node, const QString& assetTable, const QString& bottomView,
                                   const QStringList& commands)
{
    if (const int index = m_bottomChooser->findText(bottomView); index >= 0)
        m_bottomChooser->setCurrentIndex(index);
    // "Graph": the timeline showing its graph.
    if (bottomView == u"Graph" && m_timeline) {
        m_bottomChooser->setCurrentIndex(m_bottomChooser->findText(tr("Timeline")));
        m_timeline->setGraph(true);
    }
    if (!node.isEmpty()) {
        for (const mishmesh::OutlinerRow& row : m_controller->document().outliner()) {
            if (row.kind != 0 && row.kind != 3 && mishmesh::toQString(row.label) == node) {
                m_controller->select({row.node}, DocumentController::Replace);
                break;
            }
        }
    }
    if (!assetTable.isEmpty()) {
        const QString json = mishmesh::toQString(m_controller->document().assets());
        for (const QJsonValue& collection : QJsonDocument::fromJson(json.toUtf8()).array()) {
            const QJsonArray items = collection[QStringLiteral("items")].toArray();
            if (collection[QStringLiteral("table")].toString() == assetTable && !items.isEmpty()) {
                m_properties->inspectAsset(assetTable, quint64(items.first()[QStringLiteral("row")].toInteger()));
                break;
            }
        }
    }
    for (const QString& id : commands)
        m_controller->run(id);
    // MISHMESH_SCREENSHOT_PYTHON: console input whose completions show.
    if (const QString input = qEnvironmentVariable("MISHMESH_SCREENSHOT_PYTHON"); m_console && !input.isEmpty())
        QTimer::singleShot(1500, m_console, [this, input] { m_console->suggestForScreenshot(input); });
    // MISHMESH_SCREENSHOT_LAYOUT: 2 or 4 viewports.
    if (m_viewports) {
        const int layout = qEnvironmentVariableIntValue("MISHMESH_SCREENSHOT_LAYOUT");
        if (layout == ViewportArea::SideBySide || layout == ViewportArea::Quad)
            m_viewports->setViewportLayout(ViewportArea::Layout(layout));
        // MISHMESH_SCREENSHOT_VIEW=uv: the last viewport shown is a UV editor.
        if (qEnvironmentVariable("MISHMESH_SCREENSHOT_VIEW") == u"uv")
            m_viewports->showUvEditor(m_viewports->viewport(int(m_viewports->viewportLayout()) - 1));
    }
    updateActions();
}

void MainWindow::viewportMenu(const QPoint& global)
{
    updateActions();
    const mishmesh::Document& document = m_controller->document();
    // Command ids, "copy", "paste" and "frame" for the Edit and View menus' own, "|" a separator.
    QStringList items;
    const bool brushes = document.checked_command("mesh.sculpt") || document.checked_command("mesh.weight_paint");
    if (brushes)
        items = {QStringLiteral("|"), QStringLiteral("mesh.sculpt"), QStringLiteral("mesh.weight_paint")};
    else if (document.checked_command("mesh.edit"))
        items = QStringLiteral("mesh.extrude mesh.inset mesh.bevel mesh.loop_cut mesh.knife mesh.bisect | "
                               "mesh.dissolve mesh.delete mesh.separate | mesh.select_all mesh.select_none | "
                               "mesh.proportional frame | mesh.edit")
                    .split(u' ');
    else
        items = QStringLiteral("copy paste node.duplicate node.duplicate_linked node.delete | node.join "
                               "node.separate node.origin_to_geometry | frame mesh.edit")
                    .split(u' ');
    QList<QAction*> shown; // nullptr: a separator
    if (brushes)
        shown = m_sculptTools; // the brushes, then the ways back
    for (const QString& item : std::as_const(items)) {
        QAction* action = item == u"|"       ? nullptr
                          : item == u"copy"  ? m_copy
                          : item == u"paste" ? m_paste
                          : item == u"frame" ? m_frame
                                             : m_commands.value(item);
        if (item == u"|") {
            if (!shown.isEmpty() && shown.last())
                shown << nullptr;
        } else if (action && action->isVisible()) {
            shown << action;
        }
    }
    while (!shown.isEmpty() && !shown.last())
        shown.removeLast();
    auto* menu = new ViewportMenu(shown, ViewportMenu::menuBarEntries(menuBar()->actions()), this);
    menu->popup(global);
}
