#include "BakeDialog.hpp"

#include "DocumentController.hpp"
#include "InspectorStyle.hpp"

#include <QCheckBox>
#include <QComboBox>
#include <QDialogButtonBox>
#include <QFormLayout>
#include <QHBoxLayout>
#include <QHash>
#include <QHeaderView>
#include <QImage>
#include <QJsonArray>
#include <QJsonDocument>
#include <QLabel>
#include <QPixmap>
#include <QPushButton>
#include <QSpinBox>
#include <QTimer>
#include <QTreeWidget>
#include <QVBoxLayout>

namespace {

enum Column { SlotColumn, TextureColumn, ReadsColumn, RetargetColumn, BakeColumn };
constexpr int MaterialRole = Qt::UserRole;
constexpr int SlotRole = Qt::UserRole + 1;
constexpr int PreviewSize = 220;
// The "to" menu's entry for a new set: the source copied and its islands packed.
constexpr int NewSet = -1;

QString setName(quint32 set)
{
    return QStringLiteral("TEXCOORD_%1").arg(set);
}

} // namespace

BakeDialog::BakeDialog(DocumentController& controller, quint64 mesh, quint32 from, QWidget* parent)
    : QDialog(parent)
    , m_controller(controller)
    , m_mesh(mesh)
    , m_from(new QComboBox(this))
    , m_to(new QComboBox(this))
    , m_size(new QComboBox(this))
    , m_margin(new QSpinBox(this))
    , m_infos(new QTreeWidget(this))
    , m_conflicts(new QLabel(this))
    , m_copyShared(new QCheckBox(tr("Give this mesh its own copies of those materials"), this))
    , m_preview(new QLabel(this))
    , m_previewCaption(new QLabel(this))
    , m_previewTimer(new QTimer(this))
{
    setWindowTitle(tr("Bake Textures"));
    setAttribute(Qt::WA_DeleteOnClose);
    resize(760, 520);

    // The sets: from any, to any other or a new packed copy.
    const QJsonObject plan =
        QJsonDocument::fromJson(mishmesh::toQString(mishmesh::uv_bake_plan(controller.document(), mesh, 0)).toUtf8())
            .object();
    for (const QJsonValue& set : plan[QStringLiteral("sets")].toArray()) {
        m_from->addItem(setName(quint32(set.toInt())), set.toInt());
        m_to->addItem(setName(quint32(set.toInt())), set.toInt());
    }
    m_to->addItem(tr("New Packed Set"), NewSet);
    // From the set shown, if a texture reads it; else from the one most textures read.
    QHash<int, int> readers;
    for (const QJsonValue& info : plan[QStringLiteral("infos")].toArray())
        ++readers[info[QStringLiteral("set")].toInt()];
    if (!readers.contains(int(from)) && !readers.isEmpty()) {
        int most = 0;
        for (auto it = readers.begin(); it != readers.end(); ++it)
            if (it.value() > most) {
                most = it.value();
                from = quint32(it.key());
            }
    }
    m_from->setCurrentIndex(std::max(0, m_from->findData(int(from))));
    // Another set if there is one, else a new packed copy.
    m_to->setCurrentIndex(m_to->count() > 2 ? (m_from->currentIndex() == 0 ? 1 : 0) : m_to->count() - 1);
    m_size->addItem(tr("As the Source"), 0);
    for (const int size : {512, 1024, 2048, 4096})
        m_size->addItem(QStringLiteral("%1 × %1").arg(size), size);
    m_margin->setRange(0, 64);
    m_margin->setValue(4);
    m_margin->setSuffix(tr(" px"));

    auto* form = inspectorstyle::form(nullptr);
    inspectorstyle::addField(form, tr("From"), m_from);
    inspectorstyle::addField(form, tr("Onto"), m_to);
    inspectorstyle::addField(form, tr("Size"), m_size);
    inspectorstyle::addField(form, tr("Margin"), m_margin);

    m_infos->setColumnCount(5);
    m_infos->setHeaderLabels({tr("Texture Slot"), tr("Texture"), tr("Reads"), tr("New Set"), tr("Bake")});
    m_infos->setRootIsDecorated(false);
    m_infos->header()->setStretchLastSection(false);
    m_infos->header()->setSectionResizeMode(SlotColumn, QHeaderView::Stretch);
    m_infos->header()->setSectionResizeMode(TextureColumn, QHeaderView::Stretch);
    for (const int column : {ReadsColumn, RetargetColumn, BakeColumn})
        m_infos->header()->setSectionResizeMode(column, QHeaderView::ResizeToContents);

    m_conflicts->setWordWrap(true);
    m_conflicts->setTextFormat(Qt::RichText);
    m_copyShared->setChecked(true);

    m_preview->setFixedSize(PreviewSize, PreviewSize);
    m_preview->setAlignment(Qt::AlignCenter);
    m_preview->setStyleSheet(QStringLiteral("background: palette(base); border-radius: 6px;"));
    m_previewCaption->setWordWrap(true);
    m_previewCaption->setForegroundRole(QPalette::PlaceholderText);
    m_previewCaption->setFixedWidth(PreviewSize);
    m_previewTimer->setSingleShot(true);
    m_previewTimer->setInterval(150);

    auto* buttons = new QDialogButtonBox(QDialogButtonBox::Cancel, this);
    auto* bake = buttons->addButton(tr("Bake"), QDialogButtonBox::AcceptRole);
    bake->setDefault(true);

    auto* left = new QVBoxLayout;
    left->addLayout(form);
    left->addSpacing(8);
    left->addWidget(m_infos, 1);
    left->addWidget(m_conflicts);
    left->addWidget(m_copyShared);
    auto* right = new QVBoxLayout;
    right->addWidget(m_preview);
    right->addWidget(m_previewCaption);
    right->addStretch();
    auto* columns = new QHBoxLayout;
    columns->addLayout(left, 1);
    columns->addSpacing(12);
    columns->addLayout(right);
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(16, 16, 16, 12);
    layout->addLayout(columns, 1);
    layout->addWidget(buttons);

    connect(m_from, &QComboBox::currentIndexChanged, this, &BakeDialog::refreshPlan);
    connect(m_to, &QComboBox::currentIndexChanged, this, &BakeDialog::refreshPlan);
    connect(m_infos, &QTreeWidget::currentItemChanged, this, &BakeDialog::schedulePreview);
    connect(m_infos, &QTreeWidget::itemChanged, this, [this](QTreeWidgetItem* item, int column) {
        // Baking a texture means pointing its slot at the new set.
        if (column == BakeColumn && item->checkState(BakeColumn) == Qt::Checked)
            item->setCheckState(RetargetColumn, Qt::Checked);
        if (column == RetargetColumn && item->checkState(RetargetColumn) == Qt::Unchecked)
            item->setCheckState(BakeColumn, Qt::Unchecked);
        updateConflicts();
        schedulePreview();
    });
    connect(m_previewTimer, &QTimer::timeout, this, &BakeDialog::showPreview);
    connect(buttons, &QDialogButtonBox::rejected, this, &QDialog::reject);
    connect(buttons, &QDialogButtonBox::accepted, this, &BakeDialog::bake);
    refreshPlan();
}

