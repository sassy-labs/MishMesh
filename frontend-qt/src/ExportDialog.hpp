#pragma once

#include "core/MishMesh.hpp"

#include <QDialog>

class QCheckBox;
class QComboBox;
class QLabel;
class QSpinBox;

// File → Export…'s options: geometry compression and the bits quantization keeps (ADR-0018), and
// KTX2 textures (ADR-0033). The file name is asked for afterwards.
class ExportDialog final : public QDialog
{
    Q_OBJECT

public:
    // `hasSelection`: whether "Selected nodes only" can be ticked (ADR-0048).
    explicit ExportDialog(const mishmesh::ExportSettings& settings, bool hasSelection, QWidget* parent = nullptr);

    mishmesh::ExportSettings settings() const;

private:
    void update();

    QCheckBox* m_selectionOnly;
    QComboBox* m_compression;
    QLabel* m_description;
    QCheckBox* m_quantize;
    QCheckBox* m_tangents;
    QCheckBox* m_glbV3;
    QSpinBox* m_position;
    QSpinBox* m_normal;
    QSpinBox* m_texcoord;
    QSpinBox* m_color;
    QSpinBox* m_generic;
    QComboBox* m_textures;
    QCheckBox* m_textureFallback;
    QLabel* m_textureDescription;
};
