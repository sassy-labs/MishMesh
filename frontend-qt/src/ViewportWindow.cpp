#include "ViewportWindow.hpp"

#include "ContentBrowserPanel.hpp"
#include "DocumentController.hpp"
#include <QDropEvent>
#include <QJsonArray>
#include <QTimer>

#include <QCursor>
#include <QEvent>
#include <QGuiApplication>
#include <QtGui/qguiapplication_platform.h>
#include <QKeyEvent>
#include <QMouseEvent>
#include <QNativeGestureEvent>
#include <QLoggingCategory>
#include <QWheelEvent>
#include <QtLogging>

#include <cstddef>
#include <cstdint>

// Enable with QT_LOGGING_RULES="mishmesh.viewport.debug=true".
Q_LOGGING_CATEGORY(lcViewport, "mishmesh.viewport", QtInfoMsg)

namespace {

std::optional<mishmesh::SurfaceHandle> nativeSurface(const QWindow& window)
{
#if defined(Q_OS_MACOS)
    // On macOS, QWindow::winId() is the window's NSView*.
    return mishmesh::SurfaceHandle{
        .platform = mishmesh::SurfacePlatform::AppKit,
        .window = static_cast<std::size_t>(window.winId()),
        .display = 0,
    };
#elif defined(Q_OS_WIN)
    // On Windows, QWindow::winId() is the window's HWND.
    return mishmesh::SurfaceHandle{
        .platform = mishmesh::SurfacePlatform::Win32,
        .window = static_cast<std::size_t>(window.winId()),
        .display = 0,
    };
#elif QT_CONFIG(xcb)
    // On X11, QWindow::winId() is the xcb_window_t; Qt shares its XCB connection.
    const auto* x11 = qGuiApp->nativeInterface<QNativeInterface::QX11Application>();
    if (!x11 || !x11->connection())
        return std::nullopt;
    return mishmesh::SurfaceHandle{
        .platform = mishmesh::SurfacePlatform::Xcb,
        .window = static_cast<std::size_t>(window.winId()),
        .display = reinterpret_cast<std::size_t>(x11->connection()),
    };
#else
    Q_UNUSED(window);
    return std::nullopt;
#endif
}

uint8_t buttonCode(Qt::MouseButton button)
{
    switch (button) {
    case Qt::MiddleButton:
        return 1;
    case Qt::RightButton:
        return 2;
    default:
        return 0;
    }
}

uint8_t modifierBits(Qt::KeyboardModifiers modifiers)
{
    return (modifiers.testFlag(Qt::ShiftModifier) ? 1 : 0) | (modifiers.testFlag(Qt::ControlModifier) ? 2 : 0)
           | (modifiers.testFlag(Qt::AltModifier) ? 4 : 0);
}

// The keys that change a drag in progress: Shift slows it, Ctrl snaps it (on macOS the Control
// key, as in Blender, or Command).
uint8_t dragModifierBits(Qt::KeyboardModifiers modifiers)
{
    return modifierBits(modifiers) | (modifiers.testFlag(Qt::MetaModifier) ? 2 : 0);
}

} // namespace

bool ViewportWindow::isSupported()
{
#if defined(Q_OS_MACOS)
    return QGuiApplication::platformName() == QLatin1String("cocoa");
#elif defined(Q_OS_WIN)
    return QGuiApplication::platformName() == QLatin1String("windows");
#elif QT_CONFIG(xcb)
    return QGuiApplication::platformName() == QLatin1String("xcb");
#else
    return false;
#endif
}

ViewportWindow::ViewportWindow(const mishmesh::Gpu& gpu, DocumentController& controller)
    : m_gpu(gpu)
    , m_controller(controller)
{
#if defined(Q_OS_MACOS)
    // Gives the NSView a CAMetalLayer, which wgpu's Metal backend renders into.
    setSurfaceType(QSurface::MetalSurface);
#elif defined(Q_OS_WIN)
    // A native child window that Qt never paints; wgpu presents into it with a DX12 swapchain.
    setSurfaceType(QSurface::Direct3DSurface);
#endif
    connect(&m_controller, &DocumentController::changed, this, [this] { scheduleRender(); });
    connect(&m_controller, &DocumentController::documentReplaced, this, &ViewportWindow::frameScene);
}

