#pragma once

#include "core/MishMesh.hpp"

#include <QDialog>

class QCheckBox;
class QComboBox;
class QLabel;
class QSpinBox;

// File → Export…'s options (ADR-0018): compression, and the bits quantization keeps. The file
// name is asked for afterwards.
class ExportDialog final : public QDialog
{
    Q_OBJECT

public:
    explicit ExportDialog(const mishmesh::ExportSettings& settings, QWidget* parent = nullptr);

    mishmesh::ExportSettings settings() const;

private:
    void update();

    QComboBox* m_compression;
    QLabel* m_description;
    QCheckBox* m_quantize;
    QSpinBox* m_position;
    QSpinBox* m_normal;
    QSpinBox* m_texcoord;
    QSpinBox* m_color;
    QSpinBox* m_generic;
};
