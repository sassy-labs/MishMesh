#include "PropertiesPanel.hpp"

#include "ContentBrowserPanel.hpp"
#include "DocumentController.hpp"
#include "InspectorStyle.hpp"
#include "InspectorView.hpp"
#include "Theme.hpp"

#include <QComboBox>
#include <QDoubleSpinBox>
#include <QDragEnterEvent>
#include <QMenu>
#include <QLocale>
#include <QJsonDocument>
#include <QFileInfo>
#include <QDropEvent>
#include <QPainter>
#include <QFormLayout>
#include <QLabel>
#include <QScrollArea>
#include <QVBoxLayout>
#include <QHBoxLayout>
#include <QJsonArray>
#include <QLineEdit>
#include <QSignalBlocker>
#include <QTimer>


namespace {

// An outline over the panel while an asset dragged over it would become the node's component.
class DropOutline final : public QWidget
{
public:
    using QWidget::QWidget;

protected:
    void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing);
        painter.setPen(QPen(palette().color(QPalette::Active, QPalette::Highlight), 2));
        painter.drawRoundedRect(QRectF(rect()).adjusted(2, 2, -2, -2), 6, 6);
    }
};

// An interaction ends this long after the last edit.
constexpr int InteractionIdleMs = 400;

QWidget* row(std::array<QDoubleSpinBox*, 3>& boxes, double step, int decimals, QWidget* parent)
{
    auto* widget = new QWidget(parent);
    auto* layout = new QHBoxLayout(widget);
    layout->setContentsMargins(0, 0, 0, 0);
    for (QDoubleSpinBox*& box : boxes) {
        box = new QDoubleSpinBox(widget);
        box->setRange(-1e6, 1e6);
        box->setSingleStep(step);
        box->setDecimals(decimals);
        box->setKeyboardTracking(false);
        box->setButtonSymbols(QAbstractSpinBox::NoButtons);
        box->setAlignment(Qt::AlignRight);
        box->setMinimumWidth(28);
        box->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Fixed);
        layout->addWidget(box);
    }
    return widget;
}

QJsonArray values(const std::array<QDoubleSpinBox*, 3>& boxes)
{
    return {boxes[0]->value(), boxes[1]->value(), boxes[2]->value()};
}

void setValues(const std::array<QDoubleSpinBox*, 3>& boxes, const std::array<float, 3>& values)
{
    for (size_t i = 0; i < 3; ++i) {
        const QSignalBlocker blocker(boxes[i]);
        boxes[i]->setValue(values[i]);
    }
}

} // namespace