void ViewportWindow::scheduleRender()
{
    // Not QWindow::requestUpdate(): on macOS its update requests for this embedded window
    // arrive irregularly, stalling for hundreds of milliseconds mid-drag. A queued call
    // coalesces every change made before the event loop gets back to it into one frame, and
    // the swapchain's vsync pacing keeps us from rendering faster than the display.
    if (m_renderScheduled)
        return;
    m_renderScheduled = true;
    QMetaObject::invokeMethod(
        this,
        [this] {
            m_renderScheduled = false;
            renderNow();
        },
        Qt::QueuedConnection);
}

void ViewportWindow::setGridVisible(bool visible)
{
    m_gridVisible = visible;
    if (m_viewport && (*m_viewport)->set_grid_visible(visible))
        scheduleRender();
}

void ViewportWindow::setArcball(bool arcball)
{
    m_arcball = arcball;
    if (m_viewport)
        (*m_viewport)->set_arcball(arcball);
}

void ViewportWindow::startFly()
{
    if (!m_viewport || m_flying || !(*m_viewport)->start_fly())
        return;
    m_flying = true;
    requestActivate();
    // The pointer only looks around: hidden, and kept in the view.
    const QPoint centre = mapToGlobal(QRect(QPoint(), size()).center());
    QCursor::setPos(screen(), centre);
    m_flyPointer = centre;
    setCursor(Qt::BlankCursor);
    setMouseGrabEnabled(true);
    emit flyingChanged(true);
    scheduleRender();
}

void ViewportWindow::syncFlying()
{
    if (!m_flying || (m_viewport && (*m_viewport)->flying()))
        return;
    m_flying = false;
    setMouseGrabEnabled(false);
    unsetCursor();
    emit flyingChanged(false);
}

void ViewportWindow::flyLook(const QPoint& global)
{
    const QPointF delta = QPointF(global - m_flyPointer) * devicePixelRatio();
    m_flyPointer = global;
    // Back to the middle before the pointer reaches the edge of the view (or the screen).
    const QRect inner = QRect(QPoint(), size()).adjusted(width() / 4, height() / 4, -width() / 4, -height() / 4);
    if (!inner.contains(mapFromGlobal(global))) {
        m_flyPointer = mapToGlobal(QRect(QPoint(), size()).center());
        QCursor::setPos(screen(), m_flyPointer);
    }
    if ((*m_viewport)->fly_look(float(delta.x()), float(delta.y())))
        scheduleRender();
}

// Blender's fly keys: WASD or the arrows to move, Q and E down and up (or Page Down and Up),
// Shift faster, Option/Alt slower.
static std::uint8_t flyKeyBit(int key)
{
    switch (key) {
    case Qt::Key_W:
    case Qt::Key_Up:
        return 1;
    case Qt::Key_S:
    case Qt::Key_Down:
        return 2;
    case Qt::Key_A:
    case Qt::Key_Left:
        return 4;
    case Qt::Key_D:
    case Qt::Key_Right:
        return 8;
    case Qt::Key_Q:
    case Qt::Key_PageDown:
        return 16;
    case Qt::Key_E:
    case Qt::Key_PageUp:
        return 32;
    case Qt::Key_Shift:
        return 64;
    case Qt::Key_Alt:
        return 128;
    default:
        return 0;
    }
}

bool ViewportWindow::flyKey(QKeyEvent* event, bool down)
{
    if (!m_flying || !m_viewport)
        return false;
    if (event->isAutoRepeat())
        return true;
    const int key = event->key();
    if (down && (key == Qt::Key_Escape || key == Qt::Key_Return || key == Qt::Key_Enter || key == Qt::Key_Space)) {
        m_controller.edit([&](mishmesh::Document& document) {
            return key == Qt::Key_Escape ? (*m_viewport)->cancel(document) : (*m_viewport)->confirm(document);
        });
        syncFlying();
        scheduleRender();
        return true;
    }
    if (const std::uint8_t bit = flyKeyBit(key); bit != 0 && (*m_viewport)->fly_key(bit, down))
        scheduleRender();
    // Every other key does nothing while flying.
    return true;
}

