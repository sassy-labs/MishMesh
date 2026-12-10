#pragma once

#include "ViewportWindow.hpp"

#include <QJsonObject>
#include <QWidget>

#include <array>

class DocumentController;
class QMenu;
class QSplitter;

// The central area: one viewport, two side by side, or four in a 2×2 grid, separated by
// draggable thin lines. Each viewport has its own camera; they all draw the same document with
// GPU resources shared through the core. The gizmo mode applies to every viewport, view options
// such as the grid to the active one: the last one clicked, outlined while more than one shows.
// Viewports hidden by a smaller layout keep their cameras for when they come back. Each names
// its view in its top left corner ("User Perspective", "Top Orthographic", a camera), drawn by
// the core since widgets can't sit over the native view; clicking the name opens a menu to
// change it, or to make the view a UV editor (ADR-0023). The extra views of the split and quad layouts start out orthographic, from the front
// (split; in quad view also from the top and the right), as Blender's quad view does.
class ViewportArea final : public QWidget
{
    Q_OBJECT

public:
    enum Layout { Single = 1, SideBySide = 2, Quad = 4 };
    Q_ENUM(Layout)

    // `gpu` and `controller` must outlive the area.
    ViewportArea(const mishmesh::Gpu& gpu, DocumentController& controller, QWidget* parent = nullptr);

    Layout viewportLayout() const { return m_layout; }
    void setViewportLayout(Layout layout);

    ViewportWindow* activeViewport() const { return m_viewports[m_active]; }
    // The widget holding the active viewport, where the adjust panel sits (ADR-0049).
    QWidget* activeContainer() const { return m_containers[m_active]; }
    // Viewport `index` (0 to 3), shown or not.
    ViewportWindow* viewport(int index) const { return m_viewports[index]; }
    // While the bottom panel is hidden, the bottom right view shows a button bringing it back,
    // where the panel's own toggle was (`bottomPanelRequested`).
    void setBottomPanelHidden(bool hidden);

    // Makes `viewport` a UV editor showing a texture of the mesh shown (ADR-0023).
    void showUvEditor(ViewportWindow* viewport);

    // Lists what `viewport` can show into `menu`: perspective or orthographic, the axis views
    // and the scene's cameras to look through.
    void fillViewMenu(QMenu* menu, ViewportWindow* viewport);
    // The active camera node to look through: the active node if it's a camera, else the scene's
    // first camera; 0 if there's none.
    quint64 cameraToLookThrough() const;

    ViewportWindow::GizmoMode gizmoMode() const { return m_gizmoMode; }
    // The gizmo's orientation in every viewport: the world's or (local) the node's own.
    bool isLocalOrientation() const { return m_localOrientation; }
    void setLocalOrientation(bool local);
    // Switches every viewport, or none if one of them is mid-drag; `gizmoModeChanged` reports the
    // mode in effect either way.
    void setGizmoMode(ViewportWindow::GizmoMode mode);

protected:
    void changeEvent(QEvent* event) override;

signals:
    void activeViewportChanged(ViewportWindow* viewport);
    void gizmoModeChanged(ViewportWindow::GizmoMode mode);
    void orientationChanged(bool local);
    void layoutChanged(ViewportArea::Layout layout);
    void bottomPanelRequested();
    void contextMenuRequested(const QPoint& global);

private:
    void activate(int index);
    // Outlines the active view, and puts the bottom panel's button in the bottom right one.
    void updateFrames();
    void updateHeader(int index);
    // The UV editor's menu: its UV sets, textures and packing (ADR-0023).
    void fillUvMenu(QMenu* menu, ViewportWindow* viewport);
    // What the UV editors can show for the mesh they show (see mishmesh::uv_choices).
    QJsonObject uvChoices() const;
    // Shows a texture of the mesh shown, reading the view's UV set if one does; `force` picks
    // again even if the current texture is still the mesh's. With `keepSet` the view's set stays,
    // over a checkerboard where no texture reads it; else it follows the texture chosen.
    void pickUvTexture(ViewportWindow* viewport, bool force, bool keepSet = false);
    // A name for what `viewport` shows.
    QString viewName(const ViewportWindow* viewport) const;

    QSplitter* m_rows;
    std::array<QSplitter*, 2> m_columns;
    std::array<ViewportWindow*, 4> m_viewports;
    std::array<QWidget*, 4> m_containers;
    // Whether each viewport has had its layout's preset view.
    std::array<bool, 4> m_preset{true, false, false, false};
    const mishmesh::Gpu& m_gpu;
    DocumentController& m_controller;
    Layout m_layout = Single;
    int m_active = 0;
    ViewportWindow::GizmoMode m_gizmoMode = ViewportWindow::Move;
    bool m_localOrientation = false;
    bool m_bottomHidden = false;
};
