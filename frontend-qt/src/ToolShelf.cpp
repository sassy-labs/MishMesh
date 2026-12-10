#include "ToolShelf.hpp"

#ifdef Q_OS_MACOS
#include "MacWindow.hpp"
#endif

#include <QEvent>
#include <QMargins>
#include <QPainter>
#include <QPainterPath>
#include <QTimer>
#include <QToolBar>
#include <QVBoxLayout>

#include <algorithm>

namespace {

// From the anchor's top left corner: clear of the view label above it.
constexpr QPoint Offset(8, 38);
constexpr int Radius = 11;
constexpr QMargins Margins(5, 5, 5, 5);
// Kept clear below it, above the view's bottom edge.
constexpr int Bottom = 8;

} // namespace

ToolShelf::ToolShelf(QWidget* window, QWidget* anchor)
    : QWidget(window, Qt::Tool | Qt::FramelessWindowHint | Qt::WindowDoesNotAcceptFocus)
    , m_window(window)
    , m_anchor(anchor)
    , m_toolBar(new QToolBar(tr("Tools"), this))
{
    setObjectName(QStringLiteral("ToolShelfWindow"));
    setAttribute(Qt::WA_TranslucentBackground);
    setAttribute(Qt::WA_ShowWithoutActivating);
    // macOS hides tool windows while the app is in the background; this one is part of the
    // main window.
    setAttribute(Qt::WA_MacAlwaysShowToolWindow);
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(Margins);
    m_toolBar->setObjectName(QStringLiteral("ToolShelf"));
    m_toolBar->setOrientation(Qt::Vertical);
    m_toolBar->setMovable(false);
    m_toolBar->setFloatable(false);
    m_toolBar->setToolButtonStyle(Qt::ToolButtonIconOnly);
    m_toolBar->setIconSize(QSize(18, 18));
    m_toolBar->setContentsMargins(0, 0, 0, 0);
    layout->addWidget(m_toolBar);
    // Showing or hiding a mode's tools changes its height.
    m_toolBar->installEventFilter(this);
    m_window->installEventFilter(this);
    if (m_anchor)
        m_anchor->installEventFilter(this);
#ifdef Q_OS_MACOS
    winId();
    macwindow::paletteChrome(this, Radius);
#endif
}

void ToolShelf::fit()
{
    // As tall as its tools, or as the view has room for: the tool bar's » button shows the rest.
    const QSize tools = m_toolBar->sizeHint();
    int height = tools.height();
    if (m_anchor)
        height = std::max(32, std::min(height, m_anchor->height() - Offset.y() - Bottom - Margins.top() - Margins.bottom()));
    if (m_toolBar->height() != height || m_toolBar->width() != tools.width())
        m_toolBar->setFixedSize(tools.width(), height);
    const QSize size(tools.width() + Margins.left() + Margins.right(), height + Margins.top() + Margins.bottom());
    if (this->size() != size)
        setFixedSize(size);
    reposition();
}

void ToolShelf::reposition()
{
    if (m_anchor)
        move(m_anchor->mapToGlobal(Offset));
}

void ToolShelf::follow()
{
    const bool shown = m_anchor && m_anchor->isVisible() && m_window->isVisible() && !m_window->isMinimized();
    if (shown) {
        fit();
        show();
    } else {
        hide();
    }
}

void ToolShelf::showEvent(QShowEvent* event)
{
    QWidget::showEvent(event);
#ifdef Q_OS_MACOS
    // A child window moves with the main window and stays just above it, not above other apps.
    macwindow::attachChild(this, m_window);
#endif
}

bool ToolShelf::eventFilter(QObject* watched, QEvent* event)
{
    switch (event->type()) {
    case QEvent::LayoutRequest:
        if (watched == m_toolBar)
            fit();
        break;
    case QEvent::Move:
    case QEvent::Resize:
        if (watched == m_anchor && event->type() == QEvent::Resize)
            fit();
        else if (watched == m_window || watched == m_anchor)
            reposition();
        break;
    case QEvent::Show:
    case QEvent::Hide:
    case QEvent::WindowStateChange:
        // Once the main window is shown and key: showing a window of ours while it's still
        // opening leaves it inactive, with an empty menu bar until the first click.
        if (watched == m_window || watched == m_anchor)
            QTimer::singleShot(0, this, &ToolShelf::follow);
        break;
    default:
        break;
    }
    return QWidget::eventFilter(watched, event);
}

void ToolShelf::paintEvent(QPaintEvent*)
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
