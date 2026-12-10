#include "ToolShelf.hpp"

#include <QEvent>
#include <QMargins>
#include <QTimer>
#include <QToolBar>
#include <QVBoxLayout>

#include <algorithm>

namespace {

// From the anchor's top left corner: clear of the view label above it.
constexpr QPoint Offset(8, 38);
constexpr QMargins Margins(5, 5, 5, 5);
// Kept clear below it, above the view's bottom edge.
constexpr int Bottom = 8;

} // namespace

ToolShelf::ToolShelf(QWidget* window, QWidget* anchor)
    : FloatingPalette(window, false)
    , m_anchor(anchor)
    , m_toolBar(new QToolBar(tr("Tools"), this))
{
    setObjectName(QStringLiteral("ToolShelfWindow"));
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

void ToolShelf::refresh()
{
    if (m_ready)
        follow();
}

bool ToolShelf::hasTools() const
{
    const QList<QAction*> actions = m_toolBar->actions();
    return std::any_of(actions.begin(), actions.end(), [](QAction* a) { return a->isVisible() && !a->isSeparator(); });
}

void ToolShelf::follow()
{
    m_ready = true;
    // Hidden in a mode without tools (Weight Paint), rather than an empty pill.
    const bool shown = m_anchor && m_anchor->isVisible() && m_window->isVisible() && !m_window->isMinimized() && hasTools();
    if (shown) {
        fit();
        show();
    } else {
        hide();
    }
}

bool ToolShelf::eventFilter(QObject* watched, QEvent* event)
{
    switch (event->type()) {
    case QEvent::LayoutRequest:
        // A mode's tools shown or hidden. Only once the main window is up (see below).
        if (watched == m_toolBar) {
            if (m_ready)
                follow();
            else
                fit();
        }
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