void ViewportWindow::setSceneLights(bool on)
{
    m_sceneLights = on;
    if (m_viewport && (*m_viewport)->set_scene_lights(on))
        scheduleRender();
}

void ViewportWindow::setWireframe(bool on)
{
    m_wireframe = on;
    if (m_viewport && (*m_viewport)->set_wireframe(on))
        scheduleRender();
}

void ViewportWindow::setWireframeOnly(bool on)
{
    m_wireframeOnly = on;
    if (m_viewport && (*m_viewport)->set_wireframe_only(on))
        scheduleRender();
}

void ViewportWindow::setUvChecker(bool on)
{
    m_uvChecker = on;
    if (m_viewport && (*m_viewport)->set_uv_checker(on))
        scheduleRender();
}

void ViewportWindow::setStudioEnvironment(bool on)
{
    m_studioEnvironment = on;
    if (m_viewport && (*m_viewport)->set_studio_environment(on))
        scheduleRender();
}

void ViewportWindow::setEnvironmentBackground(bool on)
{
    m_environmentBackground = on;
    if (m_viewport && (*m_viewport)->set_environment_background(on))
        scheduleRender();
}

void ViewportWindow::placeAtTarget()
{
    if (m_viewport) {
        m_controller.edit([&](mishmesh::Document& document) {
            (*m_viewport)->place_at_target(document);
            return 0;
        });
    }
}

void ViewportWindow::setGizmoMode(GizmoMode mode)
{
    // Before the core viewport exists, the mode waits here and is applied on creation.
    if (!m_viewport || (*m_viewport)->set_gizmo_mode(static_cast<uint8_t>(mode))) {
        m_gizmoMode = mode;
        scheduleRender();
    }
    emit gizmoModeChanged(m_gizmoMode);
}

void ViewportWindow::setOrthographic(bool orthographic)
{
    // Choosing a 3D view leaves the UV editor.
    setUvEditor(false);
    if (!m_viewport) {
        m_preset = std::pair{m_preset ? m_preset->first : QString(), orthographic};
        m_orthographic = orthographic;
        emit viewChanged();
        return;
    }
    if ((*m_viewport)->set_orthographic(orthographic))
        scheduleRender();
    syncViewState();
}

void ViewportWindow::viewFrom(const QString& axis, bool animate)
{
    setUvEditor(false);
    if (!m_viewport) {
        m_preset = std::pair{axis, m_preset ? m_preset->second : m_orthographic};
        return;
    }
    if ((*m_viewport)->view_from(mishmesh::utf8(axis), animate))
        scheduleRender();
    syncViewState();
}

void ViewportWindow::lookThrough(quint64 node)
{
    if (node)
        setUvEditor(false);
    if (m_viewport && (*m_viewport)->look_through(node))
        scheduleRender();
    syncViewState();
}

void ViewportWindow::setLocalOrientation(bool local)
{
    m_localOrientation = local;
    if (m_viewport && (*m_viewport)->set_local_orientation(local))
        scheduleRender();
}

void ViewportWindow::setCornerButton(bool on)
{
    m_cornerButton = on;
    if (m_viewport && (*m_viewport)->set_corner_button(on))
        scheduleRender();
}

void ViewportWindow::setUvEditor(bool on)
{
    if (on == m_uvEditor)
        return;
    m_uvEditor = on;
    if (m_viewport)
        (*m_viewport)->set_uv_editor(on);
    scheduleRender();
    emit viewChanged();
}

void ViewportWindow::setUvSet(quint32 set)
{
    if (set == m_uvSet)
        return;
    m_uvSet = set;
    if (m_viewport)
        (*m_viewport)->set_uv_set(set);
    scheduleRender();
    emit viewChanged();
}

