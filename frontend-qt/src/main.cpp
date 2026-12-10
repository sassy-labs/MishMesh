#include "ExportDialog.hpp"
#include "MainWindow.hpp"
#include "Theme.hpp"
#include "ViewportWindow.hpp"

#include <QApplication>
#include <QFileOpenEvent>
#include <QIcon>
#include <QTimer>
#include <QtLogging>

#include <optional>
#include <utility>

namespace {

/// Hands files macOS asks the app to open (double-clicked in Finder, Open With, dropped on the
/// Dock icon) to the window, once there is one; files asked for before that wait.
class OpenFiles : public QObject {
public:
    using QObject::QObject;

    void attach(MainWindow* window)
    {
        m_window = window;
        for (const QString& path : std::exchange(m_waiting, {}))
            m_window->openFileAsked(path);
    }

protected:
    bool eventFilter(QObject* watched, QEvent* event) override
    {
        if (event->type() != QEvent::FileOpen)
            return QObject::eventFilter(watched, event);
        const QString path = static_cast<QFileOpenEvent*>(event)->file();
        if (path.isEmpty())
            return false;
        if (m_window)
            m_window->openFileAsked(path);
        else
            m_waiting.append(path);
        return true;
    }

private:
    MainWindow* m_window = nullptr;
    QStringList m_waiting;
};

} // namespace

int main(int argc, char* argv[])
{
    QApplication app(argc, argv);
    OpenFiles openFiles;
    app.installEventFilter(&openFiles);
    QApplication::setApplicationName(QStringLiteral("MishMesh"));
    QApplication::setOrganizationName(QStringLiteral("MishMesh"));
    QApplication::setApplicationVersion(QStringLiteral(MISHMESH_VERSION));
    theme::apply(app);
    // The Dock takes the bundle's icon on macOS; other platforms show this one.
    QApplication::setWindowIcon(QIcon(QStringLiteral(":/MishMesh.png")));

    // One GPU device for the whole app. Declared before the window so it outlives every viewport.
    std::optional<rust::Box<mishmesh::Gpu>> gpu;
    if (ViewportWindow::isSupported()) {
        try {
            gpu.emplace(mishmesh::create_gpu());
            qInfo("viewport: %s", qUtf8Printable(mishmesh::toQString((*gpu)->adapter_summary())));
        } catch (const rust::Error& error) {
            qWarning("viewport: %s", error.what());
        }
    }

    MainWindow window(gpu ? &**gpu : nullptr);
    window.show();
    openFiles.attach(&window);
    // `MishMesh path/to/file.glb` opens the file.
    if (const QStringList arguments = QApplication::arguments(); arguments.size() > 1)
        window.openFile(arguments.at(1));
    // For checking the UI from scripts: MISHMESH_SCREENSHOT=out.png saves an image of the window's
    // widgets (the viewport's native surface shows blank) once it has settled, then quits.
    // MISHMESH_SCREENSHOT_DIALOG=export (or export-meshopt, export-draco) shows File → Export…'s
    // dialog instead; =bake the UV editor's Bake Textures window for the selected node's mesh;
    // =bottom-menu the bottom panel's view menu, open; =occlusion a long ambient occlusion bake
    // of the selected node's mesh, running. A notice open at the time is saved as <name>-notice.png.
    // MISHMESH_SCREENSHOT_SELECT names a node to select, MISHMESH_SCREENSHOT_ASSET a table whose
    // first row the properties show, MISHMESH_SCREENSHOT_BOTTOM the bottom panel's view, and
    // MISHMESH_SCREENSHOT_RUN commands to run first, separated by commas (mesh.edit,mesh.select_faces).
    if (const QString shot = qEnvironmentVariable("MISHMESH_SCREENSHOT"); !shot.isEmpty()) {
        window.showForScreenshot(qEnvironmentVariable("MISHMESH_SCREENSHOT_SELECT"),
                                 qEnvironmentVariable("MISHMESH_SCREENSHOT_ASSET"),
                                 qEnvironmentVariable("MISHMESH_SCREENSHOT_BOTTOM"),
                                 qEnvironmentVariable("MISHMESH_SCREENSHOT_RUN").split(u',', Qt::SkipEmptyParts));
        // MISHMESH_SCREENSHOT_DISPLAY: the active view's display, any of wireframe, wireframe-only
        // and uv-checker, separated by commas.
        for (const QString& display : qEnvironmentVariable("MISHMESH_SCREENSHOT_DISPLAY").split(u',', Qt::SkipEmptyParts))
            window.setDisplayForScreenshot(display);
        QWidget* target = &window;
        if (const QString dialog = qEnvironmentVariable("MISHMESH_SCREENSHOT_DIALOG"); dialog.startsWith(u"export")) {
            auto settings = mishmesh::default_export_settings();
            if (dialog.endsWith(u"meshopt"))
                settings.compression = mishmesh::ExportCompression::Meshopt;
            else if (dialog.endsWith(u"draco"))
                settings.compression = mishmesh::ExportCompression::Draco;
            // A node is selected when MISHMESH_SCREENSHOT_SELECT names one, as File → Export… checks.
            const bool hasSelection = !qEnvironmentVariable("MISHMESH_SCREENSHOT_SELECT").isEmpty();
            target = new ExportDialog(settings, hasSelection, &window);
            target->show();
        } else if (dialog.startsWith(u"quicklook-")) {
            // =quicklook-<Table>: Quick Look on the content browser's first object of that kind.
            if (QWidget* look = window.quickLookForScreenshot(dialog.mid(10)))
                target = look;
        } else if (dialog == u"occlusion") {
            window.startOcclusionBakeForScreenshot();
        } else if (dialog == u"bake") {
            if (QWidget* bake = window.bakeDialogForScreenshot()) {
                target = bake;
                target->show();
            }
        }
        const bool bottomMenu = qEnvironmentVariable("MISHMESH_SCREENSHOT_DIALOG") == u"bottom-menu";
        if (bottomMenu)
            QTimer::singleShot(1000, &window, [&window] { window.showBottomMenuForScreenshot(); });
        // MISHMESH_SCREENSHOT_DELAY: how long to let it settle, in milliseconds (default 2000).
        const int delay = qEnvironmentVariableIsSet("MISHMESH_SCREENSHOT_DELAY") ? qEnvironmentVariableIntValue("MISHMESH_SCREENSHOT_DELAY") : 2000;
        QTimer::singleShot(delay, &window, [target, shot, bottomMenu] {
            QWidget* popup = bottomMenu ? QApplication::activePopupWidget() : nullptr;
            (popup ? popup : target)->grab().save(shot);
            // A notice open over the window (a file's behaviour graphs, say) goes next to it.
            if (QWidget* notice = QApplication::activeModalWidget(); notice && notice != target) {
                QString path = shot;
                path.insert(path.lastIndexOf(QLatin1Char('.')), QStringLiteral("-notice"));
                notice->grab().save(path);
            }
            // Not quit(), which an open sheet can refuse.
            QApplication::exit(0);
        });
    }
    return QApplication::exec();
}
