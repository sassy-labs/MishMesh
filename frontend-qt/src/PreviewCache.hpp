#pragma once

#include <QHash>
#include <QIcon>
#include <QObject>
#include <QSet>
#include <QStringList>

class DocumentController;
class QTimer;
namespace mishmesh {
struct Gpu;
}

// Asset previews (ADR-0020), rendered by the core and shared by every panel that shows them: the
// content browser's grid and the inspector's reference menus. Materials show on spheres, meshes
// as themselves, textures on a turned tile and images flat. A preview is rendered when a panel
// first asks for it, one at a time between events; after an edit the old ones keep showing until
// the edits settle, then the ones asked for again are rendered afresh.
class PreviewCache final : public QObject
{
    Q_OBJECT

public:
    // Previews' size in points; they're rendered for the sharpest screen's pixel ratio.
    static constexpr int Size = 64;

    // Without a GPU there are no previews. Make it before the panels using it, so it hears of an
    // edit first and their requests afterwards count.
    PreviewCache(DocumentController& controller, const mishmesh::Gpu* gpu, QObject* parent = nullptr);

    static bool previewable(const QString& table);
    // The GPU previews render with, or null.
    const mishmesh::Gpu* gpu() const { return m_gpu; }
    // The preview of `row` of `table`, possibly out of date, or null while there's none yet;
    // asks for it to be rendered (or rendered again) either way. `ready` reports it.
    QIcon icon(const QString& table, quint64 row);

signals:
    void ready(const QString& table, quint64 row, const QIcon& icon);

private:
    void schedule();
    void renderNext();

    DocumentController& m_controller;
    const mishmesh::Gpu* m_gpu;
    // By "table:row"; those in m_stale show until they're rendered again.
    QHash<QString, QIcon> m_icons;
    QSet<QString> m_stale;
    // Asked for and missing or stale, in the order asked.
    QStringList m_wanted;
    QTimer* m_timer;
};