void ViewportWindow::setUvTexture(quint64 texture)
{
    if (texture == m_uvTexture)
        return;
    m_uvTexture = texture;
    if (m_viewport)
        (*m_viewport)->set_uv_texture(texture);
    scheduleRender();
    emit viewChanged();
}

void ViewportWindow::presetView(const QString& axis, bool orthographic)
{
    if (m_viewport) {
        (*m_viewport)->set_orthographic(orthographic);
        if (!axis.isEmpty())
            (*m_viewport)->view_from(mishmesh::utf8(axis), false);
        scheduleRender();
        syncViewState();
        return;
    }
    m_preset = std::pair{axis, orthographic};
    m_orthographic = orthographic;
    m_axisView = axis;
    emit viewChanged();
}

void ViewportWindow::syncViewState()
{
    if (!m_viewport)
        return;
    const bool orthographic = (*m_viewport)->orthographic();
    const QString axis = mishmesh::toQString((*m_viewport)->axis_view());
    const quint64 through = (*m_viewport)->looking_through();
    if (orthographic == m_orthographic && axis == m_axisView && through == m_lookingThrough)
        return;
    m_orthographic = orthographic;
    m_axisView = axis;
    m_lookingThrough = through;
    emit viewChanged();
}

bool ViewportWindow::startTool(const QString& id)
{
    if (!m_viewport)
        return false;
    // From the pointer, or the view's centre when it's elsewhere (a toolbar button).
    QPointF local = mapFromGlobal(QCursor::pos()).toPointF();
    if (!QRectF(QPointF(), size()).contains(local))
        local = QRectF(QPointF(), size()).center();
    const QPointF p = pixelPosition(local);
    const std::string command = id.toStdString();
    const bool started = m_controller.edit([&](mishmesh::Document& document) {
        return (*m_viewport)->start_tool(document, command, float(p.x()), float(p.y()));
    });
    if (started) {
        requestActivate();
        scheduleRender();
    }
    return started;
}

void ViewportWindow::frameScene()
{
    if (m_viewport)
        (*m_viewport)->frame_scene(m_controller.document());
    scheduleRender();
}

void ViewportWindow::frameSelection()
{
    if (m_viewport && !(*m_viewport)->frame_selection(m_controller.document()))
        (*m_viewport)->frame_scene(m_controller.document());
    scheduleRender();
}

void ViewportWindow::centerOnSelection()
{
    if (m_viewport && (*m_viewport)->center_on_selection(m_controller.document()))
        scheduleRender();
}

QPointF ViewportWindow::pixelPosition(const QPointF& logical) const
{
    return logical * devicePixelRatio();
}

void ViewportWindow::setViewLabel(const QString& label)
{
    m_label = label;
    if (m_viewport && (*m_viewport)->set_view_label(mishmesh::utf8(label)))
        scheduleRender();
}

void ViewportWindow::setHighlight(const QColor& color)
{
    m_highlight = color;
    if (m_viewport && (*m_viewport)->set_highlight(color.isValid() ? int(color.rgb() & 0xffffff) : -1))
        scheduleRender();
}

void ViewportWindow::mousePressEvent(QMouseEvent* event)
{
    emit activated();
    if (!m_viewport)
        return;
    // Flying: a click keeps the view, a right click puts it back.
    if (m_flying) {
        const bool keep = event->button() != Qt::RightButton;
        m_controller.edit([&](mishmesh::Document& document) {
            return keep ? (*m_viewport)->confirm(document) : (*m_viewport)->cancel(document);
        });
        syncFlying();
        scheduleRender();
        return;
    }
    const QPointF p = pixelPosition(event->position());
    if (event->button() == Qt::LeftButton && (*m_viewport)->corner_button_at(float(p.x()), float(p.y()))) {
        emit cornerButtonClicked();
        return;
    }
    // The label opens the menu of views, under it.
    if (event->button() == Qt::LeftButton && (*m_viewport)->view_label_at(float(p.x()), float(p.y()))) {
        const auto anchor = (*m_viewport)->view_label_anchor();
        const QPointF logical = QPointF(anchor[0], anchor[1]) / devicePixelRatio();
        emit viewMenuRequested(mapToGlobal(logical.toPoint() + QPoint(0, 4)));
        return;
    }
    // The 3D view's context menu, as Blender's W (and right click with left-click select).
    if (event->button() == Qt::RightButton && !m_uvEditor && (*m_viewport)->idle()) {
        emit contextMenuRequested(event->globalPosition().toPoint());
        return;
    }
    (*m_viewport)->set_modifiers(dragModifierBits(event->modifiers()));
    const bool redraw = m_controller.edit([&](mishmesh::Document& document) {
        return (*m_viewport)->pointer_down(document, float(p.x()), float(p.y()), buttonCode(event->button()),
                                           modifierBits(event->modifiers()));
    });
    if (redraw)
        scheduleRender();
}

