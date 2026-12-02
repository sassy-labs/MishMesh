#pragma once

#include <QImage>
#include <QPixmap>
#include <QPointF>
#include <QWidget>

class DocumentController;
class QLabel;
class QTimer;
namespace mishmesh {
struct Gpu;
}

// A large preview of one asset, opened with Space in the content browser as Finder's Quick Look
// is: images and textures at full size (scroll or pinch to zoom, drag to pan, double-click to fit),
// scenes, nodes, meshes and materials rendered to fill the window (drag to turn them), and the
// rest as their kind's symbol. Below, the object's name and what it is (an image's size, format
// and bytes). It's a panel without a title bar, on a translucent material, as Quick Look's is:
// the close button in the top left corner, or Space or Escape, closes it; dragging anywhere but a
// zoomed picture or a render moves it. The content browser keeps it on its current item.
class QuickLook final : public QWidget
{
    Q_OBJECT

public:
    QuickLook(DocumentController& controller, const mishmesh::Gpu* gpu, QWidget* parent);

    // Shows `row` of `table`, titled `title`, opening the window if it's closed.
    void showObject(const QString& table, quint64 row, const QString& title);
    bool showing(const QString& table, quint64 row) const;

signals:
    // Arrow keys, for the content browser to move to the next item: -1 or +1, by `rows` grid rows.
    void step(int direction, bool rows);

protected:
    void paintEvent(QPaintEvent* event) override;
    void showEvent(QShowEvent* event) override;
    void resizeEvent(QResizeEvent* event) override;
    void keyPressEvent(QKeyEvent* event) override;
    void mousePressEvent(QMouseEvent* event) override;
    void mouseMoveEvent(QMouseEvent* event) override;
    void mouseDoubleClickEvent(QMouseEvent* event) override;
    void wheelEvent(QWheelEvent* event) override;
    void mouseReleaseEvent(QMouseEvent* event) override;
    void leaveEvent(QEvent* event) override;
    bool event(QEvent* event) override;

private:
    bool isPicture() const;
    void reload();
    void render();
    QRectF pictureRect() const;
    void zoomAt(qreal factor, QPointF at);
    QRect contentRect() const;
    QRect closeRect() const;
    // Whether a press at `at` pans or turns the picture rather than moving the window.
    bool grabsPicture(QPointF at) const;
    // The picture as drawn: m_image converted once, and scaled smoothly to the size shown once the
    // zoom rests (while it changes, the unscaled one is drawn faster, less smoothly).
    void updateScaled();

    DocumentController& m_controller;
    const mishmesh::Gpu* m_gpu;
    QString m_table;
    quint64 m_row = 0;
    QString m_title;
    QString m_details;
    // An image's pixels, or the last render.
    QImage m_image;
    QPixmap m_pixmap;
    QPixmap m_scaled;
    QTimer* m_scaleTimer;
    bool m_hoverClose = false;
    bool m_pressClose = false;
    bool m_grabbing = false;
    // Images: the zoom (1 = one image pixel per point; 0 = fit) and the picture's centre's offset.
    qreal m_zoom = 0;
    QPointF m_pan;
    // Renders: how far the pointer turned the object.
    float m_yaw = 0;
    float m_pitch = 0;
    QPointF m_last;
    QTimer* m_renderTimer;
};
