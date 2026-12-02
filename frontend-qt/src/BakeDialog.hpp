#pragma once

#include <QDialog>
#include <QJsonObject>

class DocumentController;
class QCheckBox;
class QComboBox;
class QLabel;
class QSpinBox;
class QTimer;
class QTreeWidget;

// Bakes a mesh's textures from one UV set onto another (ADR-0023): a window listing every texture
// info of the mesh's materials (a material's texture slot) with whether to point it at the new
// set and whether to bake its texture there, a preview of the selected one baked, and the size
// and margin. Onto a new packed set, it copies the source set and packs its islands first.
// Materials other meshes use that lack the target set are flagged, with the offer to give this
// mesh its own copies, so those meshes don't end up reading a set they don't have. Running it is
// one undo step (`uv.duplicate`, `uv.pack_islands`, `uv.bake`).
class BakeDialog final : public QDialog
{
    Q_OBJECT

public:
    BakeDialog(DocumentController& controller, quint64 mesh, quint32 from, QWidget* parent = nullptr);

signals:
    // Baked onto set `to`.
    void baked(quint32 to);

private:
    // The target set; the first free one when baking onto a new packed set.
    quint32 target() const;
    bool newSet() const;
    void refreshPlan();
    void updateConflicts();
    void schedulePreview();
    void showPreview();
    void bake();

    DocumentController& m_controller;
    quint64 m_mesh;
    QJsonObject m_plan;
    QComboBox* m_from;
    QComboBox* m_to;
    QComboBox* m_size;
    QSpinBox* m_margin;
    QTreeWidget* m_infos;
    QLabel* m_conflicts;
    QCheckBox* m_copyShared;
    QLabel* m_preview;
    QLabel* m_previewCaption;
    QTimer* m_previewTimer;
};