void ViewportWindow::mouseMoveEvent(QMouseEvent* event)
{
    if (!m_viewport)
        return;
    if (m_flying) {
        flyLook(event->globalPosition().toPoint());
        return;
    }
    (*m_viewport)->set_modifiers(dragModifierBits(event->modifiers()));
    const QPointF p = pixelPosition(event->position());
    const bool redraw = m_controller.edit([&](mishmesh::Document& document) {
        return (*m_viewport)->pointer_move(document, float(p.x()), float(p.y()));
    });
    if (redraw)
        scheduleRender();
}

void ViewportWindow::mouseReleaseEvent(QMouseEvent* event)
{
    if (!m_viewport || m_flying)
        return;
    const bool redraw = m_controller.edit([&](mishmesh::Document& document) {
        return (*m_viewport)->pointer_up(document, buttonCode(event->button()));
    });
    if (redraw)
        scheduleRender();
}

void ViewportWindow::wheelEvent(QWheelEvent* event)
{
    // A trackpad (or Magic Mouse) scrolls in phases, with pixel deltas: two fingers pan the
    // view, as in Reality Composer; with Option they orbit it. Pinching zooms (event()).
    if (m_viewport && event->phase() != Qt::NoScrollPhase && !event->pixelDelta().isNull()) {
        const QPointF delta = QPointF(event->pixelDelta()) * devicePixelRatio();
        const bool orbit = event->modifiers().testFlag(Qt::AltModifier);
        const bool redraw = m_controller.edit([&](mishmesh::Document& document) {
            return (*m_viewport)->scroll(document, float(delta.x()), float(delta.y()), orbit);
        });
        if (redraw)
            scheduleRender();
        event->accept();
        return;
    }
    // A mouse wheel zooms. One notch is 120 eighths of a degree.
    const float steps = float(event->angleDelta().y()) / 120.0f;
    if (!m_viewport || steps == 0.0f)
        return;
    // A gizmo drag with proportional editing resizes its radius, moving points.
    const bool redraw =
        m_controller.edit([&](mishmesh::Document& document) { return (*m_viewport)->wheel(document, steps); });
    if (redraw)
        scheduleRender();
}

void ViewportWindow::keyReleaseEvent(QKeyEvent* event)
{
    if (flyKey(event, false))
        return;
    if (m_viewport)
        (*m_viewport)->set_modifiers(dragModifierBits(event->modifiers()));
    QWindow::keyReleaseEvent(event);
}

bool ViewportWindow::toolRunning() const
{
    return m_viewport && !(*m_viewport)->tool_value().empty();
}

// Keys that type a value while a modal tool runs (ADR-0049): digits, units, arithmetic.
static bool typesValue(const QKeyEvent* event)
{
    if (event->key() == Qt::Key_Backspace)
        return true;
    if (event->modifiers() & (Qt::ControlModifier | Qt::MetaModifier | Qt::AltModifier))
        return false;
    const QString text = event->text();
    if (text.size() != 1)
        return false;
    const QChar c = text.front();
    return c.isLetterOrNumber() || QStringLiteral(".,+-*/()'\"% ").contains(c);
}