bool BakeDialog::newSet() const
{
    return m_to->currentData().toInt() == NewSet;
}

quint32 BakeDialog::target() const
{
    if (!newSet())
        return quint32(m_to->currentData().toInt());
    // The first free set number, as uv.duplicate takes.
    QList<int> sets;
    for (int i = 0; i < m_from->count(); ++i)
        sets << m_from->itemData(i).toInt();
    quint32 set = 0;
    while (sets.contains(int(set)))
        ++set;
    return set;
}

void BakeDialog::refreshPlan()
{
    const quint32 from = quint32(m_from->currentData().toInt());
    m_plan = QJsonDocument::fromJson(
                 mishmesh::toQString(mishmesh::uv_bake_plan(m_controller.document(), m_mesh, target())).toUtf8())
                 .object();
    const QSignalBlocker blocker(m_infos);
    m_infos->clear();
    for (const QJsonValue& info : m_plan[QStringLiteral("infos")].toArray()) {
        auto* item = new QTreeWidgetItem(m_infos);
        item->setText(SlotColumn, QStringLiteral("%1 · %2").arg(info[QStringLiteral("material_name")].toString(),
                                                                 info[QStringLiteral("slot_name")].toString()));
        item->setText(TextureColumn, info[QStringLiteral("texture_name")].toString());
        const quint32 reads = quint32(info[QStringLiteral("set")].toInt());
        item->setText(ReadsColumn, setName(reads));
        item->setData(SlotColumn, MaterialRole, info[QStringLiteral("material")].toString());
        item->setData(SlotColumn, SlotRole, info[QStringLiteral("slot")].toInt());
        // By default, every texture reading the source set moves to the new one, baked.
        const Qt::CheckState state = reads == from ? Qt::Checked : Qt::Unchecked;
        item->setCheckState(RetargetColumn, state);
        item->setCheckState(BakeColumn, state);
    }
    if (m_infos->topLevelItemCount() > 0)
        m_infos->setCurrentItem(m_infos->topLevelItem(0));
    updateConflicts();
    schedulePreview();
}