PropertiesPanel::PropertiesPanel(DocumentController& controller, PreviewCache* previews, QWidget* parent)
    : QWidget(parent)
    , m_controller(controller)
    , m_nodeForm(new QWidget(this))
    , m_empty(new QLabel(tr("Nothing selected"), this))
    , m_name(new QLineEdit(m_nodeForm))
    , m_storage(new QComboBox(m_nodeForm))
    , m_interactionTimer(new QTimer(this))
    , m_inspector(new InspectorView(controller, previews, this))
    , m_dropOutline(new DropOutline(this))
{
    // Assets dragged onto a node's properties become its components (fields taking a reference
    // of the asset's kind take it themselves).
    setAcceptDrops(true);
    m_dropOutline->setAttribute(Qt::WA_TransparentForMouseEvents);
    m_dropOutline->hide();
    auto* outer = new QVBoxLayout(this);
    outer->setContentsMargins(0, 0, 0, 0);
    auto* scroll = new QScrollArea(this);
    scroll->setWidgetResizable(true);
    scroll->setFrameShape(QFrame::NoFrame);
    scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    outer->addWidget(scroll);
    auto* content = new QWidget(scroll);
    // The panel's width, whatever the fields would like: they share it rather than run under the
    // edge.
    content->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
    scroll->setWidget(content);
    auto* layout = new QVBoxLayout(content);
    layout->setContentsMargins(0, 0, 0, 12);
    layout->setSpacing(0);
    // The node itself, laid out like the inspector's sections below it.
    auto* form = inspectorstyle::form(m_nodeForm);
    form->setContentsMargins(inspectorstyle::Margin, 12, inspectorstyle::Margin, 10);
    inspectorstyle::addField(form, tr("Name"), m_name);
    // Each transform row keys its property from its label's context menu.
    for (const auto& [text, rowWidget, property] :
         {std::tuple{tr("Location"), row(m_translation, 0.1, 3, m_nodeForm), QStringLiteral("translation")},
          std::tuple{tr("Rotation"), row(m_rotation, 1.0, 2, m_nodeForm), QStringLiteral("rotation")},
          std::tuple{tr("Scale"), row(m_scale, 0.1, 3, m_nodeForm), QStringLiteral("scale")}}) {
        inspectorstyle::addField(form, text, rowWidget);
        QWidget* label = form->labelForField(rowWidget);
        label->setContextMenuPolicy(Qt::CustomContextMenu);
        connect(label, &QWidget::customContextMenuRequested, this, [this, label, property](const QPoint& at) {
            QMenu menu(label);
            menu.addAction(tr("Insert Keyframe"), this, [this, property] {
                m_controller.run(QStringLiteral("anim.add_track"),
                                 {{"table", "Node"}, {"row", QString::number(m_node)}, {"property", property}});
            });
            menu.exec(label->mapToGlobal(at));
        });
    }
    m_storage->addItem(tr("TRS"), QStringLiteral("TRS"));
    m_storage->addItem(tr("Matrix"), QStringLiteral("Matrix"));
    m_storage->setToolTip(tr("How the transform is stored and saved: as translation, rotation and scale, "
                             "or as one matrix (an animated node saves as TRS). It's edited as TRS either way."));
    inspectorstyle::addField(form, tr("Stored As"), m_storage);
    connect(m_storage, &QComboBox::activated, this, [this] {
        if (m_node == 0)
            return;
        m_controller.run(QStringLiteral("table.set"), {{"table", "Node"},
                                                        {"row", QString::number(m_node)},
                                                        {"column", "transform_storage"},
                                                        {"value", m_storage->currentData().toString()}});
    });
    inspectorstyle::compact(m_nodeForm);
    // The empty state says what to do, a little way down the panel.
    // With nothing selected: the file's name and what it holds, over the glTF asset's own
    // properties (version, generator, copyright, extensions) from the inspector.
    m_empty->setAlignment(Qt::AlignLeft | Qt::AlignTop);
    m_empty->setWordWrap(true);
    m_empty->setTextFormat(Qt::RichText);
    m_empty->setContentsMargins(inspectorstyle::Margin, 12, inspectorstyle::Margin, 4);
    layout->addWidget(m_empty);
    layout->addWidget(m_nodeForm);
    layout->addWidget(m_inspector);
    layout->addStretch();

    m_interactionTimer->setSingleShot(true);
    m_interactionTimer->setInterval(InteractionIdleMs);
    connect(m_interactionTimer, &QTimer::timeout, this, &PropertiesPanel::finishInteraction);
    connect(m_name, &QLineEdit::editingFinished, this, &PropertiesPanel::rename);
    for (auto* boxes : {&m_translation, &m_rotation, &m_scale}) {
        for (QDoubleSpinBox* box : *boxes) {
            connect(box, &QDoubleSpinBox::valueChanged, this, &PropertiesPanel::transformEdited);
            connect(box, &QDoubleSpinBox::editingFinished, this, &PropertiesPanel::finishInteraction);
        }
    }
    // A reference in the inspector: nodes are selected, anything else is shown as an asset.
    connect(m_inspector, &InspectorView::inspectRequested, this, [this](const QString& table, quint64 row) {
        if (table == QLatin1String("Node"))
            m_controller.select({row}, DocumentController::Replace);
        else
            inspectAsset(table, row);
    });
    connect(&m_controller, &DocumentController::changed, this,
            [this](bool document, bool, bool selection, bool pose) {
        if (selection) {
            m_assetTable.clear();
            refresh();
            return;
        }
        // Mid-interaction, the boxes already show what was just written; re-reading the Euler
        // angles from the quaternion could make them jump (e.g. 200° shows as -160°). A new pose
        // (another frame, a temporary edit) shows the animated values.
        if ((document || pose) && !m_controller.isInteracting())
            refresh();
    });
    connect(&m_controller, &DocumentController::documentReplaced, this, [this] {
        m_assetTable.clear();
        refresh();
    });
    refresh();
}

quint64 PropertiesPanel::dropNode(const QMimeData* data) const
{
    const auto object = objectdrag::decode(data);
    const bool node = m_assetTable.isEmpty() && m_node != 0 && m_nodeForm->isVisible();
    return node && object && objectdrag::usable(m_controller, *object)
            && mishmesh::attaches_to_node(rust::Str(object->table.toStdString()))
        ? m_node
        : 0;
}

void PropertiesPanel::dragEnterEvent(QDragEnterEvent* event)
{
    if (!dropNode(event->mimeData()))
        return;
    event->acceptProposedAction();
    m_dropOutline->setGeometry(rect());
    m_dropOutline->raise();
    m_dropOutline->show();
}

void PropertiesPanel::dragLeaveEvent(QDragLeaveEvent*)
{
    m_dropOutline->hide();
}

