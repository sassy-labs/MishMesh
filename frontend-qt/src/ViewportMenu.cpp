#include "ViewportMenu.hpp"

#include <QHBoxLayout>
#include <QKeyEvent>
#include <QRegularExpression>
#include <QLineEdit>
#include <QSet>
#include <QTimer>
#include <QWidgetAction>

namespace {

constexpr int MostResults = 14;

QString plain(QString text)
{
    // Mnemonics and the "…" of dialogs don't count when searching.
    text.remove(QRegularExpression(QStringLiteral("&(?!&)")));
    return text;
}

void collect(QMenu* menu, const QString& path, QList<ViewportMenu::Entry>& entries, QSet<QAction*>& seen)
{
    // Menus fill or enable some of their items as they open (File → Convert Images To).
    emit menu->aboutToShow();
    for (QAction* action : menu->actions()) {
        if (action->isSeparator() || !action->isVisible() || qobject_cast<QWidgetAction*>(action))
            continue;
        const QString text = plain(action->text());
        if (text.isEmpty())
            continue;
        if (QMenu* sub = action->menu()) {
            collect(sub, path + QStringLiteral(" › ") + text, entries, seen);
            continue;
        }
        if (seen.contains(action))
            continue;
        seen.insert(action);
        entries.append({action, path});
    }
}

} // namespace

QList<ViewportMenu::Entry> ViewportMenu::menuBarEntries(const QList<QAction*>& menus)
{
    QList<Entry> entries;
    QSet<QAction*> seen;
    for (QAction* action : menus)
        if (QMenu* menu = action->menu(); menu && action->isVisible())
            collect(menu, plain(action->text()), entries, seen);
    return entries;
}

ViewportMenu::ViewportMenu(const QList<QAction*>& common, QList<Entry> searchable, QWidget* parent)
    : QMenu(parent), m_searchable(std::move(searchable))
{
    setAttribute(Qt::WA_DeleteOnClose);
    m_field = new QLineEdit(this);
    m_field->setPlaceholderText(tr("Search"));
    m_field->setClearButtonEnabled(true);
    m_field->setMinimumWidth(240);
    m_field->installEventFilter(this);
    // Inside a frame so it lines up with the items' text.
    auto* frame = new QWidget(this);
    auto* layout = new QHBoxLayout(frame);
    layout->setContentsMargins(8, 4, 8, 4);
    layout->addWidget(m_field);
    auto* fieldAction = new QWidgetAction(this);
    fieldAction->setDefaultWidget(frame);
    m_fieldAction = fieldAction;
    addAction(fieldAction);
    addSeparator();
    for (QAction* action : common) {
        if (!action)
            m_common.append(addSeparator());
        else if (action->isVisible()) {
            // Their keys, which context menus on macOS leave out: learning them is half the point.
            action->setShortcutVisibleInContextMenu(true);
            m_common.append(action);
            addAction(action);
        }
    }
    m_none = addAction(tr("No Matching Commands"));
    m_none->setEnabled(false);
    m_none->setVisible(false);
    connect(m_field, &QLineEdit::textChanged, this, &ViewportMenu::search);
}

void ViewportMenu::showEvent(QShowEvent* event)
{
    QMenu::showEvent(event);
    // Typing searches at once.
    QTimer::singleShot(0, this, [this] {
        setActiveAction(m_fieldAction);
        m_field->setFocus(Qt::PopupFocusReason);
    });
}

void ViewportMenu::search(const QString& text)
{
    for (QAction* result : std::as_const(m_results)) {
        removeAction(result);
        result->deleteLater();
    }
    m_results.clear();
    const QStringList words = text.simplified().split(u' ', Qt::SkipEmptyParts);
    // Taken out of this menu while searching: they're the main window's own actions, whose
    // visibility is the menu bar's too.
    const bool showCommon = words.isEmpty();
    if (showCommon != m_commonShown) {
        m_commonShown = showCommon;
        for (QAction* action : std::as_const(m_common)) {
            if (showCommon)
                insertAction(m_none, action);
            else
                removeAction(action);
        }
    }
    if (words.isEmpty()) {
        m_none->setVisible(false);
        return;
    }
    // Every word somewhere in the name or its menu; names that start with the first word first.
    QList<std::pair<int, const Entry*>> found;
    for (const Entry& entry : std::as_const(m_searchable)) {
        const QString name = plain(entry.action->text());
        const QString haystack = entry.path + u' ' + name;
        bool all = true;
        for (const QString& word : words)
            all = all && haystack.contains(word, Qt::CaseInsensitive);
        if (!all)
            continue;
        int rank = name.startsWith(words.first(), Qt::CaseInsensitive) ? 0
                   : name.contains(words.first(), Qt::CaseInsensitive) ? 1
                                                                        : 2;
        if (!entry.action->isEnabled())
            rank += 3;
        found.append({rank, &entry});
    }
    std::stable_sort(found.begin(), found.end(), [](const auto& a, const auto& b) { return a.first < b.first; });
    for (const auto& [rank, entry] : found.first(std::min<qsizetype>(found.size(), MostResults))) {
        QAction* original = entry->action;
        // Its name, where it lives, and its key (after the tab, in the shortcut column).
        QString label = plain(original->text()).remove(QStringLiteral("…"));
        label += QStringLiteral("  —  ") + entry->path;
        if (!original->shortcut().isEmpty())
            label += u'\t' + original->shortcut().toString(QKeySequence::NativeText);
        auto* result = new QAction(original->icon(), label, this);
        result->setEnabled(original->isEnabled());
        result->setCheckable(original->isCheckable());
        result->setChecked(original->isChecked());
        // After the menu has closed, as a menu item would.
        connect(result, &QAction::triggered, original, [original] {
            QTimer::singleShot(0, original, [original] { original->trigger(); });
        });
        insertAction(m_none, result);
        m_results.append(result);
    }
    m_none->setVisible(m_results.isEmpty());
}

QAction* ViewportMenu::firstResult() const
{
    const QList<QAction*>& shown = m_results.isEmpty() ? m_common : m_results;
    for (QAction* action : shown)
        if (actions().contains(action) && action->isVisible() && action->isEnabled() && !action->isSeparator())
            return action;
    return nullptr;
}

bool ViewportMenu::eventFilter(QObject* watched, QEvent* event)
{
    if (watched == m_field && event->type() == QEvent::KeyPress) {
        auto* key = static_cast<QKeyEvent*>(event);
        switch (key->key()) {
        case Qt::Key_Down:
            if (QAction* first = firstResult()) {
                setFocus();
                setActiveAction(first);
            }
            return true;
        case Qt::Key_Return:
        case Qt::Key_Enter:
            if (QAction* first = m_field->text().trimmed().isEmpty() ? nullptr : firstResult()) {
                close();
                first->trigger();
            }
            return true;
        default:
            break;
        }
    }
    return QMenu::eventFilter(watched, event);
}