void BakeDialog::updateConflicts()
{
    // Only materials whose slots will change matter.
    QStringList changing;
    for (int i = 0; i < m_infos->topLevelItemCount(); ++i) {
        QTreeWidgetItem* item = m_infos->topLevelItem(i);
        if (item->checkState(RetargetColumn) == Qt::Checked)
            changing << item->data(SlotColumn, MaterialRole).toString();
    }
    QStringList lines;
    for (const QJsonValue& conflict : m_plan[QStringLiteral("conflicts")].toArray()) {
        if (!changing.contains(conflict[QStringLiteral("material")].toString()))
            continue;
        QStringList meshes;
        for (const QJsonValue& mesh : conflict[QStringLiteral("meshes")].toArray())
            meshes << mesh.toString().toHtmlEscaped();
        lines << tr("<b>%1</b> is also used by %2, which %3 no %4.")
                     .arg(conflict[QStringLiteral("name")].toString().toHtmlEscaped(), meshes.join(QStringLiteral(", ")),
                          meshes.size() == 1 ? tr("has") : tr("have"), setName(target()));
    }
    m_conflicts->setText(lines.join(QStringLiteral("<br>")));
    m_conflicts->setVisible(!lines.isEmpty());
    m_copyShared->setVisible(!lines.isEmpty());
}

void BakeDialog::schedulePreview()
{
    m_previewTimer->start();
}

void BakeDialog::showPreview()
{
    QTreeWidgetItem* item = m_infos->currentItem();
    m_preview->setPixmap(QPixmap());
    if (!item) {
        m_preview->setText(tr("No textures"));
        m_previewCaption->clear();
        return;
    }
    const quint32 reads = quint32(item->text(ReadsColumn).mid(9).toUInt());
    if (reads != quint32(m_from->currentData().toInt())) {
        m_preview->setText(tr("Reads %1,\nnot %2").arg(item->text(ReadsColumn), m_from->currentText()));
        m_previewCaption->setText(tr("Its texture isn't laid out on the source set, so baking it from there would scramble it."));
        return;
    }
    if (newSet()) {
        m_preview->setText(tr("Shown once the\nset is packed"));
        m_previewCaption->setText(tr("%1 on a packed copy of %2").arg(item->text(TextureColumn), m_from->currentText()));
        return;
    }
    const qreal ratio = devicePixelRatioF();
    const int size = int(PreviewSize * ratio);
    const rust::Vec<uint8_t> pixels = mishmesh::uv_bake_preview(
        m_controller.document(), m_mesh, quint32(m_from->currentData().toInt()), target(),
        item->data(SlotColumn, MaterialRole).toString().toULongLong(), quint32(item->data(SlotColumn, SlotRole).toInt()),
        quint32(size));
    if (pixels.size() != size_t(size) * size * 4) {
        m_preview->setText(tr("Nothing to bake"));
        m_previewCaption->clear();
        return;
    }
    QImage image(pixels.data(), size, size, size * 4, QImage::Format_RGBA8888);
    QPixmap pixmap = QPixmap::fromImage(image.copy());
    pixmap.setDevicePixelRatio(ratio);
    m_preview->setPixmap(pixmap);
    m_previewCaption->setText(tr("%1 baked onto %2").arg(item->text(TextureColumn), setName(target())));
}

void BakeDialog::bake()
{
    const quint32 from = quint32(m_from->currentData().toInt());
    const quint32 to = target();
    const QString mesh = QString::number(m_mesh);
    QJsonArray infos;
    for (int i = 0; i < m_infos->topLevelItemCount(); ++i) {
        QTreeWidgetItem* item = m_infos->topLevelItem(i);
        if (item->checkState(RetargetColumn) != Qt::Checked)
            continue;
        infos.append(QJsonObject{{"material", item->data(SlotColumn, MaterialRole).toString()},
                                 {"slot", item->data(SlotColumn, SlotRole).toInt()},
                                 {"bake", item->checkState(BakeColumn) == Qt::Checked}});
    }
    QJsonObject args{{"mesh", mesh},
                     {"from", qint64(from)},
                     {"to", qint64(to)},
                     {"margin", m_margin->value()},
                     {"infos", infos},
                     {"copy_shared", m_copyShared->isChecked()}};
    if (const int size = m_size->currentData().toInt())
        args[QStringLiteral("size")] = size;
    m_controller.beginInteraction(tr("Bake Textures"));
    bool done = true;
    if (newSet()) {
        done = m_controller.run(QStringLiteral("uv.duplicate"), {{"mesh", mesh}, {"set", qint64(from)}})
            && m_controller.run(QStringLiteral("uv.pack_islands"), {{"mesh", mesh}, {"set", qint64(to)}});
    }
    if (done && !infos.isEmpty())
        done = m_controller.run(QStringLiteral("uv.bake"), args);
    m_controller.endInteraction();
    if (!done)
        return;
    emit baked(to);
    accept();
}
