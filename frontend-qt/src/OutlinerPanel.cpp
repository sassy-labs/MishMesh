#include "OutlinerPanel.hpp"

#include "ContentBrowserPanel.hpp"
#include "DocumentController.hpp"
#include "InspectorStyle.hpp"

#include <QDragMoveEvent>
#include <QDropEvent>
#include <QHBoxLayout>
#include <QJsonArray>
#include <QJsonObject>
#include <QHeaderView>
#include <QLineEdit>
#include <QTimer>

#include <functional>
#include <optional>
#include <QMenu>
#include <QTreeWidget>
#include <QVBoxLayout>

#include <vector>

namespace {

constexpr int NodeRole = Qt::UserRole;
constexpr int SceneRole = Qt::UserRole + 1;
// What identifies a row across rebuilds, to keep it collapsed.
constexpr int KeyRole = Qt::UserRole + 2;
// Whether a scene row is the default scene, and whether the viewports show it.
constexpr int DefaultRole = Qt::UserRole + 3;
constexpr int ViewedRole = Qt::UserRole + 4;
// A component row's table and row.
constexpr int TableRole = Qt::UserRole + 5;
constexpr int RowRole = Qt::UserRole + 6;

// Components (a mesh with its primitives) start collapsed; everything else starts expanded.
bool isComponentKey(const QString& key)
{
    return key.startsWith(QLatin1Char('c'));
}

} // namespace

OutlinerPanel::OutlinerPanel(DocumentController& controller, QWidget* parent)
    : QWidget(parent)
    , m_controller(controller)
    , m_tree(new QTreeWidget(this))
    , m_filter(new QLineEdit(this))
{
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(6);
    // Filters by name, keeping the matches' parents.
    m_filter->setPlaceholderText(tr("Filter"));
    m_filter->setClearButtonEnabled(true);
    inspectorstyle::search(m_filter);
    m_filter->setAttribute(Qt::WA_MacSmallSize);
    m_filter->addAction(inspectorstyle::symbol(QStringLiteral("line.3.horizontal.decrease")), QLineEdit::LeadingPosition);
    auto* filterRow = new QHBoxLayout;
    filterRow->setContentsMargins(8, 8, 8, 0);
    filterRow->addWidget(m_filter);
    layout->addLayout(filterRow);
    layout->addWidget(m_tree);
    m_tree->setIconSize(QSize(14, 14));
    m_tree->setIndentation(14);
    // Clearing the filter rebuilds, which puts back what the user had expanded.
    connect(m_filter, &QLineEdit::textChanged, this, [this](const QString& text) {
        if (text.trimmed().isEmpty())
            rebuild();
        else
            applyFilter();
    });
    m_tree->setHeaderHidden(true);
    m_tree->setSelectionMode(QAbstractItemView::ExtendedSelection);
    m_tree->setUniformRowHeights(true);

    connect(m_tree, &QTreeWidget::itemSelectionChanged, this, &OutlinerPanel::selectFromTree);
    connect(m_tree, &QTreeWidget::itemCollapsed, this, [this](QTreeWidgetItem* item) {
        if (m_updating)
            return;
        const QString key = item->data(0, KeyRole).toString();
        m_collapsed.insert(key);
        m_expanded.remove(key);
    });
    connect(m_tree, &QTreeWidget::itemExpanded, this, [this](QTreeWidgetItem* item) {
        if (m_updating)
            return;
        const QString key = item->data(0, KeyRole).toString();
        m_collapsed.remove(key);
        m_expanded.insert(key);
    });
    // Scenes: view one (editor state, not saved), or make it the default (the one viewers show,
    // saved in the file). Nodes: add a child or a component, delete.
    m_tree->setContextMenuPolicy(Qt::CustomContextMenu);
    connect(m_tree, &QTreeWidget::customContextMenuRequested, this, [this](const QPoint& at) {
        if (QTreeWidgetItem* item = m_tree->itemAt(at))
            contextMenu(item, m_tree->viewport()->mapToGlobal(at));
    });
    // Assets dragged from the bottom panel onto a node become its components; meshes, cameras
    // and lights dropped on a scene or empty space become new nodes.
    m_tree->viewport()->setAcceptDrops(true);
    m_tree->viewport()->installEventFilter(this);
    connect(m_tree, &QTreeWidget::itemDoubleClicked, this, [this](QTreeWidgetItem* item) {
        if (const quint64 scene = item->data(0, SceneRole).value<quint64>())
            viewScene(scene);
        else if (const QString table = item->data(0, TableRole).toString(); !table.isEmpty())
            emit componentChosen(table, item->data(0, RowRole).value<quint64>());
    });
    connect(&m_controller, &DocumentController::changed, this, [this](bool, bool outliner, bool selection) {
        if (outliner)
            rebuild();
        else if (selection)
            showSelection();
    });
    connect(&m_controller, &DocumentController::documentReplaced, this, &OutlinerPanel::rebuild);
    rebuild();
}

