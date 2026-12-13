#pragma once

#include <QWidget>

#include <array>

class DocumentController;
class InspectorView;
class PreviewCache;
class QDoubleSpinBox;
class QLabel;
class QLineEdit;
class QMimeData;
class QTimer;

// The active node's name and transform, then the inspector's sections for everything it uses and
// has attached (ADR-0020); or, after choosing an asset in the content browser, that asset.
// Assets dragged onto a node's properties become its components.
// Spin-box edits commit live as one interaction, which ends shortly after the last change (or
// when editing finishes), so a drag undoes as one step.
class QComboBox;

class PropertiesPanel final : public QWidget
{
    Q_OBJECT

public:
    PropertiesPanel(DocumentController& controller, PreviewCache* previews, QWidget* parent = nullptr);

    // Shows an asset (a material, a mesh, any row) until the selection changes.
    void inspectAsset(const QString& table, quint64 row);

protected:
    void dragEnterEvent(QDragEnterEvent* event) override;
    void dragLeaveEvent(QDragLeaveEvent* event) override;
    void dropEvent(QDropEvent* event) override;

private:
    // The node an asset dragged with `data` would become a component of, or 0.
    quint64 dropNode(const QMimeData* data) const;
    void refresh();
    // Nothing selected: the document's name, size and contents, and its glTF asset properties.
    void showDocument();
    void rename();
    void transformEdited();
    void finishInteraction();

    DocumentController& m_controller;
    quint64 m_node = 0;
    QString m_assetTable;
    quint64 m_assetRow = 0;
    QWidget* m_nodeForm;
    QLabel* m_empty;
    QLineEdit* m_name;
    std::array<QDoubleSpinBox*, 3> m_translation{};
    std::array<QDoubleSpinBox*, 3> m_rotation{};
    std::array<QDoubleSpinBox*, 3> m_scale{};
    // How the transform is stored and written: TRS or a matrix (ADR-0064). It's edited as TRS
    // either way.
    QComboBox* m_storage;
    QTimer* m_interactionTimer;
    InspectorView* m_inspector;
    QWidget* m_dropOutline;
};
