#include "SegmentedControl.hpp"

#include <QHelpEvent>
#include <QMouseEvent>
#include <QPainter>
#include <QToolTip>

namespace {

constexpr int Inset = 2;
constexpr int SegmentWidth = 32;
constexpr int Height = 28;
constexpr int IconSize = 16;

// Light or dark tints of the text colour, so the control suits either appearance.
QColor tint(const QPalette& palette, double alpha)
{
    QColor color = palette.color(QPalette::WindowText);
    color.setAlphaF(float(alpha));
    return color;
}

} // namespace

SegmentedControl::SegmentedControl(QWidget* parent)
    : QWidget(parent)
{
    setMouseTracking(true);
    setSizePolicy(QSizePolicy::Fixed, QSizePolicy::Fixed);
    setFocusPolicy(Qt::NoFocus);
}

void SegmentedControl::addSegment(const QIcon& icon, const QString& text, const QString& toolTip)
{
    m_segments.append({icon, text, toolTip});
    updateGeometry();
    update();
}

void SegmentedControl::setCurrentIndex(int index)
{
    if (index == m_current)
        return;
    m_current = index;
    update();
}

void SegmentedControl::setSegmentEnabled(int index, bool enabled)
{
    if (m_segments[index].enabled == enabled)
        return;
    m_segments[index].enabled = enabled;
    update();
}

QSize SegmentedControl::sizeHint() const
{
    int width = 2 * Inset;
    for (int i = 0; i < m_segments.size(); ++i)
        width += segmentRect(i).width();
    return {width, Height};
}

QRect SegmentedControl::segmentRect(int index) const
{
    int x = Inset;
    for (int i = 0; i < index; ++i) {
        const Segment& s = m_segments[i];
        x += s.icon.isNull() ? fontMetrics().horizontalAdvance(s.text) + 20 : SegmentWidth;
    }
    const Segment& s = m_segments[index];
    const int width = s.icon.isNull() ? fontMetrics().horizontalAdvance(s.text) + 20 : SegmentWidth;
    return {x, Inset, width, Height - 2 * Inset};
}

int SegmentedControl::segmentAt(const QPoint& at) const
{
    for (int i = 0; i < m_segments.size(); ++i) {
        if (segmentRect(i).contains(at))
            return i;
    }
    return -1;
}

void SegmentedControl::paintEvent(QPaintEvent*)
{
    // A sunken track; the chosen segment a raised thumb in the fields' colour with a hairline.
    QPainter painter(this);
    painter.setRenderHint(QPainter::Antialiasing);
    painter.setPen(Qt::NoPen);
    const QRectF outer = QRectF(rect()).adjusted(0.5, 0.5, -0.5, -0.5);
    painter.setBrush(tint(palette(), 0.06));
    painter.drawRoundedRect(outer, 8, 8);
    for (int i = 0; i < m_segments.size(); ++i) {
        const QRect r = segmentRect(i);
        const Segment& s = m_segments[i];
        if (i == m_current) {
            painter.setBrush(tint(palette(), 0.05));
            painter.drawRoundedRect(QRectF(r).translated(0, 0.75), 6, 6);
            painter.setPen(QPen(palette().color(QPalette::Mid), 1));
            painter.setBrush(palette().color(QPalette::Base));
            painter.drawRoundedRect(QRectF(r).adjusted(0.5, 0.5, -0.5, -0.5), 6, 6);
            painter.setPen(Qt::NoPen);
        } else if (i == m_hovered && s.enabled) {
            painter.setBrush(tint(palette(), 0.05));
            painter.drawRoundedRect(QRectF(r), 6, 6);
        }
        const bool enabled = isEnabled() && s.enabled;
        const QIcon::Mode mode = enabled ? QIcon::Normal : QIcon::Disabled;
        if (!s.icon.isNull()) {
            const QRect iconRect(r.center().x() - IconSize / 2 + 1, r.center().y() - IconSize / 2 + 1, IconSize,
                                 IconSize);
            s.icon.paint(&painter, iconRect, Qt::AlignCenter, mode, i == m_current ? QIcon::On : QIcon::Off);
        } else {
            painter.setPen(tint(palette(), !enabled ? 0.3 : i == m_current ? 1.0 : 0.65));
            painter.drawText(r, Qt::AlignCenter, s.text);
            painter.setPen(Qt::NoPen);
        }
    }
}

void SegmentedControl::mousePressEvent(QMouseEvent* event)
{
    const int index = segmentAt(event->position().toPoint());
    if (event->button() != Qt::LeftButton || index < 0 || !m_segments[index].enabled)
        return;
    setCurrentIndex(index);
    emit activated(index);
}

void SegmentedControl::mouseMoveEvent(QMouseEvent* event)
{
    const int hovered = segmentAt(event->position().toPoint());
    if (hovered != m_hovered) {
        m_hovered = hovered;
        update();
    }
}

void SegmentedControl::leaveEvent(QEvent*)
{
    m_hovered = -1;
    update();
}

bool SegmentedControl::event(QEvent* event)
{
    if (event->type() == QEvent::ToolTip) {
        auto* help = static_cast<QHelpEvent*>(event);
        const int index = segmentAt(help->pos());
        if (index >= 0)
            QToolTip::showText(help->globalPos(), m_segments[index].toolTip, this, segmentRect(index));
        else
            QToolTip::hideText();
        return true;
    }
    return QWidget::event(event);
}