void OutlinerPanel::rebuild()
{
    m_updating = true;
    m_dropItem = nullptr;
    m_tree->clear();
    // The last item at each depth, to parent the next row under.
    std::vector<QTreeWidgetItem*> parents;
    for (const mishmesh::OutlinerRow& row : m_controller.document().outliner()) {
        parents.resize(row.depth);
        auto* item = row.depth == 0 || parents.empty() ? new QTreeWidgetItem(m_tree)
                                                       : new QTreeWidgetItem(parents.back());
        item->setText(0, mishmesh::toQString(row.label));
        item->setData(0, NodeRole, QVariant::fromValue<quint64>(row.node));
        if (row.kind == 1 || row.kind == 2)
            item->setIcon(0, inspectorstyle::objectIcon(QStringLiteral("Node")));
        QFont font = item->font(0);
        QString key;
        if (row.kind == 0) { // scene
            font.setBold(true);
            item->setIcon(0, inspectorstyle::objectIcon(QStringLiteral("Scene")));
            item->setFlags(item->flags() & ~Qt::ItemIsSelectable);
            item->setData(0, SceneRole, QVariant::fromValue<quint64>(row.scene));
            item->setData(0, DefaultRole, row.default_scene);
            item->setData(0, ViewedRole, row.viewed);
            if (row.default_scene)
                item->setText(0, item->text(0) + QStringLiteral("  ·  ") + tr("Default"));
            // Scenes the viewports don't show are dimmed.
            QStringList tips;
            if (!row.viewed) {
                item->setForeground(0, palette().color(QPalette::PlaceholderText));
                tips << tr("Not shown in the viewports; double-click to view it");
            }
            if (row.default_scene)
                tips << tr("The default scene: the one viewers show");
            item->setToolTip(0, tips.join(QLatin1Char('\n')));
            key = QStringLiteral("s") + QString::number(row.scene);
        } else if (row.kind == 2) { // outside any scene
            font.setItalic(true);
            key = QStringLiteral("n") + QString::number(row.node);
        } else if (row.kind == 3) { // a node's component: selecting it selects the node
            item->setForeground(0, palette().color(QPalette::PlaceholderText));
            item->setIcon(0, inspectorstyle::objectIcon(mishmesh::toQString(row.table)));
            // A node shows what it is by its first component (a mesh, a camera, a light).
            if (QTreeWidgetItem* node = item->parent(); node && node->data(0, SceneRole).isNull()
                && node->childCount() == 1 && node->data(0, TableRole).toString().isEmpty())
                node->setIcon(0, inspectorstyle::objectIcon(mishmesh::toQString(row.table)));
            item->setToolTip(0, tr("Used by the node above; double-click to show it in the properties"));
            item->setData(0, TableRole, mishmesh::toQString(row.table));
            item->setData(0, RowRole, QVariant::fromValue<quint64>(row.row));
            key = QStringLiteral("c%1:%2:%3").arg(mishmesh::toQString(row.table)).arg(row.row).arg(row.node);
        } else {
            key = QStringLiteral("n") + QString::number(row.node);
        }
        item->setData(0, KeyRole, key);
        item->setFont(0, font);
        parents.push_back(item);
    }
    for (QTreeWidgetItemIterator it(m_tree); *it; ++it)
    {
        const QString key = (*it)->data(0, KeyRole).toString();
        (*it)->setExpanded(isComponentKey(key) ? m_expanded.contains(key) : !m_collapsed.contains(key));
    }
    m_updating = false;
    applyFilter();
    showSelection();
}

