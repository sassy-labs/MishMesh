#include "DockGrips.hpp"

#include <QApplication>
#include <QDockWidget>
#include <QGuiApplication>
#include <QMainWindow>
#include <QMouseEvent>
#include <QWindow>

#include <cstdlib>

namespace {

// How far either side of the line still grabs it, in points.
constexpr int Reach = 4;

bool horizontal(Qt::DockWidgetArea area)
{
    return area == Qt::LeftDockWidgetArea || area == Qt::RightDockWidgetArea;
}

} // namespace

DockGrips::DockGrips(QMainWindow* window)
    : QObject(window)
    , m_window(window)
{
    qApp->installEventFilter(this);
}

void DockGrips::add(QDockWidget* dock, Qt::DockWidgetArea area)
{
    m_grips.append({dock, area});
}

int DockGrips::gripAt(const QPoint& global) const
{
    if (!m_window->isActiveWindow() || QApplication::activePopupWidget() || QApplication::activeModalWidget())
        return -1;
    for (int i = 0; i < m_grips.size(); ++i) {
        const Grip& grip = m_grips[i];
        if (!grip.dock || !grip.dock->isVisible())
            continue;
        const QRect r(grip.dock->mapToGlobal(QPoint(0, 0)), grip.dock->size());
        switch (grip.area) {
        case Qt::RightDockWidgetArea:
            if (std::abs(global.x() - (r.left() - 1)) <= Reach && global.y() >= r.top() && global.y() <= r.bottom())
                return i;
            break;
        case Qt::LeftDockWidgetArea:
            if (std::abs(global.x() - (r.right() + 1)) <= Reach && global.y() >= r.top() && global.y() <= r.bottom())
                return i;
            break;
        case Qt::BottomDockWidgetArea:
            if (std::abs(global.y() - (r.top() - 1)) <= Reach && global.x() >= r.left() && global.x() <= r.right())
                return i;
            break;
        default:
            break;
        }
    }
    return -1;
}

void DockGrips::setCursorShown(int grip)
{
    if (grip == m_hovered)
        return;
    if (m_hovered >= 0)
        QGuiApplication::restoreOverrideCursor();
    m_hovered = grip;
    if (grip >= 0)
        QGuiApplication::setOverrideCursor(horizontal(m_grips[grip].area) ? Qt::SplitHCursor : Qt::SplitVCursor);
}

bool DockGrips::eventFilter(QObject* watched, QEvent* event)
{
    const QEvent::Type type = event->type();
    // Windows only: each event reaches its window before the widget under the pointer, and the
    // views are windows of their own.
    if ((type != QEvent::MouseMove && type != QEvent::MouseButtonPress && type != QEvent::MouseButtonRelease)
        || !watched->isWindowType())
        return false;
    const auto* mouse = static_cast<QMouseEvent*>(event);
    const QPoint global = mouse->globalPosition().toPoint();
    if (m_dragged >= 0) {
        const Grip& grip = m_grips[m_dragged];
        if (type == QEvent::MouseMove && grip.dock) {
            const QPoint moved = global - m_start;
            const int size = m_startSize
                + (grip.area == Qt::RightDockWidgetArea  ? -moved.x()
                   : grip.area == Qt::LeftDockWidgetArea ? moved.x()
                                                         : -moved.y());
            m_window->resizeDocks({grip.dock}, {size}, horizontal(grip.area) ? Qt::Horizontal : Qt::Vertical);
        } else if (type == QEvent::MouseButtonRelease && mouse->button() == Qt::LeftButton) {
            m_dragged = -1;
            setCursorShown(gripAt(global));
        }
        return true;
    }
    const int grip = gripAt(global);
    if (type == QEvent::MouseMove && mouse->buttons() == Qt::NoButton) {
        setCursorShown(grip);
        return false;
    }
    if (type == QEvent::MouseButtonPress && mouse->button() == Qt::LeftButton && grip >= 0) {
        m_dragged = grip;
        m_start = global;
        m_startSize = horizontal(m_grips[grip].area) ? m_grips[grip].dock->width() : m_grips[grip].dock->height();
        setCursorShown(grip);
        return true;
    }
    return false;
}
