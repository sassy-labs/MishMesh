#include "ExportDialog.hpp"

#include <QCheckBox>
#include <QComboBox>
#include <QDialogButtonBox>
#include <QFormLayout>
#include <QGroupBox>
#include <QLabel>
#include <QPushButton>
#include <QSpinBox>
#include <QVBoxLayout>

namespace {

QSpinBox* bitsBox(int value, int minimum, int maximum)
{
    auto* box = new QSpinBox;
    box->setRange(minimum, maximum);
    box->setValue(value);
    box->setSuffix(QObject::tr(" bits"));
    return box;
}

} // namespace

ExportDialog::ExportDialog(const mishmesh::ExportSettings& settings, QWidget* parent)
    : QDialog(parent)
{
    setWindowTitle(tr("Export"));

    m_compression = new QComboBox;
    m_compression->addItem(tr("None"), static_cast<int>(mishmesh::ExportCompression::Uncompressed));
    m_compression->addItem(tr("meshopt"), static_cast<int>(mishmesh::ExportCompression::Meshopt));
    m_compression->addItem(tr("Draco"), static_cast<int>(mishmesh::ExportCompression::Draco));
    m_compression->setCurrentIndex(m_compression->findData(static_cast<int>(settings.compression)));

    m_description = new QLabel;
    m_description->setWordWrap(true);
    m_description->setMinimumWidth(360);
    m_description->setForegroundRole(QPalette::PlaceholderText);

    m_quantize = new QCheckBox(tr("Quantize"));
    m_quantize->setChecked(settings.quantize);

    m_position = bitsBox(settings.position_bits, 1, 24);
    m_normal = bitsBox(settings.normal_bits, 2, 16);
    m_texcoord = bitsBox(settings.texcoord_bits, 1, 24);
    m_color = bitsBox(settings.color_bits, 1, 16);
    m_generic = bitsBox(settings.generic_bits, 1, 24);

    auto* bits = new QGroupBox(tr("Quantization"));
    auto* bitsForm = new QFormLayout(bits);
    bitsForm->addRow(m_quantize);
    bitsForm->addRow(tr("Positions"), m_position);
    bitsForm->addRow(tr("Normals and tangents"), m_normal);
    bitsForm->addRow(tr("Texture coordinates"), m_texcoord);
    bitsForm->addRow(tr("Colors"), m_color);
    bitsForm->addRow(tr("Other attributes"), m_generic);

    auto* form = new QFormLayout;
    form->addRow(tr("Compression"), m_compression);

    auto* buttons = new QDialogButtonBox(QDialogButtonBox::Ok | QDialogButtonBox::Cancel);
    buttons->button(QDialogButtonBox::Ok)->setText(tr("Export…"));
    connect(buttons, &QDialogButtonBox::accepted, this, &QDialog::accept);
    connect(buttons, &QDialogButtonBox::rejected, this, &QDialog::reject);

    auto* layout = new QVBoxLayout(this);
    layout->addLayout(form);
    layout->addWidget(m_description);
    layout->addWidget(bits);
    layout->addWidget(buttons);

    connect(m_compression, &QComboBox::currentIndexChanged, this, &ExportDialog::update);
    connect(m_quantize, &QCheckBox::toggled, this, &ExportDialog::update);
    update();
}

mishmesh::ExportSettings ExportDialog::settings() const
{
    mishmesh::ExportSettings settings{};
    settings.compression = static_cast<mishmesh::ExportCompression>(m_compression->currentData().toInt());
    settings.quantize = m_quantize->isChecked();
    settings.position_bits = static_cast<uint8_t>(m_position->value());
    settings.normal_bits = static_cast<uint8_t>(m_normal->value());
    settings.texcoord_bits = static_cast<uint8_t>(m_texcoord->value());
    settings.color_bits = static_cast<uint8_t>(m_color->value());
    settings.generic_bits = static_cast<uint8_t>(m_generic->value());
    return settings;
}

void ExportDialog::update()
{
    const auto compression = static_cast<mishmesh::ExportCompression>(m_compression->currentData().toInt());
    const bool meshopt = compression == mishmesh::ExportCompression::Meshopt;
    const bool draco = compression == mishmesh::ExportCompression::Draco;
    // Draco always quantizes; meshopt only if asked.
    const bool quantized = draco || (meshopt && m_quantize->isChecked());

    QString text;
    if (meshopt) {
        text = tr("Compresses vertex data, indices, animations and skins "
                  "(EXT_meshopt_compression); it shrinks most with gzip or zstd on top.");
        if (!quantized)
            text += QLatin1Char(' ') + tr("The copy opens to exactly this document.");
    } else if (draco) {
        text = tr("Compresses triangle meshes (KHR_draco_mesh_compression); animations and other "
                  "data stay as they are. Vertices are reordered and merged.");
    } else {
        text = tr("Writes the same file as Save.");
    }
    if (quantized)
        text += QLatin1Char(' ')
                + tr("Quantized geometry loses precision, and the copy opens as triangles without "
                     "MishMesh's editable polygons.");
    if (meshopt || draco)
        text += QLatin1Char(' ') + tr("Viewers must support the extension to open the copy.");
    m_description->setText(text);

    m_quantize->setVisible(meshopt);
    m_quantize->setEnabled(meshopt);
    for (QSpinBox* box : {m_position, m_normal, m_texcoord})
        box->setEnabled(quantized);
    // meshopt's filters don't cover colors and other attributes; they stay exact.
    m_color->setEnabled(draco);
    m_generic->setEnabled(draco);
    const QString exact = meshopt ? tr("meshopt keeps these exact") : QString();
    m_color->setToolTip(exact);
    m_generic->setToolTip(exact);
}