void OutlinerPanel::applyFilter()
{
    const QString text = m_filter->text().trimmed();
    // Shows an item if it or anything under it matches; returns whether it's shown.
    const std::function<bool(QTreeWidgetItem*)> show = [&](QTreeWidgetItem* item) {
        bool any = text.isEmpty() || item->text(0).contains(text, Qt::CaseInsensitive);
        for (int i = 0; i < item->childCount(); ++i)
            any = show(item->child(i)) || any;
        item->setHidden(!any);
        if (any && !text.isEmpty() && item->childCount() > 0)
            item->setExpanded(true);
        return any;
    };
    m_updating = true;
    for (int i = 0; i < m_tree->topLevelItemCount(); ++i)
        show(m_tree->topLevelItem(i));
    m_updating = false;
}

void OutlinerPanel::showSelection()
{
    m_updating = true;
    const rust::Vec<uint64_t> selection = m_controller.document().selection();
    m_tree->clearSelection();
    QTreeWidgetItem* active = nullptr;
    for (QTreeWidgetItemIterator it(m_tree); *it; ++it) {
        const quint64 node = (*it)->data(0, NodeRole).value<quint64>();
        // The node's own row only: its components (mesh, primitives) aren't selected with it.
        if (node == 0 || !(*it)->data(0, TableRole).toString().isEmpty())
            continue;
        for (const uint64_t selected : selection) {
            if (selected == node) {
                (*it)->setSelected(true);
                if (selected == selection.back())
                    active = *it;
            }
        }
    }
    if (active) {
        m_tree->setCurrentItem(active, 0, QItemSelectionModel::NoUpdate);
        m_tree->scrollToItem(active);
    }
    m_updating = false;
}

void OutlinerPanel::selectFromTree()
{
    if (m_updating)
        return;
    QList<quint64> nodes;
    for (QTreeWidgetItem* item : m_tree->selectedItems()) {
        if (item != m_tree->currentItem())
            nodes.append(item->data(0, NodeRole).value<quint64>());
    }
    // The current item becomes the active node: the core keeps it last.
    if (QTreeWidgetItem* current = m_tree->currentItem(); current && current->isSelected())
        nodes.append(current->data(0, NodeRole).value<quint64>());
    m_controller.select(nodes, DocumentController::Replace);
}

