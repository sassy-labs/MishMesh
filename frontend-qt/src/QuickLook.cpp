#include "QuickLook.hpp"

#include "DocumentController.hpp"
#include "InspectorStyle.hpp"
#include "PreviewCache.hpp"
#ifdef Q_OS_MACOS
#include "MacWindow.hpp"
#endif

#include <QJsonDocument>
#include <QJsonObject>
#include <QKeyEvent>
#include <QLocale>
#include <QMouseEvent>
#include <QNativeGestureEvent>
#include <QPainter>
#include <QPainterPath>
#include <QTimer>
#include <QWheelEvent>
#include <QWindow>

#include <algorithm>
#include <cmath>

namespace {

// The footer's height, under the picture, and the strip above it holding the close button.
constexpr int Footer = 44;
constexpr int Header = 40;
// The close button's diameter, and its centre's distance from the window's top and left edges.
constexpr int CloseSize = 24;
constexpr int CloseInset = 10;
// Corners drawn where there's no native window to round them.
constexpr qreal Corner = 12;
// Renders' largest side, in pixels.
constexpr int MaxRender = 2048;

QString formatName(const QString& mime)
{
    if (mime == QLatin1String("image/png"))
        return QStringLiteral("PNG");
    if (mime == QLatin1String("image/jpeg"))
        return QStringLiteral("JPEG");
    if (mime == QLatin1String("image/webp"))
        return QStringLiteral("WebP");
    return mime.isEmpty() ? QObject::tr("Unknown format") : mime;
}

// Two cells of a checkerboard, tiled under transparency as image viewers draw it.
const QBrush& checkerboard()
{
    static const QBrush brush = [] {
        constexpr int cell = 8;
        QPixmap tile(cell * 2, cell * 2);
        tile.fill(QColor(204, 204, 204));
        QPainter painter(&tile);
        painter.fillRect(cell, 0, cell, cell, QColor(153, 153, 153));
        painter.fillRect(0, cell, cell, cell, QColor(153, 153, 153));
        return QBrush(tile);
    }();
    return brush;
}

} // namespace

QuickLook::QuickLook(DocumentController& controller, const mishmesh::Gpu* gpu, QWidget* parent)
#ifdef Q_OS_MACOS
    : QWidget(parent, Qt::Tool)
#else
    : QWidget(parent, Qt::Tool | Qt::FramelessWindowHint)
#endif
    , m_controller(controller)
    , m_gpu(gpu)
    , m_renderTimer(new QTimer(this))
    , m_scaleTimer(new QTimer(this))
{
    setAttribute(Qt::WA_DeleteOnClose, false);
    setAttribute(Qt::WA_TranslucentBackground);
    setMinimumSize(240, 240);
    resize(640, 600);
    // For the close button's hover.
    setMouseTracking(true);
    setFocusPolicy(Qt::StrongFocus);
#ifdef Q_OS_MACOS
    setWindowFlag(Qt::ExpandedClientAreaHint);
    setWindowFlag(Qt::NoTitleBarBackgroundHint);
#endif
    m_renderTimer->setSingleShot(true);
    connect(m_renderTimer, &QTimer::timeout, this, &QuickLook::render);
    m_scaleTimer->setSingleShot(true);
    connect(m_scaleTimer, &QTimer::timeout, this, [this] {
        updateScaled();
        update();
    });
    // The object may change (or go) while it's shown.
    connect(&m_controller, &DocumentController::changed, this, [this](bool document, bool, bool, bool) {
        if (document && isVisible())
            reload();
    });
    connect(&m_controller, &DocumentController::documentReplaced, this, &QWidget::close);
}

bool QuickLook::isPicture() const
{
    return m_table == QLatin1String("Image") || m_table == QLatin1String("Texture");
}

bool QuickLook::showing(const QString& table, quint64 row) const
{
    return isVisible() && table == m_table && row == m_row;
}

void QuickLook::showObject(const QString& table, quint64 row, const QString& title)
{
    const bool same = table == m_table && row == m_row;
    m_table = table;
    m_row = row;
    m_title = title;
    setWindowTitle(title);
    if (!same) {
        m_zoom = 0;
        m_pan = {};
        m_yaw = 0;
        m_pitch = 0;
    }
    reload();
    if (!isVisible()) {
        // Centred over the window it belongs to, as Quick Look opens.
        if (QWidget* window = parentWidget() ? parentWidget()->window() : nullptr)
            move(window->geometry().center() - rect().center());
        show();
    }
    raise();
}

