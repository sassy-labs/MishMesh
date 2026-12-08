#pragma once

#include "ObjectDrag.hpp"

#include <QHash>
#include <QIcon>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMimeData>
#include <QWidget>

#include <QSet>

#include <optional>
#include <utility>

class DocumentController;
class PreviewCache;
class QComboBox;
class QLineEdit;
class QListWidget;
class QMenu;
class QuickLook;

// The content browser (ADR-0020): glTF's root-level objects (scenes, nodes, meshes, materials,
// textures, images, cameras, lights, skins, animations, ...) as a grid, filtered by kind and
// name, each with how many objects use it. Choosing one shows it in the properties panel (where a
// material is edited with its extensions; a node is selected); dragging one onto a property that
// references its kind assigns it, and a root node dragged onto a scene joins it. Double-clicking a scene opens it in the viewports. Nodes show
// as folders: the root nodes, and double-clicking one with children opens it, with a path back
// above the grid. The New menu makes scenes, materials, cameras, lights, samplers and variants.
// Scenes, nodes, materials, meshes, textures and images show previews (see PreviewCache) with
// their kind's symbol in a corner; the rest show their kind's symbol. Space opens the chosen one
// large in Quick Look (see QuickLook), which follows the choice as the arrow keys move it. Images
// and textures convert between PNG, JPEG and WebP and resize from their context menu.
class ContentBrowserPanel final : public QWidget
{
    Q_OBJECT

public:
    ContentBrowserPanel(DocumentController& controller, PreviewCache& previews, QWidget* parent = nullptr);

    // The kind and name filters, for the panel's owner to place in its header.
    QWidget* filters() const { return m_filters; }
    // The selected asset that can be copied (a material, mesh, texture, image, sampler, camera or
    // light), as its table and row; an empty table if there's none.
    std::pair<QString, quint64> currentAsset() const;
    // Shows an asset just copied in (by Paste), as dropping one does.
    void showReceived(const QString& table, quint64 row) { emit assetChosen(table, row); }
    // Opens Quick Look on the first object of `table`, for screenshots.
    QWidget* quickLookFirst(const QString& table);

signals:
    void assetChosen(const QString& table, quint64 row);
    // An animation was opened: the timeline should show it.
    void animationOpened();

protected:
    void showEvent(QShowEvent* event) override;
    // Drops on the grid: image files become textures, objects of other documents are copied in.
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    void rebuild();
    // Opens a scene (the viewports show it) or a node with children (the grid shows them).
    void open(const QString& table, quint64 row);
    void openNode(quint64 node);
    void newObject(const QString& table);
    QMenu* newMenu(QWidget* parent);
    void contextMenu(const QPoint& at);
    void toggleQuickLook();
    void convertImage(quint64 image, const QString& format);
    void resizeImage(quint64 image);
    void saveImage(quint64 image, const QString& name);

    DocumentController& m_controller;
    PreviewCache& m_previews;
    QWidget* m_filters;
    QComboBox* m_kind;
    QLineEdit* m_search;
    QListWidget* m_grid;
    QuickLook* m_quickLook = nullptr;
    // The document changed while an interaction was open; rebuilt once it ends.
    quint64 m_playing = 0;
    bool m_stale = false;
    // The path to the opened node, root first; empty shows the root nodes.
    QList<quint64> m_nodePath;
    QWidget* m_pathBar;
    // Each node's children count and title, from the last rebuild.
    QHash<quint64, int> m_children;
    QHash<quint64, QString> m_nodeTitles;
};
