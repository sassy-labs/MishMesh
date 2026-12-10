#pragma once

#include "core/MishMesh.hpp"

#include <QColor>
#include <QWindow>

#include <optional>

class DocumentController;

// A native window the core's wgpu viewport renders the document into. It is embedded in the
// widget tree with QWidget::createWindowContainer and renders on demand: on expose, resize,
// document changes and input. A left click selects (Shift toggles), a left drag on a gizmo handle
// moves, rotates or scales the selection depending on the gizmo mode (Esc cancels), and a left
// drag anywhere else orbits (Shift pans). Middle drag orbits too, Shift+middle pans, the wheel
// zooms; the View menu frames the selection or the scene. Tab toggles edit mode on the active mesh, where clicks select
// its points, edges or faces and the gizmo transforms them. The core draws a navigation cube in
// the corner (click a face to look from that side) and, while a camera is selected or pinned, a
// preview of what it sees; the view can be orthographic, look along an axis or through a camera.
class ViewportWindow final : public QWindow
{
    Q_OBJECT

public:
    enum GizmoMode { Move = 0, Rotate = 1, Scale = 2 };
    Q_ENUM(GizmoMode)

    // True when this platform and Qt platform plugin hand out native windows the core can render
    // into. Headless plugins (offscreen, minimal) never do.
    static bool isSupported();

    // `gpu` and `controller` must outlive the window.
    ViewportWindow(const mishmesh::Gpu& gpu, DocumentController& controller);

    bool isGridVisible() const { return m_gridVisible; }
    void setGridVisible(bool visible);

    // Arcball orbiting (ADR-0056): dragging tumbles and rolls the view freely, rather than
    // turning it about +Y.
    bool isArcball() const { return m_arcball; }
    void setArcball(bool arcball);

    // Fly mode (ADR-0057): WASD and the pointer move the view until a click or Return keeps it,
    // or Esc puts it back.
    void startFly();
    bool isFlying() const { return m_flying; }

    // What lights the scene: the document's punctual lights and the studio environment.
    bool sceneLights() const { return m_sceneLights; }
    void setSceneLights(bool on);
    // Edges over the surfaces, edges alone (seen through), and the UV checker.
    bool wireframe() const { return m_wireframe; }
    void setWireframe(bool on);
    bool wireframeOnly() const { return m_wireframeOnly; }
    void setWireframeOnly(bool on);
    bool uvChecker() const { return m_uvChecker; }
    void setUvChecker(bool on);
    bool studioEnvironment() const { return m_studioEnvironment; }
    void setStudioEnvironment(bool on);
    // The environment drawn behind the scene instead of the plain background.
    bool environmentBackground() const { return m_environmentBackground; }
    void setEnvironmentBackground(bool on);

    // Makes this view's orbit target where commands add new objects.
    void placeAtTarget();

    GizmoMode gizmoMode() const { return m_gizmoMode; }
    // Whether the gizmo's axes are the node's own (in edit mode, the selection's normal, which
    // extrude also follows) rather than the world's.
    bool isLocalOrientation() const { return m_localOrientation; }
    void setLocalOrientation(bool local);
    // Ignored mid-drag; `gizmoModeChanged` reports the mode that's in effect either way.
    void setGizmoMode(GizmoMode mode);

    // The view: its projection, the axis it looks along ("Top", or empty) and the camera node it
    // looks through (0 for none). `viewChanged` reports changes from any source.
    bool isOrthographic() const { return m_orthographic; }
    void setOrthographic(bool orthographic);
    QString axisView() const { return m_axisView; }
    // Looks from an axis view's side ("Front", "Top", ...), turning there unless `animate` is off.
    void viewFrom(const QString& axis, bool animate = true);
    quint64 lookingThrough() const { return m_lookingThrough; }
    void lookThrough(quint64 node);
    // How the view starts out, once its core viewport exists: from `axis` (or as it is, if
    // empty), orthographic or not.
    void presetView(const QString& axis, bool orthographic);