void QuickLook::reload()
{
    const mishmesh::Document& document = m_controller.document();
    m_details.clear();
    if (isPicture()) {
        const mishmesh::ImagePixels pixels = mishmesh::image_pixels(document, mishmesh::utf8(m_table), m_row);
        m_image = pixels.rgba.empty()
            ? QImage()
            : QImage(pixels.rgba.data(), int(pixels.width), int(pixels.height), int(pixels.width) * 4,
                     QImage::Format_RGBA8888)
                  .copy();
        m_pixmap = QPixmap::fromImage(m_image);
        m_scaled = {};
        const QJsonObject info = QJsonDocument::fromJson(
                                     mishmesh::toQString(mishmesh::image_info(document, mishmesh::utf8(m_table), m_row))
                                         .toUtf8())
                                     .object();
        if (!info.isEmpty())
            m_details = tr("%1 × %2 pixels · %3 · %4")
                            .arg(info[QStringLiteral("width")].toInt())
                            .arg(info[QStringLiteral("height")].toInt())
                            .arg(formatName(info[QStringLiteral("format")].toString()))
                            .arg(QLocale().formattedDataSize(info[QStringLiteral("bytes")].toInteger()));
        else
            m_details = tr("The image can't be read");
        update();
        return;
    }
    m_details = m_table;
    m_image = {};
    m_pixmap = {};
    m_scaled = {};
    if (m_gpu && PreviewCache::previewable(m_table)) {
        m_details = tr("%1 · Drag to turn it").arg(m_table);
        render();
    } else {
        update();
    }
}

QRect QuickLook::contentRect() const
{
    return rect().adjusted(0, Header, 0, -Footer);
}

QRect QuickLook::closeRect() const
{
    return QRect(CloseInset, CloseInset, CloseSize, CloseSize);
}

bool QuickLook::grabsPicture(QPointF at) const
{
    if (m_image.isNull() || !contentRect().contains(at.toPoint()) || !pictureRect().contains(at))
        return false;
    // A picture that fits moves the window, as in Quick Look; zoomed in, it pans.
    return !isPicture() || m_zoom > 0;
}

void QuickLook::updateScaled()
{
    m_scaled = {};
    if (m_pixmap.isNull())
        return;
    const QSize size = (pictureRect().size() * devicePixelRatioF()).toSize();
    // Magnified pictures draw unscaled (texels stay crisp); smaller ones are scaled once here.
    if (size.isEmpty() || size.width() >= m_pixmap.width())
        return;
    m_scaled = m_pixmap.scaled(size, Qt::IgnoreAspectRatio, Qt::SmoothTransformation);
    m_scaled.setDevicePixelRatio(devicePixelRatioF());
}

void QuickLook::render()
{
    if (!m_gpu || isPicture() || !PreviewCache::previewable(m_table))
        return;
    const QRect area = contentRect();
    const int size = std::clamp(int(std::min(area.width(), area.height()) * devicePixelRatioF()), 64, MaxRender);
    const rust::Vec<uint8_t> pixels = m_gpu->render_preview_turned(m_controller.document(), mishmesh::utf8(m_table),
                                                                   m_row, uint32_t(size), m_yaw, m_pitch);
    if (pixels.size() == size_t(size) * size_t(size) * 4)
        m_image = QImage(pixels.data(), size, size, size * 4, QImage::Format_RGBA8888).copy();
    else
        m_image = {};
    m_pixmap = QPixmap::fromImage(m_image);
    m_scaled = {};
    update();
}

QRectF QuickLook::pictureRect() const
{
    const QRectF area = contentRect().adjusted(12, 12, -12, -4);
    if (m_image.isNull())
        return {};
    if (!isPicture()) {
        const qreal side = std::min(area.width(), area.height());
        return QRectF(area.center() - QPointF(side, side) / 2, QSizeF(side, side));
    }
    // 100% is one image pixel to a screen pixel.
    const QSizeF native = QSizeF(m_image.width(), m_image.height()) / devicePixelRatioF();
    const qreal fit = std::min({area.width() / native.width(), area.height() / native.height(), 1.0});
    const qreal zoom = m_zoom > 0 ? m_zoom : fit;
    const QSizeF size = native * zoom;
    return QRectF(area.center() + m_pan - QPointF(size.width(), size.height()) / 2, size);
}

