#include "OutlinerPanel.hpp"

#include "ContentBrowserPanel.hpp"
#include "DocumentController.hpp"
#include "InspectorStyle.hpp"

#include <QDragMoveEvent>
#include <QDropEvent>
#include <QFrame>
#include <QJsonDocument>
#include <QMimeData>
#include <QHBoxLayout>
#include <QJsonArray>
#include <QJsonObject>
#include <QHeaderView>
#include <QLineEdit>
#include <QTimer>

#include <functional>
#include <optional>
#include <QCursor>
#include <QMenu>
#include <QPainter>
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

// The node rows dragged within the outliner (ADR-0053), alongside the first one as an object of
// the document (so it can also be dropped on a scene, a viewport or a property): their nodes in
// the tree's order, and the scene they were dragged from.
const QString NodesMimeType = QStringLiteral("application/x-mishmesh-nodes");

// The scene row an item is under, if any.
QTreeWidgetItem* sceneItemOf(QTreeWidgetItem* item)
{
    while (item && item->data(0, SceneRole).isNull())
        item = item->parent();
    return item;
}

// A node's own row: not a scene's, not a component's.
bool isNodeItem(const QTreeWidgetItem* item)
{
    return item && item->data(0, SceneRole).isNull() && item->data(0, TableRole).toString().isEmpty()
        && item->data(0, NodeRole).value<quint64>() != 0;
}

// A tree whose node rows drag as the document's nodes.
class NodeTree final : public QTreeWidget
{
public:
    NodeTree(const DocumentController& controller, QWidget* parent)
        : QTreeWidget(parent)
        , m_controller(controller)
    {
    }

protected:
    // A hovered or selected row's background, painted here as one rounded strip across the
    // whole row (the stylesheet leaves this tree's rows clear): Qt paints the indentation, the
    // arrow and the item separately, which left blocks and notches beside the arrows.
    void drawRow(QPainter* painter, const QStyleOptionViewItem& option, const QModelIndex& index) const override
    {
        const bool selected = selectionModel() && selectionModel()->isSelected(index);
        const bool hovered = option.state.testFlag(QStyle::State_MouseOver)
            || indexAt(viewport()->mapFromGlobal(QCursor::pos())) == index && viewport()->underMouse();
        if (selected || hovered) {
            const bool dark = palette().color(QPalette::Window).lightness() < 128;
            QColor fill = selected ? palette().color(QPalette::Highlight) : palette().color(QPalette::WindowText);
            fill.setAlphaF(selected ? (dark ? 0.32f : 0.20f) : (dark ? 0.063f : 0.051f));
            painter->save();
            painter->setRenderHint(QPainter::Antialiasing);
            painter->setPen(Qt::NoPen);
            painter->setBrush(fill);
            const QRectF row = QRectF(option.rect).adjusted(4, 0, -4, 0);
            painter->drawRoundedRect(row, 5, 5);
            painter->restore();
        }
        QTreeWidget::drawRow(painter, option, index);
    }

    QMimeData* mimeData(const QList<QTreeWidgetItem*>& items) const override
    {
        QList<QTreeWidgetItem*> nodes;
        for (QTreeWidgetItemIterator it(const_cast<NodeTree*>(this)); *it; ++it)
            if (items.contains(*it) && isNodeItem(*it))
                nodes << *it;
        if (nodes.isEmpty())
            return nullptr;
        QMimeData* data = objectdrag::encode(m_controller, QStringLiteral("Node"), nodes.first()->data(0, NodeRole).value<quint64>());
        QJsonArray rows;
        for (const QTreeWidgetItem* item : nodes)
            rows << QString::number(item->data(0, NodeRole).value<quint64>());
        QJsonObject list{{"nodes", rows}};
        if (QTreeWidgetItem* scene = sceneItemOf(nodes.first()))
            list[QStringLiteral("from")] = QString::number(scene->data(0, SceneRole).value<quint64>());
        data->setData(NodesMimeType, QJsonDocument(list).toJson(QJsonDocument::Compact));
        return data;
    }

    QStringList mimeTypes() const override { return {objectdrag::MimeType, NodesMimeType}; }

    // Dropping never takes the dragged rows away here: the document's change rebuilds the tree.
    Qt::DropActions supportedDropActions() const override { return Qt::CopyAction; }

private:
    const DocumentController& m_controller;
};

} // namespace

