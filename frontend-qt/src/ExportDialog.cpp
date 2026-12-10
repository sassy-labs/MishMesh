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

ExportDialog::ExportDialog(const mishmesh::ExportSettings& settings, bool hasSelection, QWidget* parent)
    : QDialog(parent)
{
    setWindowTitle(tr("Export"));

    // Blender's Limit to Selected Objects: the selected nodes with their children and what they
    // need, placed where they are in the world.
    m_selectionOnly = new QCheckBox(tr("Selected nodes only"));
    m_selectionOnly->setChecked(hasSelection && settings.selection_only);
    m_selectionOnly->setEnabled(hasSelection);
    m_selectionOnly->setToolTip(hasSelection ? tr("Exports the selected nodes with their children, and the meshes, "
                                                  "materials, textures and animation they use")
                                             : tr("Select nodes to export them alone"));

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

    m_tangents = new QCheckBox(tr("Write tangents"));
    m_tangents->setChecked(settings.tangents);
    m_tangents->setToolTip(tr("Adds MikkTSpace tangents (TANGENT) to meshes whose materials use "
                              "normal maps or anisotropy and that have none, so every viewer "
                              "shades them the same. Vertices are split at UV seams; the copy "
                              "opens without MishMesh's editable polygons."));

    // GLBv3 is the glTF 2.1 draft's container (ADR-0062): few viewers read it yet.
    m_glbV3 = new QCheckBox(tr("GLB version 3 (glTF 2.1 draft)"));
    m_glbV3->setChecked(settings.glb_v3);
    m_glbV3->setToolTip(tr("Writes a .glb in the 64-bit container of the glTF 2.1 draft. "
                           "Viewers that only read glTF 2.0 can't open it. .gltf files "
                           "ignore this."));

    auto* form = new QFormLayout;
    form->addRow(QString(), m_selectionOnly);
    form->addRow(tr("Compression"), m_compression);
    form->addRow(QString(), m_tangents);
    form->addRow(QString(), m_glbV3);

    m_textures = new QComboBox;
    m_textures->addItem(tr("As Saved"), static_cast<int>(mishmesh::ExportTextures::Keep));
    m_textures->addItem(tr("KTX2"), static_cast<int>(mishmesh::ExportTextures::Ktx2Automatic));
    m_textures->addItem(tr("KTX2, ETC1S Only"), static_cast<int>(mishmesh::ExportTextures::Ktx2Etc1s));
    m_textures->addItem(tr("KTX2, UASTC Only"), static_cast<int>(mishmesh::ExportTextures::Ktx2Uastc));
    m_textures->setCurrentIndex(m_textures->findData(static_cast<int>(settings.textures)));

    m_textureFallback = new QCheckBox(tr("Keep original images as a fallback"));
    m_textureFallback->setChecked(settings.texture_fallback);

    m_textureDescription = new QLabel;
    m_textureDescription->setWordWrap(true);
    m_textureDescription->setMinimumWidth(360);
    m_textureDescription->setForegroundRole(QPalette::PlaceholderText);

    auto* textures = new QGroupBox(tr("Textures"));
    auto* texturesForm = new QFormLayout(textures);
    texturesForm->addRow(tr("Images"), m_textures);
    texturesForm->addRow(m_textureFallback);
    texturesForm->addRow(m_textureDescription);

    auto* buttons = new QDialogButtonBox(QDialogButtonBox::Ok | QDialogButtonBox::Cancel);
    buttons->button(QDialogButtonBox::Ok)->setText(tr("Export…"));
    connect(buttons, &QDialogButtonBox::accepted, this, &QDialog::accept);
    connect(buttons, &QDialogButtonBox::rejected, this, &QDialog::reject);

    auto* layout = new QVBoxLayout(this);
    layout->addLayout(form);
    layout->addWidget(m_description);
    layout->addWidget(bits);
    layout->addWidget(textures);
    layout->addWidget(buttons);

    connect(m_compression, &QComboBox::currentIndexChanged, this, &ExportDialog::update);
    connect(m_quantize, &QCheckBox::toggled, this, &ExportDialog::update);
    connect(m_textures, &QComboBox::currentIndexChanged, this, &ExportDialog::update);
    connect(m_textureFallback, &QCheckBox::toggled, this, &ExportDialog::update);
    update();
}

mishmesh::ExportSettings ExportDialog::settings() const
{
    mishmesh::ExportSettings settings{};
    settings.compression = static_cast<mishmesh::ExportCompression>(m_compression->currentData().toInt());
    settings.quantize = m_quantize->isChecked();
    settings.selection_only = m_selectionOnly->isChecked();
    settings.tangents = m_tangents->isChecked();
    settings.glb_v3 = m_glbV3->isChecked();
    settings.position_bits = static_cast<uint8_t>(m_position->value());
    settings.normal_bits = static_cast<uint8_t>(m_normal->value());
    settings.texcoord_bits = static_cast<uint8_t>(m_texcoord->value());
    settings.color_bits = static_cast<uint8_t>(m_color->value());
    settings.generic_bits = static_cast<uint8_t>(m_generic->value());
    settings.textures = static_cast<mishmesh::ExportTextures>(m_textures->currentData().toInt());
    settings.texture_fallback = m_textureFallback->isChecked();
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

    const auto textures = static_cast<mishmesh::ExportTextures>(m_textures->currentData().toInt());
    const bool ktx2 = textures != mishmesh::ExportTextures::Keep;
    QString textureText;
    switch (textures) {
    case mishmesh::ExportTextures::Ktx2Automatic:
        textureText = tr("Encodes textures as KTX2 (KHR_texture_basisu): ETC1S for colors, UASTC "
                         "for normal maps and other data, as the extension recommends.");
        break;
    case mishmesh::ExportTextures::Ktx2Etc1s:
        textureText = tr("Encodes every texture as KTX2 with ETC1S (KHR_texture_basisu): the "
                         "smallest files, with visible loss on normal maps.");
        break;
    case mishmesh::ExportTextures::Ktx2Uastc:
        textureText = tr("Encodes every texture as KTX2 with UASTC (KHR_texture_basisu): the "
                         "highest quality, at larger sizes.");
        break;
    default:
        textureText = tr("Writes images as Save does.");
        break;
    }
    if (ktx2) {
        textureText += QLatin1Char(' ')
                       + tr("Encoding is lossy and takes seconds per large texture; sizes are rounded "
                            "to multiples of 4.");
        textureText += QLatin1Char(' ')
                       + (m_textureFallback->isChecked()
                              ? tr("Viewers without the extension show the original images.")
                              : tr("Viewers must support the extension to open the copy."));
    }
    m_textureDescription->setText(textureText);
    m_textureFallback->setEnabled(ktx2);
}