void QuickLook::paintEvent(QPaintEvent*)
{
    QPainter painter(this);
#ifndef Q_OS_MACOS
    // The panel's surface; on macOS it's the window's material.
    painter.setRenderHint(QPainter::Antialiasing);
    painter.setPen(Qt::NoPen);
    painter.setBrush(palette().color(QPalette::Window));
    painter.drawRoundedRect(QRectF(rect()), Corner, Corner);
    painter.setRenderHint(QPainter::Antialiasing, false);
#endif
    const QRect area = contentRect();
    painter.save();
    painter.setClipRect(area.adjusted(0, -Header, 0, 0));
    if (!m_pixmap.isNull()) {
        const QRectF target = pictureRect();
        if (isPicture()) {
            painter.setBrushOrigin(target.topLeft());
            painter.fillRect(target, checkerboard());
        } else {
            QPainterPath clip;
            clip.addRoundedRect(target, 10, 10);
            painter.setRenderHint(QPainter::Antialiasing);
            painter.setClipPath(clip, Qt::IntersectClip);
        }
        if (!m_scaled.isNull() && m_scaled.size() == (target.size() * devicePixelRatioF()).toSize()) {
            painter.drawPixmap(target.topLeft(), m_scaled);
        } else {
            // Magnified texels stay crisp, as in an image editor; a changing zoom draws fast
            // until the smooth scale above is made.
            const qreal shown = target.width() * devicePixelRatioF();
            const bool magnified = shown > m_pixmap.width() * 1.5;
            painter.setRenderHint(QPainter::SmoothPixmapTransform, !magnified && !m_scaleTimer->isActive());
            painter.drawPixmap(target, m_pixmap, QRectF(m_pixmap.rect()));
            if (shown < m_pixmap.width() - 0.5 && !m_scaleTimer->isActive())
                m_scaleTimer->start(0);
        }
    } else {
        // The kind's symbol, large.
        const int side = std::min(area.width(), area.height()) / 3;
        const QRect symbol(area.center() - QPoint(side, side) / 2, QSize(side, side));
        inspectorstyle::objectIcon(m_table).paint(&painter, symbol);
    }
    painter.restore();

    // The close button, a cross in a circle, brighter under the pointer.
    painter.setRenderHint(QPainter::Antialiasing);
    QColor ring = palette().color(QPalette::WindowText);
    ring.setAlphaF(m_pressClose ? 0.32 : m_hoverClose ? 0.22 : 0.12);
    painter.setPen(Qt::NoPen);
    painter.setBrush(ring);
    const QRectF close = closeRect();
    painter.drawEllipse(close);
    QPen cross(palette().color(QPalette::WindowText), 1.6, Qt::SolidLine, Qt::RoundCap);
    QColor crossColor = cross.color();
    crossColor.setAlphaF(m_hoverClose ? 0.95 : 0.7);
    cross.setColor(crossColor);
    painter.setPen(cross);
    const qreal arm = CloseSize * 0.17;
    painter.drawLine(close.center() + QPointF(-arm, -arm), close.center() + QPointF(arm, arm));
    painter.drawLine(close.center() + QPointF(-arm, arm), close.center() + QPointF(arm, -arm));
    painter.setRenderHint(QPainter::Antialiasing, false);

    QFont title = font();
    title.setWeight(QFont::DemiBold);
    painter.setFont(title);
    painter.setPen(palette().color(QPalette::WindowText));
    const QRect footer(0, height() - Footer, width(), Footer);
    painter.drawText(footer.adjusted(12, 4, -12, -Footer / 2), Qt::AlignHCenter | Qt::AlignBottom,
                     painter.fontMetrics().elidedText(m_title, Qt::ElideMiddle, width() - 24));
    painter.setFont(font());
    painter.setPen(palette().color(QPalette::PlaceholderText));
    QString details = m_details;
    if (isPicture() && !m_image.isNull()) {
        const qreal shown = pictureRect().width() * devicePixelRatioF() / m_image.width();
        details += QStringLiteral(" · %1%").arg(std::lround(shown * 100));
    }
    painter.drawText(footer.adjusted(12, Footer / 2, -12, -6), Qt::AlignHCenter | Qt::AlignTop, details);
}

void QuickLook::showEvent(QShowEvent* event)
{
    QWidget::showEvent(event);
#ifdef Q_OS_MACOS
    macwindow::panelChrome(this);
#endif
}

void QuickLook::resizeEvent(QResizeEvent* event)
{
    QWidget::resizeEvent(event);
    m_scaled = {};
    if (!isPicture())
        m_renderTimer->start(60);
}

void QuickLook::keyPressEvent(QKeyEvent* event)
{
    switch (event->key()) {
    case Qt::Key_Space:
    case Qt::Key_Escape:
        close();
        return;
    case Qt::Key_Left:
        emit step(-1, false);
        return;
    case Qt::Key_Right:
        emit step(1, false);
        return;
    case Qt::Key_Up:
        emit step(-1, true);
        return;
    case Qt::Key_Down:
        emit step(1, true);
        return;
    case Qt::Key_0:
        m_zoom = 0;
        m_pan = {};
        update();
        return;
    case Qt::Key_1:
        if (isPicture()) {
            m_zoom = 1;
            update();
        }
        return;
    case Qt::Key_Plus:
    case Qt::Key_Equal:
        zoomAt(1.25, contentRect().center());
        return;
    case Qt::Key_Minus:
        zoomAt(0.8, contentRect().center());
        return;
    default:
        QWidget::keyPressEvent(event);
    }
}