void ViewportWindow::keyPressEvent(QKeyEvent* event)
{
    if (flyKey(event, true))
        return;
    if (m_viewport)
        (*m_viewport)->set_modifiers(dragModifierBits(event->modifiers()));
    if (toolRunning() && typesValue(event)) {
        const bool erase = event->key() == Qt::Key_Backspace;
        const std::string text = erase ? std::string() : mishmesh::utf8(event->text());
        const bool taken = m_controller.edit([&](mishmesh::Document& document) {
            return (*m_viewport)->type_value(document, text, erase);
        });
        if (taken) {
            scheduleRender();
            return;
        }
    }
    if (event->key() == Qt::Key_Tab && event->modifiers() == Qt::NoModifier) {
        // Tab toggles edit mode here rather than as an app-wide shortcut, which would take Tab
        // away from moving between fields in the panels.
        if (m_controller.document().can_run("mesh.edit"))
            m_controller.run(QStringLiteral("mesh.edit"));
    } else if ((event->key() == Qt::Key_Return || event->key() == Qt::Key_Enter) && m_viewport) {
        const bool confirmed =
            m_controller.edit([&](mishmesh::Document& document) { return (*m_viewport)->confirm(document); });
        if (confirmed)
            scheduleRender();
        else
            QWindow::keyPressEvent(event);
    } else if (event->key() == Qt::Key_Escape && m_viewport) {
        const bool cancelled =
            m_controller.edit([&](mishmesh::Document& document) { return (*m_viewport)->cancel(document); });
        if (cancelled)
            scheduleRender();
        else
            QWindow::keyPressEvent(event);
    } else
        QWindow::keyPressEvent(event);
}

void ViewportWindow::exposeEvent(QExposeEvent* /*event*/)
{
    if (isExposed())
        renderNow();
}

void ViewportWindow::resizeEvent(QResizeEvent* /*event*/)
{
    syncSize();
    scheduleRender();
}