    // The UV editor (ADR-0023): whether the view is one, the UV set it shows and the texture
    // behind it (0: a checkerboard). `viewChanged` reports changes.
    bool isUvEditor() const { return m_uvEditor; }
    void setUvEditor(bool on);
    quint32 uvSet() const { return m_uvSet; }
    void setUvSet(quint32 set);
    quint64 uvTexture() const { return m_uvTexture; }
    void setUvTexture(quint64 texture);

    // The view's name, drawn by the core in its top left corner; clicking it asks for a menu of
    // views (`viewMenuRequested`).
    void setViewLabel(const QString& label);
    // Outlines the view, the active one of several; an invalid colour for none.
    void setHighlight(const QColor& color);
    // Shows the button in the bottom right corner that brings the hidden bottom panel back.
    void setCornerButton(bool on);

    // Frames the whole scene; frames the selection (in edit mode the selected elements), or
    // the scene if nothing is selected; pans to centre the selection, to orbit around it.
    void frameScene();
    void frameSelection();
    void centerOnSelection();

    // Whether a modal tool with a value runs (bevel, inset, extrude, loop cut), which takes typed
    // keys (ADR-0049).
    bool toolRunning() const;
    // Fly mode's key or mouse handling; returns whether flying took the event.
    bool flyKey(QKeyEvent* event, bool down);
    void flyLook(const QPoint& global);
    // After an event that may have ended fly mode: gives back the pointer if it did.
    void syncFlying();
    // Starts command `id`'s modal tool (such as inset) at the mouse pointer. Returns whether it
    // started; if not, the command should run as usual.
    bool startTool(const QString& id);

signals:
    void gizmoModeChanged(GizmoMode mode);
    // A mouse button went down in the viewport, making it the one view options apply to.
    void activated();
    void viewChanged();
    // The view's label was clicked: a menu of views should open at `global`.
    void viewMenuRequested(const QPoint& global);
    // A right click while nothing is in progress (a right click cancels drags and tools).
    void contextMenuRequested(const QPoint& global);
    // The corner button was clicked.
    void cornerButtonClicked();
    // Fly mode started or ended.
    void flyingChanged(bool flying);
    // A .glb or .gltf file was dropped on the view from Finder, which the window should open,
    // or an .hdr or .exr one, which should become the environment.
    void fileDropped(const QString& path);

protected:
    void exposeEvent(QExposeEvent* event) override;
    void resizeEvent(QResizeEvent* event) override;
    void mousePressEvent(QMouseEvent* event) override;
    void mouseMoveEvent(QMouseEvent* event) override;
    void mouseReleaseEvent(QMouseEvent* event) override;
    void wheelEvent(QWheelEvent* event) override;
    void keyPressEvent(QKeyEvent* event) override;
    void keyReleaseEvent(QKeyEvent* event) override;
    bool event(QEvent* event) override;

private:
    QSize pixelSize() const;
    QPointF pixelPosition(const QPointF& logical) const;
    void ensureViewport();
    void syncSize();
    void renderNow();
    void scheduleRender();
    // Reads the view's state from the core and reports a change.
    void syncViewState();

    const mishmesh::Gpu& m_gpu;
    DocumentController& m_controller;
    std::optional<rust::Box<mishmesh::Viewport>> m_viewport;
    bool m_failed = false;
    bool m_presentedFirstFrame = false;
    bool m_renderScheduled = false;
    GizmoMode m_gizmoMode = Move;
    bool m_gridVisible = true;
    bool m_arcball = false;
    bool m_flying = false;
    // Fly mode: where the pointer last was, globally, for how far it moved.
    QPoint m_flyPointer;
    bool m_sceneLights = true;
    bool m_wireframe = false;
    bool m_wireframeOnly = false;
    bool m_uvChecker = false;
    bool m_studioEnvironment = true;
    bool m_environmentBackground = false;
    bool m_orthographic = false;
    QString m_axisView;
    quint64 m_lookingThrough = 0;
    // A preset waiting for the core viewport.
    std::optional<std::pair<QString, bool>> m_preset;
    QString m_label;
    QColor m_highlight;
    bool m_uvEditor = false;
    bool m_localOrientation = false;
    bool m_cornerButton = false;
    quint32 m_uvSet = 0;
    quint64 m_uvTexture = 0;
};