void QuickLook::zoomAt(qreal factor, QPointF at)
{
    if (!isPicture() || m_image.isNull())
        return;
    const QRectF before = pictureRect();
    const QSizeF native = QSizeF(m_image.width(), m_image.height()) / devicePixelRatioF();
    const qreal current = before.width() / native.width();
    const qreal zoom = std::clamp(current * factor, 0.02, 64.0);
    // The point under the pointer stays under it.
    const QPointF image = (at - before.topLeft()) / current;
    m_zoom = zoom;
    const QRectF area = contentRect().adjusted(12, 12, -12, -4);
    const QPointF topLeft = at - image * zoom;
    const QSizeF size = native * zoom;
    m_pan = topLeft + QPointF(size.width(), size.height()) / 2 - area.center();
    m_scaled = {};
    m_scaleTimer->start(150);
    update();
}

void QuickLook::mousePressEvent(QMouseEvent* event)
{
    m_last = event->position();
    m_grabbing = false;
    if (event->button() != Qt::LeftButton)
        return;
    if (closeRect().contains(event->position().toPoint())) {
        m_pressClose = true;
        update();
        return;
    }
    if (grabsPicture(event->position())) {
        m_grabbing = true;
        return;
    }
#ifdef Q_OS_MACOS
    macwindow::startWindowDrag(this);
#else
    windowHandle()->startSystemMove();
#endif
}

void QuickLook::mouseMoveEvent(QMouseEvent* event)
{
    const bool hover = closeRect().contains(event->position().toPoint());
    if (hover != m_hoverClose) {
        m_hoverClose = hover;
        update(closeRect());
    }
    if (!m_grabbing)
        return;
    const QPointF delta = event->position() - m_last;
    m_last = event->position();
    if (isPicture()) {
        m_pan += delta;
        update();
    } else {
        m_yaw -= float(delta.x()) * 0.01f;
        m_pitch += float(delta.y()) * 0.01f;
        // Once the moves already queued are in.
        if (!m_renderTimer->isActive())
            m_renderTimer->start(0);
    }
}

void QuickLook::mouseReleaseEvent(QMouseEvent* event)
{
    m_grabbing = false;
    if (m_pressClose) {
        m_pressClose = false;
        update(closeRect());
        if (closeRect().contains(event->position().toPoint()))
            close();
    }
}

void QuickLook::leaveEvent(QEvent* event)
{
    QWidget::leaveEvent(event);
    if (m_hoverClose) {
        m_hoverClose = false;
        update(closeRect());
    }
}

void QuickLook::mouseDoubleClickEvent(QMouseEvent*)
{
    m_zoom = 0;
    m_pan = {};
    m_yaw = 0;
    m_pitch = 0;
    if (isPicture())
        update();
    else
        render();
}

void QuickLook::wheelEvent(QWheelEvent* event)
{
    if (!isPicture())
        return;
    // A trackpad's two-finger scroll pans, as in Preview; a mouse wheel (or with Ctrl/Cmd) zooms.
    const bool trackpad = event->phase() != Qt::NoScrollPhase || !event->pixelDelta().isNull();
    if (trackpad && !(event->modifiers() & Qt::ControlModifier)) {
        if (m_zoom == 0)
            m_zoom = pictureRect().width() * devicePixelRatioF() / std::max(1, m_image.width());
        m_pan += event->pixelDelta();
        update();
        return;
    }
    zoomAt(std::pow(1.0015, event->angleDelta().y()), event->position());
}

bool QuickLook::event(QEvent* event)
{
    if (event->type() == QEvent::NativeGesture) {
        auto* gesture = static_cast<QNativeGestureEvent*>(event);
        if (gesture->gestureType() == Qt::ZoomNativeGesture) {
            zoomAt(1.0 + gesture->value(), gesture->position());
            return true;
        }
        if (gesture->gestureType() == Qt::SmartZoomNativeGesture) {
            mouseDoubleClickEvent(nullptr);
            return true;
        }
    }
    if (event->type() == QEvent::ShortcutOverride) {
        // Space closes it rather than playing the animation.
        auto* key = static_cast<QKeyEvent*>(event);
        if (key->key() == Qt::Key_Space && key->modifiers() == Qt::NoModifier) {
            event->accept();
            return true;
        }
    }
    return QWidget::event(event);
}