void OutlinerPanel::contextMenu(QTreeWidgetItem* item, const QPoint& global)
{
    QMenu menu(this);
    if (const quint64 scene = item->data(0, SceneRole).value<quint64>()) {
        QAction* view = menu.addAction(tr("View Scene"), this, [this, scene] { viewScene(scene); });
        view->setEnabled(!item->data(0, ViewedRole).toBool());
        QAction* makeDefault = menu.addAction(tr("Set as Default Scene"), this, [this, scene] {
            m_controller.run(QStringLiteral("scene.set_default"), {{"scene", QString::number(scene)}});
        });
        makeDefault->setEnabled(!item->data(0, DefaultRole).toBool());
        // New roots go into the default scene.
        if (item->data(0, DefaultRole).toBool()) {
            menu.addSeparator();
            menu.addAction(inspectorstyle::symbol(QStringLiteral("plus")), tr("Add Node"), this, [this] {
                m_controller.select({}, DocumentController::Replace);
                m_controller.run(QStringLiteral("node.add"));
            });
        }
        menu.exec(global);
        return;
    }
    const quint64 node = item->data(0, NodeRole).value<quint64>();
    if (node == 0)
        return;
    // A component's row: show it.
    if (const QString table = item->data(0, TableRole).toString(); !table.isEmpty()) {
        const quint64 row = item->data(0, RowRole).value<quint64>();
        menu.addAction(tr("Show in Properties"), this, [this, table, row] { emit componentChosen(table, row); });
        menu.addSeparator();
    }
    // Commands act on the selection: the node clicked joins it, or replaces it if it wasn't in it.
    const auto target = [this, node] {
        const rust::Vec<uint64_t> selection = m_controller.document().selection();
        if (std::find(selection.begin(), selection.end(), node) == selection.end())
            m_controller.select({node}, DocumentController::Replace);
    };
    menu.addAction(inspectorstyle::symbol(QStringLiteral("plus")), tr("Add Child Node"), this, [this, node] {
        m_controller.select({node}, DocumentController::Replace);
        m_controller.run(QStringLiteral("node.add"));
    });
    // What the properties panel's Add Component offers.
    const QJsonArray sections = QJsonDocument::fromJson(
        mishmesh::toQString(m_controller.document().inspect("Node", node)).toUtf8()).array();
    QMenu* components = menu.addMenu(tr("Add Component"));
    for (const QJsonValue& section : sections) {
        if (section[QStringLiteral("kind")].toString() != QLatin1String("self"))
            continue;
        for (const QJsonValue& entry : section[QStringLiteral("addable")].toArray()) {
            const QString table = entry[QStringLiteral("table")].toString();
            const QString label = entry[QStringLiteral("label")].toString();
            if (entry.toObject().contains(QStringLiteral("new"))) {
                QJsonObject args = entry[QStringLiteral("new")].toObject();
                args[QStringLiteral("table")] = table;
                components->addAction(inspectorstyle::objectIcon(table), tr("New %1").arg(label), this,
                                      [this, args] { m_controller.run(QStringLiteral("object.new"), args); });
            } else {
                components->addAction(label, this, [this, table, node] {
                    m_controller.run(QStringLiteral("object.add_component"),
                                     {{"table", table}, {"owner", QString::number(node)}});
                });
            }
        }
    }
    components->setEnabled(!components->isEmpty());
    menu.addSeparator();
    // Duplicating (ADR-0041): the node and its subtree, with their own meshes or sharing them.
    menu.addAction(inspectorstyle::symbol(QStringLiteral("plus.square.on.square")), tr("Duplicate"), this,
                   [this, target] {
                       target();
                       m_controller.run(QStringLiteral("node.duplicate"));
                   });
    menu.addAction(tr("Duplicate Linked"), this, [this, target] {
        target();
        m_controller.run(QStringLiteral("node.duplicate_linked"));
    });
    // Restructuring meshes (ADR-0044); Join needs the other nodes selected as well.
    menu.addSeparator();
    const std::pair<const char*, QString> restructuring[] = {
        {"node.join", tr("Join")},
        {"mesh.join_primitives", tr("Join Primitives")},
        {"node.separate", tr("Separate Primitives")},
    };
    for (const auto& [id, label] : restructuring) {
        QAction* action = menu.addAction(label, this, [this, target, id] {
            target();
            m_controller.run(QString::fromLatin1(id));
        });
        action->setEnabled(m_controller.document().can_run(id) || QLatin1String(id) != QLatin1String("node.join"));
    }
    menu.addSeparator();
    menu.addAction(inspectorstyle::symbol(QStringLiteral("trash")), tr("Delete"), this, [this, target] {
        target();
        m_controller.run(QStringLiteral("node.delete"));
    });
    menu.exec(global);
}