void PropertiesPanel::dropEvent(QDropEvent* event)
{
    m_dropOutline->hide();
    const quint64 node = dropNode(event->mimeData());
    const auto object = objectdrag::decode(event->mimeData());
    if (!node || !object)
        return;
    event->acceptProposedAction();
    objectdrag::land(m_controller, *object, tr("Drop"), [this, node, table = object->table](quint64 row) {
        m_controller.run(QStringLiteral("object.drop"), {{"table", table},
                                                         {"row", QString::number(row)},
                                                         {"node", QString::number(node)},
                                                         {"attach", true}});
    });
}

void PropertiesPanel::inspectAsset(const QString& table, quint64 row)
{
    m_assetTable = table;
    m_assetRow = row;
    refresh();
}

void PropertiesPanel::refresh()
{
    if (!m_assetTable.isEmpty()) {
        m_nodeForm->hide();
        m_empty->hide();
        m_inspector->inspect(m_assetTable, m_assetRow, true);
        return;
    }
    const rust::Vec<uint64_t> selection = m_controller.document().selection();
    m_node = selection.empty() ? 0 : selection.back();
    const mishmesh::NodeProperties properties = m_controller.document().node_properties(m_node);
    const bool shown = m_node != 0 && properties.exists;
    m_nodeForm->setVisible(shown);
    m_empty->setVisible(!shown);
    if (!shown) {
        showDocument();
        return;
    }
    {
        const QSignalBlocker blocker(m_name);
        m_name->setText(mishmesh::toQString(properties.name));
    }
    setValues(m_translation, properties.translation);
    setValues(m_rotation, properties.rotation_euler);
    setValues(m_scale, properties.scale);
    {
        const QSignalBlocker blocker(m_storage);
        m_storage->setCurrentIndex(properties.matrix ? 1 : 0);
    }
    // Animated values outlined, as Blender colours its fields.
    const rust::Vec<uint8_t> states = mishmesh::node_animation(m_controller.document(), m_node);
    for (size_t i = 0; i < 3 && i < states.size(); ++i) {
        static const QString names[] = {QString(), QStringLiteral("animated"), QStringLiteral("keyed"),
                                        QStringLiteral("changed")};
        for (QDoubleSpinBox* box : i == 0 ? m_translation : i == 1 ? m_rotation : m_scale)
            inspectorstyle::markAnimation(box, names[std::min<int>(states[i], 3)]);
    }
    m_inspector->inspect(QStringLiteral("Node"), m_node, false);
}

void PropertiesPanel::showDocument()
{
    const QString path = m_controller.path();
    QStringList counts;
    const QJsonArray collections =
        QJsonDocument::fromJson(mishmesh::toQString(m_controller.document().assets()).toUtf8()).array();
    for (const QJsonValue& collection : collections) {
        const int count = int(collection[QStringLiteral("items")].toArray().size());
        if (count > 0)
            counts << QStringLiteral("%1&nbsp;%2").arg(count).arg(collection[QStringLiteral("label")].toString().toHtmlEscaped());
    }
    const QString name = path.isEmpty() ? tr("Untitled") : QFileInfo(path).fileName();
    QString details;
    if (!path.isEmpty())
        details = QLocale().formattedDataSize(QFileInfo(path).size()) + QStringLiteral(" · ");
    details += counts.isEmpty() ? tr("Empty") : counts.join(QStringLiteral(" · "));
    m_empty->setText(QStringLiteral("<p style='font-size:%3pt; font-weight:600; margin:0'>%1</p>"
                                    "<p style='color:palette(placeholder-text); margin-top:4px'>%2</p>")
                         .arg(name.toHtmlEscaped(), details, QString::number(theme::points(13))));
    // The asset row: there's one per document.
    const QJsonArray assets =
        QJsonDocument::fromJson(mishmesh::toQString(m_controller.document().rows("Asset")).toUtf8()).array();
    if (assets.isEmpty())
        m_inspector->clear();
    else
        m_inspector->inspect(QStringLiteral("Asset"), quint64(assets.first()[QStringLiteral("row")].toInteger()), true,
                             true);
}

void PropertiesPanel::rename()
{
    if (m_node == 0 || !m_name->isModified())
        return;
    m_name->setModified(false);
    m_controller.run(QStringLiteral("node.rename"),
                     {{"node", QString::number(m_node)}, {"name", m_name->text()}});
}

void PropertiesPanel::transformEdited()
{
    if (m_node == 0)
        return;
    m_controller.beginInteraction(tr("Transform"));
    m_interactionTimer->start();
    m_controller.run(QStringLiteral("node.set_transform"),
                     {
                         {"node", QString::number(m_node)},
                         {"translation", values(m_translation)},
                         {"rotation_euler", values(m_rotation)},
                         {"scale", values(m_scale)},
                     });
}

void PropertiesPanel::finishInteraction()
{
    m_interactionTimer->stop();
    m_controller.endInteraction();
}
