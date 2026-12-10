#include "ToolOptions.hpp"

#include <QEvent>
#include <QLabel>
#include <QStackedWidget>
#include <QTimer>
#include <QVBoxLayout>

namespace {

// Between the shelf and the palette.
constexpr int Gap = 6;

} // namespace

ToolOptions::ToolOptions(QWidget* window, QWidget* shelf)
    : FloatingPalette(window, true)
    , m_shelf(shelf)
    , m_title(new QLabel(this))
    , m_pages(new QStackedWidget(this))
{
    setObjectName(QStringLiteral("ToolOptions"));
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(12, 9, 12, 11);
    layout->setSpacing(6);
    layout->setSizeConstraint(QLayout::SetFixedSize);
    QFont bold = m_title->font();
    bold.setBold(true);
    m_title->setFont(bold);
    layout->addWidget(m_title);
    layout->addWidget(m_pages);
    window->installEventFilter(this);
    if (m_shelf)
        m_shelf->installEventFilter(this);
}

void ToolOptions::addPage(QWidget* page)
{
    m_pages->addWidget(page);
}

void ToolOptions::showPage(QWidget* page, const QString& title)
{
    m_page = page;
    if (page) {
        m_title->setText(title);
        m_pages->setCurrentWidget(page);
        // As big as the page shown, not the biggest.
        for (int i = 0; i < m_pages->count(); ++i)
            m_pages->widget(i)->setSizePolicy(m_pages->widget(i) == page ? QSizePolicy::Preferred : QSizePolicy::Ignored,
                                              m_pages->widget(i) == page ? QSizePolicy::Preferred : QSizePolicy::Ignored);
        m_pages->adjustSize();
    }
    follow();
}

void ToolOptions::giveBackKeyboard()
{
    if (isActiveWindow())
        m_window->activateWindow();
}

void ToolOptions::place()
{
    // Beside the shelf, or in its place while it has no tools to show.
    move(m_shelf->isVisible() ? m_shelf->frameGeometry().topRight() + QPoint(1 + Gap, 0) : m_shelf->pos());
}

void ToolOptions::follow()
{
    const bool shown = m_page && m_shelf && m_window->isVisible() && !m_window->isMinimized();
    if (!shown) {
        hide();
        return;
    }
    adjustSize();
    place();
    show();
}

bool ToolOptions::eventFilter(QObject* watched, QEvent* event)
{
    switch (event->type()) {
    case QEvent::Move:
    case QEvent::Resize:
        if (watched == m_shelf && isVisible())
            place();
        break;
    case QEvent::Show:
    case QEvent::Hide:
    case QEvent::WindowStateChange:
        // After the shelf has followed the main window (see ToolShelf).
        QTimer::singleShot(0, this, &ToolOptions::follow);
        break;
    default:
        break;
    }
    return FloatingPalette::eventFilter(watched, event);
}