bool OutlinerPanel::eventFilter(QObject* watched, QEvent* event)
{
    if (watched != m_tree->viewport())
        return QWidget::eventFilter(watched, event);
    // Where an asset would land: the node under the pointer, whose component it becomes, or
    // a new node (0) over a scene's row or empty space; nothing for assets nodes can't hold.
    // A root node dragged from the content browser lands in the scene under the pointer (the
    // scene of the row it's over), or the shown one (0) over empty space.
    const auto sceneItemAt = [this](const QPoint& at) -> std::optional<QTreeWidgetItem*> {
        QTreeWidgetItem* item = m_tree->itemAt(at);
        while (item && item->data(0, SceneRole).isNull())
            item = item->parent();
        if (!item && m_tree->itemAt(at))
            return std::nullopt; // a node outside any scene
        return item;
    };
    const auto targetAt = [this, sceneItemAt](const QDropEvent* drop) -> std::optional<quint64> {
        const auto object = objectdrag::decode(drop->mimeData());
        if (object && !objectdrag::usable(m_controller, *object))
            return std::nullopt;
        if (object && object->table == QLatin1String("Node")) {
            const auto scene = sceneItemAt(drop->position().toPoint());
            if (!scene)
                return std::nullopt;
            return *scene ? (*scene)->data(0, SceneRole).value<quint64>() : 0;
        }
        if (!object || !mishmesh::attaches_to_node(rust::Str(object->table.toStdString())))
            return std::nullopt;
        QTreeWidgetItem* item = m_tree->itemAt(drop->position().toPoint());
        return item ? item->data(0, NodeRole).value<quint64>() : 0;
    };
    const auto highlight = [this](QTreeWidgetItem* item) {
        if (m_dropItem == item)
            return;
        if (m_dropItem)
            m_dropItem->setBackground(0, QBrush());
        m_dropItem = item;
        if (item) {
            QColor color = palette().color(QPalette::Active, QPalette::Highlight);
            color.setAlphaF(0.45);
            item->setBackground(0, color);
        }
    };
    switch (event->type()) {
    case QEvent::DragEnter:
    case QEvent::DragMove: {
        auto* drag = static_cast<QDragMoveEvent*>(event);
        if (targetAt(drag)) {
            drag->acceptProposedAction();
            const auto object = objectdrag::decode(drag->mimeData());
            QTreeWidgetItem* item = m_tree->itemAt(drag->position().toPoint());
            if (object && object->table == QLatin1String("Node")) {
                highlight(sceneItemAt(drag->position().toPoint()).value_or(nullptr));
                return true;
            }
            // The node's own row, not the component row under the pointer.
            while (item && !item->data(0, TableRole).toString().isEmpty())
                item = item->parent();
            highlight(item);
        } else {
            drag->ignore();
            highlight(nullptr);
        }
        return true;
    }
    case QEvent::DragLeave:
        highlight(nullptr);
        return true;
    case QEvent::Drop: {
        auto* drop = static_cast<QDropEvent*>(event);
        highlight(nullptr);
        const std::optional<quint64> target = targetAt(drop);
        const auto object = objectdrag::decode(drop->mimeData());
        if (target && object) {
            drop->acceptProposedAction();
            QJsonObject args{{"table", object->table}, {"row", QString::number(object->row)}};
            if (object->table == QLatin1String("Node")) {
                if (*target)
                    args[QStringLiteral("scene")] = QString::number(*target);
            } else if (*target) {
                args[QStringLiteral("node")] = QString::number(*target);
                args[QStringLiteral("attach")] = true;
            }
            // After the drop returns: the drag's source may be rebuilt by the change. An object of
            // another document is copied in first.
            QTimer::singleShot(0, this, [this, args, dragged = *object]() mutable {
                objectdrag::land(m_controller, dragged, tr("Drop"), [this, &args](quint64 row) {
                    args[QStringLiteral("row")] = QString::number(row);
                    m_controller.run(QStringLiteral("object.drop"), args);
                });
            });
        }
        return true;
    }
    default:
        return QWidget::eventFilter(watched, event);
    }
}

void OutlinerPanel::viewScene(quint64 scene)
{
    m_controller.run(QStringLiteral("scene.view"), {{"scene", QString::number(scene)}});
}