bool ViewportWindow::event(QEvent* event)
{
    switch (event->type()) {
    // While a tool runs, its typed value takes the keys menu shortcuts would (E, I, Backspace).
    case QEvent::ShortcutOverride:
        // Flying takes every key (E, Q and Shift+A are menu shortcuts otherwise).
        if (m_flying || (toolRunning() && typesValue(static_cast<QKeyEvent*>(event)))) {
            event->accept();
            return true;
        }
        break;
    case QEvent::UpdateRequest:
        renderNow();
        return true;
    // Trackpad gestures: a pinch zooms, a two-finger double tap frames the selection.
    case QEvent::NativeGesture:
        if (m_viewport) {
            auto* gesture = static_cast<QNativeGestureEvent*>(event);
            if (gesture->gestureType() == Qt::ZoomNativeGesture) {
                const float scale = float(gesture->value());
                if (m_controller.edit([&](mishmesh::Document& document) { return (*m_viewport)->pinch(document, scale); }))
                    scheduleRender();
                return true;
            }
            if (gesture->gestureType() == Qt::SmartZoomNativeGesture) {
                frameSelection();
                return true;
            }
        }
        break;
    // Switching away while flying keeps the view where it got to.
    case QEvent::FocusOut:
        if (m_flying && m_viewport) {
            m_controller.edit([&](mishmesh::Document& document) { return (*m_viewport)->confirm(document); });
            syncFlying();
            scheduleRender();
        }
        break;
    case QEvent::Leave:
        if (m_viewport && (*m_viewport)->pointer_leave())
            scheduleRender();
        break;
    case QEvent::DevicePixelRatioChange:
        syncSize();
        if (m_viewport)
            (*m_viewport)->set_ui_scale(float(devicePixelRatio()));
        scheduleRender();
        break;
    // Objects dragged from the content browser (ADR-0020): materials and textures land on the
    // object under the pointer, highlighted while dragged over; meshes, cameras and lights become
    // new objects where they're dropped.
    case QEvent::DragEnter:
    case QEvent::DragMove: {
        auto* drag = static_cast<QDropEvent*>(event);
        // A glTF file from Finder opens, and an HDR image becomes the environment, wherever
        // they're dropped.
        if (!objectdrag::gltfFile(drag->mimeData()).isEmpty() || !objectdrag::hdrFile(drag->mimeData()).isEmpty()) {
            if (m_viewport && (*m_viewport)->set_drop_target(0))
                scheduleRender();
            drag->acceptProposedAction();
            return true;
        }
        const auto object = objectdrag::decode(drag->mimeData());
        // Image files from Finder drop as textures do: onto the object under the pointer.
        const bool images = !objectdrag::imageFiles(drag->mimeData()).isEmpty();
        const quint8 kind = images ? 1
            : object && objectdrag::usable(m_controller, *object)
            ? mishmesh::drop_kind(rust::Str(object->table.toStdString()))
            : 0;
        quint64 target = 0;
        bool accepted = false;
        if (kind != 0 && m_viewport) {
            const QPointF p = pixelPosition(drag->position());
            const mishmesh::DropPoint point = (*m_viewport)->drop_at(m_controller.document(), float(p.x()), float(p.y()));
            accepted = kind == 2 || point.node != 0;
            target = kind == 1 ? point.node : 0;
        }
        if (m_viewport && (*m_viewport)->set_drop_target(target))
            scheduleRender();
        // Entering takes any object that can drop here, so moves keep coming while it's over
        // empty space.
        if (accepted || (event->type() == QEvent::DragEnter && kind != 0))
            drag->acceptProposedAction();
        else
            drag->ignore();
        return true;
    }
    case QEvent::DragLeave:
        if (m_viewport && (*m_viewport)->set_drop_target(0))
            scheduleRender();
        return true;
    case QEvent::Drop: {
        auto* drop = static_cast<QDropEvent*>(event);
        if (m_viewport && (*m_viewport)->set_drop_target(0))
            scheduleRender();
        if (const QString file = objectdrag::gltfFile(drop->mimeData()); !file.isEmpty()) {
            drop->acceptProposedAction();
            emit fileDropped(file);
            return true;
        }
        if (const QString file = objectdrag::hdrFile(drop->mimeData()); !file.isEmpty()) {
            drop->acceptProposedAction();
            // The background turns on in this view.
            emit activated();
            emit fileDropped(file);
            return true;
        }
        const auto object = objectdrag::decode(drop->mimeData());
        const QStringList images = objectdrag::imageFiles(drop->mimeData());
        if (!images.isEmpty() && m_viewport) {
            const QPointF p = pixelPosition(drop->position());
            const mishmesh::DropPoint point = (*m_viewport)->drop_at(m_controller.document(), float(p.x()), float(p.y()));
            if (point.node == 0)
                return true;
            drop->acceptProposedAction();
            emit activated();
            QTimer::singleShot(0, this, [this, images, node = point.node] {
                m_controller.beginInteraction(tr("Drop Image"));
                const QList<quint64> made = objectdrag::addTextures(m_controller, images.mid(0, 1));
                if (!made.isEmpty())
                    m_controller.run(QStringLiteral("object.drop"), {{"table", "Texture"},
                                                                     {"row", QString::number(made.first())},
                                                                     {"node", QString::number(node)}});
                m_controller.endInteraction();
            });
            return true;
        }
        if (!object || !m_viewport)
            return true;
        const QPointF p = pixelPosition(drop->position());
        const mishmesh::DropPoint point = (*m_viewport)->drop_at(m_controller.document(), float(p.x()), float(p.y()));
        QJsonObject args{{"table", object->table},
                         {"row", QString::number(object->row)},
                         {"at", QJsonArray{point.x, point.y, point.z}}};
        if (point.node != 0)
            args[QStringLiteral("node")] = QString::number(point.node);
        emit activated();
        // After the drop returns: the drag's source may be rebuilt by the change. An object of
        // another document is copied in first.
        QTimer::singleShot(0, this, [this, args, dragged = *object]() mutable {
            objectdrag::land(m_controller, dragged, tr("Drop"), [this, &args](quint64 row) {
                args[QStringLiteral("row")] = QString::number(row);
                m_controller.run(QStringLiteral("object.drop"), args);
            });
        });
        drop->acceptProposedAction();
        return true;
    }
    default:
        break;
    }
    return QWindow::event(event);
}