OutlinerPanel::OutlinerPanel(DocumentController& controller, QWidget* parent)
    : QWidget(parent)
    , m_controller(controller)
    , m_tree(new NodeTree(controller, this))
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
    // Nodes dragged within the tree: onto a node to parent them to it, between rows to put them
    // there, onto a scene to make them its roots (ADR-0053).
    m_tree->setDragEnabled(true);
    m_tree->setDragDropMode(QAbstractItemView::DragDrop);
    m_tree->setDefaultDropAction(Qt::CopyAction);
    m_dropLine = new QFrame(m_tree->viewport());
    m_dropLine->setFixedHeight(2);
    m_dropLine->setAutoFillBackground(true);
    {
        QPalette line = m_dropLine->palette();
        line.setColor(QPalette::Window, palette().color(QPalette::Active, QPalette::Highlight));
        m_dropLine->setPalette(line);
    }
    m_dropLine->hide();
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
    // Nodes dragged within the tree (ADR-0053): the `node.reparent` arguments for where they'd
    // go, with the row to highlight (onto a node or a scene) or where to draw the line between
    // rows; nothing where they can't go (under themselves).
    struct Placement {
        QJsonObject args;
        QTreeWidgetItem* onto = nullptr;
        QRect line;
    };
    const auto placementAt = [this](const QDropEvent* drop) -> std::optional<Placement> {
        const QMimeData* mime = drop->mimeData();
        const auto object = objectdrag::decode(mime);
        if (!mime->hasFormat(NodesMimeType) || !object || object->document != m_controller.documentId())
            return std::nullopt;
        const QJsonObject list = QJsonDocument::fromJson(mime->data(NodesMimeType)).object();
        QSet<quint64> dragged;
        for (const QJsonValue& node : list[QStringLiteral("nodes")].toArray())
            dragged.insert(node.toString().toULongLong());
        const auto nodeOf = [](const QTreeWidgetItem* item) {
            return QString::number(item->data(0, NodeRole).value<quint64>());
        };
        const auto underDragged = [&dragged](QTreeWidgetItem* item) {
            for (; item; item = item->parent())
                if (isNodeItem(item) && dragged.contains(item->data(0, NodeRole).value<quint64>()))
                    return true;
            return false;
        };
        Placement placement;
        placement.args = QJsonObject{{"nodes", list[QStringLiteral("nodes")]}};
        if (list.contains(QStringLiteral("from")))
            placement.args[QStringLiteral("from")] = list[QStringLiteral("from")];
        const QPoint at = drop->position().toPoint();
        QTreeWidgetItem* item = m_tree->itemAt(at);
        // A component's row stands for its node's.
        while (item && !item->data(0, TableRole).toString().isEmpty())
            item = item->parent();
        if (!item) {
            // Empty space: the end of the scene the viewports show.
            for (int i = 0; i < m_tree->topLevelItemCount(); ++i) {
                QTreeWidgetItem* scene = m_tree->topLevelItem(i);
                if (!scene->data(0, SceneRole).isNull() && scene->data(0, ViewedRole).toBool()) {
                    placement.args[QStringLiteral("scene")] = QString::number(scene->data(0, SceneRole).value<quint64>());
                    placement.onto = scene;
                    return placement;
                }
            }
            return std::nullopt;
        }
        if (!item->data(0, SceneRole).isNull()) {
            placement.args[QStringLiteral("scene")] = QString::number(item->data(0, SceneRole).value<quint64>());
            placement.onto = item;
            return placement;
        }
        // The middle of a row parents to it; its top or bottom quarter puts them before or after.
        const QRect rect = m_tree->visualItemRect(item);
        const int band = std::max(rect.height() / 4, 2);
        const bool above = at.y() < rect.top() + band;
        const bool below = at.y() > rect.bottom() - band;
        if (!above && !below) {
            if (underDragged(item))
                return std::nullopt;
            placement.args[QStringLiteral("parent")] = nodeOf(item);
            placement.onto = item;
            return placement;
        }
        QTreeWidgetItem* parent = item->parent();
        const auto siblingAt = [this, parent](int index) -> QTreeWidgetItem* {
            const int count = parent ? parent->childCount() : m_tree->topLevelItemCount();
            if (index < 0 || index >= count)
                return nullptr;
            return parent ? parent->child(index) : m_tree->topLevelItem(index);
        };
        const int index = parent ? parent->indexOfChild(item) : m_tree->indexOfTopLevelItem(item);
        // The first sibling at or after the gap that isn't itself being moved.
        int next = below ? index + 1 : index;
        while (siblingAt(next) && (!isNodeItem(siblingAt(next)) || underDragged(siblingAt(next))))
            ++next;
        if (QTreeWidgetItem* before = siblingAt(next))
            placement.args[QStringLiteral("before")] = nodeOf(before);
        if (isNodeItem(parent)) {
            if (underDragged(parent))
                return std::nullopt;
            placement.args[QStringLiteral("parent")] = nodeOf(parent);
        } else if (parent && !parent->data(0, SceneRole).isNull()) {
            placement.args[QStringLiteral("scene")] = QString::number(parent->data(0, SceneRole).value<quint64>());
        }
        const int y = below ? rect.bottom() + 1 : rect.top();
        placement.line = QRect(rect.left(), y - 1, m_tree->viewport()->width() - rect.left(), 2);
        return placement;
    };
    const auto showPlacement = [this, &highlight](const std::optional<Placement>& placement) {
        highlight(placement ? placement->onto : nullptr);
        if (placement && placement->line.isValid()) {
            m_dropLine->setGeometry(placement->line);
            m_dropLine->show();
            m_dropLine->raise();
        } else {
            m_dropLine->hide();
        }
    };
    if (const auto* drop = dynamic_cast<QDropEvent*>(event);
        drop && drop->mimeData() && drop->mimeData()->hasFormat(NodesMimeType)
        && objectdrag::decode(drop->mimeData()).value_or(objectdrag::Dragged{}).document == m_controller.documentId()) {
        auto* mutableDrop = static_cast<QDropEvent*>(event);
        const std::optional<Placement> placement = placementAt(drop);
        if (event->type() == QEvent::Drop) {
            showPlacement(std::nullopt);
            if (placement) {
                mutableDrop->setDropAction(Qt::CopyAction);
                mutableDrop->accept();
                // After the drop returns: the change rebuilds the rows the drag came from.
                QTimer::singleShot(0, this, [this, args = placement->args] {
                    m_controller.run(QStringLiteral("node.reparent"), args);
                });
            } else {
                mutableDrop->ignore();
            }
            return true;
        }
        showPlacement(placement);
        // Entering is always taken (the drag starts over its own rows, where it can't go), or
        // no moves would follow.
        if (placement || event->type() == QEvent::DragEnter) {
            mutableDrop->setDropAction(Qt::CopyAction);
            mutableDrop->accept();
        } else {
            mutableDrop->ignore();
        }
        return true;
    }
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
        m_dropLine->hide();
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
