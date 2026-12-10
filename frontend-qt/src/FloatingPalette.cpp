#include "FloatingPalette.hpp"

#ifdef Q_OS_MACOS
#include "MacWindow.hpp"
#endif

#include <QPainter>
#include <QPainterPath>

FloatingPalette::FloatingPalette(QWidget* window, bool takesFocus)
    : QWidget(window, Qt::Tool | Qt::FramelessWindowHint | (takesFocus ? Qt::WindowFlags() : Qt::WindowDoesNotAcceptFocus))
    , m_window(window)
{
    setAttribute(Qt::WA_TranslucentBackground);
    setAttribute(Qt::WA_ShowWithoutActivating);
    // macOS hides tool windows while the app is in the background; these are part of the
    // main window.
    setAttribute(Qt::WA_MacAlwaysShowToolWindow);
#ifdef Q_OS_MACOS
    winId();
    macwindow::paletteChrome(this, Radius);
#endif
}

void FloatingPalette::showEvent(QShowEvent* event)
{
    QWidget::showEvent(event);
#ifdef Q_OS_MACOS
    // A child window moves with the main window and stays just above it, not above other apps.
    macwindow::attachChild(this, m_window);
#endif
}

void FloatingPalette::paintEvent(QPaintEvent*)
{
#ifndef Q_OS_MACOS
    // macOS draws its material behind; elsewhere a translucent panel in the window's colour.
    QPainter painter(this);
    painter.setRenderHint(QPainter::Antialiasing);
    QColor fill = palette().color(QPalette::Window);
    fill.setAlphaF(0.62f);
    QColor edge = palette().color(QPalette::Text);
    edge.setAlphaF(0.14f);
    QPainterPath shape;
    shape.addRoundedRect(QRectF(rect()).adjusted(0.5, 0.5, -0.5, -0.5), Radius, Radius);
    painter.fillPath(shape, fill);
    painter.setPen(QPen(edge, 1));
    painter.drawPath(shape);
#endif
}