QSize ViewportWindow::pixelSize() const
{
    const qreal ratio = devicePixelRatio();
    return {qRound(width() * ratio), qRound(height() * ratio)};
}

void ViewportWindow::ensureViewport()
{
    if (m_viewport || m_failed)
        return;

    const auto surface = nativeSurface(*this);
    if (!surface) {
        m_failed = true;
        qWarning("viewport: no native surface support on this platform yet");
        return;
    }

    const QSize size = pixelSize();
    try {
        m_viewport.emplace(m_gpu.create_viewport(*surface, static_cast<std::uint32_t>(size.width()),
                                                 static_cast<std::uint32_t>(size.height())));
        (*m_viewport)->frame_scene(m_controller.document());
        (*m_viewport)->set_gizmo_mode(static_cast<uint8_t>(m_gizmoMode));
        (*m_viewport)->set_grid_visible(m_gridVisible);
        (*m_viewport)->set_arcball(m_arcball);
        (*m_viewport)->set_scene_lights(m_sceneLights);
        (*m_viewport)->set_wireframe(m_wireframe);
        (*m_viewport)->set_wireframe_only(m_wireframeOnly);
        (*m_viewport)->set_uv_checker(m_uvChecker);
        (*m_viewport)->set_studio_environment(m_studioEnvironment);
        (*m_viewport)->set_environment_background(m_environmentBackground);
        (*m_viewport)->set_ui_scale(float(devicePixelRatio()));
        (*m_viewport)->set_view_label(mishmesh::utf8(m_label));
        (*m_viewport)->set_highlight(m_highlight.isValid() ? int(m_highlight.rgb() & 0xffffff) : -1);
        (*m_viewport)->set_uv_editor(m_uvEditor);
        (*m_viewport)->set_local_orientation(m_localOrientation);
        (*m_viewport)->set_corner_button(m_cornerButton);
        (*m_viewport)->set_uv_set(m_uvSet);
        (*m_viewport)->set_uv_texture(m_uvTexture);
        if (m_preset) {
            (*m_viewport)->set_orthographic(m_preset->second);
            if (!m_preset->first.isEmpty())
                (*m_viewport)->view_from(mishmesh::utf8(m_preset->first), false);
            m_preset.reset();
        }
    } catch (const rust::Error& error) {
        m_failed = true;
        qWarning("viewport: %s", error.what());
    }
}

void ViewportWindow::syncSize()
{
    if (!m_viewport)
        return;
    const QSize size = pixelSize();
    (*m_viewport)->resize(static_cast<std::uint32_t>(size.width()), static_cast<std::uint32_t>(size.height()));
}

void ViewportWindow::renderNow()
{
    qCDebug(lcViewport) << "render requested, exposed:" << isExposed() << "viewport:" << m_viewport.has_value();
    if (!isExposed())
        return;
    ensureViewport();
    if (!m_viewport)
        return;

    try {
        if (!(*m_viewport)->render(m_controller.document())) {
            // Skipped (occluded window, outdated surface, timeout): let Qt retry when it next
            // updates the window rather than spinning here.
            qCDebug(lcViewport) << "frame skipped";
            requestUpdate();
            return;
        }
        qCDebug(lcViewport) << "frame presented";
        // A turn to an axis view takes a few frames.
        if ((*m_viewport)->animating())
            scheduleRender();
        syncViewState();
        if (!m_presentedFirstFrame) {
            m_presentedFirstFrame = true;
            const QSize size = pixelSize();
            qInfo("viewport: first frame presented at %dx%d px", size.width(), size.height());
        }
    } catch (const rust::Error& error) {
        // Exceptions must not unwind through Qt's event loop; stop rendering instead.
        m_viewport.reset();
        m_failed = true;
        qWarning("viewport: %s", error.what());
    }
}
