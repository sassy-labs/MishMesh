#pragma once

#include <QList>
#include <QMenu>
#include <QString>

class QLineEdit;

// The 3D view's right-click menu: the current mode's common operations, under a search field
// that finds any command in the menu bar (Blender's menu search; macOS Help menu search). Typing
// searches straight away; Down goes into the results, Return runs the first.
class ViewportMenu : public QMenu
{
public:
    // A command the search can find: the action, and where it lives ("Mesh › Merge").
    struct Entry {
        QAction* action;
        QString path;
    };

    ViewportMenu(const QList<QAction*>& common, QList<Entry> searchable, QWidget* parent = nullptr);

    // Every action in the menu bar's menus, with its menu path; hidden ones left out.
    static QList<Entry> menuBarEntries(const QList<QAction*>& menus);

protected:
    bool eventFilter(QObject* watched, QEvent* event) override;
    void showEvent(QShowEvent* event) override;

private:
    void search(const QString& text);
    QAction* firstResult() const;

    QLineEdit* m_field;
    QAction* m_fieldAction;
    QList<QAction*> m_common;
    bool m_commonShown = true;
    QList<QAction*> m_results;
    QAction* m_none;
    QList<Entry> m_searchable;
};
