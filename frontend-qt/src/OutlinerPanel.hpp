#pragma once

#include <QSet>
#include <QWidget>

class DocumentController;
class QFrame;
class QLineEdit;
class QTreeWidget;
class QTreeWidgetItem;

// The document's scenes and node trees, from the core's outliner rows. Selecting rows selects
// nodes in the document, and the document's selection is shown here. A right click offers what
// can be done with a scene or node (add a child or a component, delete); assets dragged from the
// bottom panel onto a node become its components (a mesh, camera or light) or dress its mesh (a
// material or texture). Nodes dragged within it are reparented or reordered (ADR-0053).
class OutlinerPanel final : public QWidget
{
    Q_OBJECT

public:
    explicit OutlinerPanel(DocumentController& controller, QWidget* parent = nullptr);

signals:
    // A component row (a mesh, a primitive, a material) was double-clicked: show it.
    void componentChosen(const QString& table, quint64 row);

protected:
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    void rebuild();
    void contextMenu(QTreeWidgetItem* item, const QPoint& global);
    void showSelection();
    void selectFromTree();
    // Hides rows whose names don't match the filter (keeping their parents).
    void applyFilter();
    // Shows a scene in the viewports (viewing state: not saved, not undoable).
    void viewScene(quint64 scene);

    DocumentController& m_controller;
    QTreeWidget* m_tree;
    QLineEdit* m_filter;
    bool m_updating = false;
    // The node row an asset dragged over the tree would land on, highlighted.
    QTreeWidgetItem* m_dropItem = nullptr;
    // Where nodes dragged within the tree would go between rows.
    QFrame* m_dropLine = nullptr;
    // Rows the user collapsed, and components (collapsed at first) the user expanded, kept across
    // rebuilds.
    QSet<QString> m_collapsed;
    QSet<QString> m_expanded;
};
