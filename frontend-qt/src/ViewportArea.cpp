#include "ViewportArea.hpp"

#include "BakeDialog.hpp"
#include "DocumentController.hpp"

#include <QActionGroup>
#include <algorithm>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QHash>
#include <QDialog>
#include <QDialogButtonBox>
#include <QFormLayout>
#include <QSpinBox>
#include <QDoubleSpinBox>
#include <QComboBox>
#include <QPushButton>
#include <QApplication>
#include <QMenu>
#include <QSplitter>
#include <QTimer>
#include <QVBoxLayout>

ViewportArea::ViewportArea(const mishmesh::Gpu& gpu, DocumentController& controller, QWidget* parent)
    : QWidget(parent)
    , m_rows(new QSplitter(Qt::Vertical, this))
    , m_columns{new QSplitter(Qt::Horizontal), new QSplitter(Qt::Horizontal)}
    , m_gpu(gpu)
    , m_controller(controller)
{
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->addWidget(m_rows);
    for (QSplitter* columns : m_columns) {
        columns->setChildrenCollapsible(false);
        m_rows->addWidget(columns);
    }
    m_rows->setChildrenCollapsible(false);

    for (QSplitter* splitter : {m_rows, m_columns[0], m_columns[1]}) {
        // Thin dark lines between the views, wide enough to grab (the views' native windows take
        // the pointer right up to them).
        splitter->setHandleWidth(4);
        splitter->setObjectName(QStringLiteral("ViewportDivider"));
    }
    for (int index = 0; index < int(m_viewports.size()); ++index) {
        auto* viewport = new ViewportWindow(gpu, controller);
        // The container embeds the QWindow and takes ownership of it.
        QWidget* container = QWidget::createWindowContainer(viewport);
        m_columns[index / 2]->addWidget(container);
        m_viewports[index] = viewport;
        m_containers[index] = container;
        // The view's name in its corner opens what else it can show.
        connect(viewport, &ViewportWindow::viewMenuRequested, this, [this, viewport](const QPoint& at) {
            QMenu menu;
            fillViewMenu(&menu, viewport);
            menu.exec(at);
        });
        connect(viewport, &ViewportWindow::activated, this, [this, index] { activate(index); });
        connect(viewport, &ViewportWindow::cornerButtonClicked, this, &ViewportArea::bottomPanelRequested);
        connect(viewport, &ViewportWindow::contextMenuRequested, this, &ViewportArea::contextMenuRequested);
        connect(viewport, &ViewportWindow::viewChanged, this, [this, index] { updateHeader(index); });
        updateHeader(index);
    }
    // Camera names may change, and UV editors follow the mesh they show.
    connect(&controller, &DocumentController::changed, this, [this](bool document, bool, bool selection) {
        for (int index = 0; index < int(m_viewports.size()); ++index) {
            ViewportWindow* viewport = m_viewports[index];
            if (viewport->isUvEditor() && (document || selection))
                pickUvTexture(viewport, false);
            if (document && (viewport->lookingThrough() || viewport->isUvEditor()))
                updateHeader(index);
        }
    });
    setViewportLayout(Single);
}

QString ViewportArea::viewName(const ViewportWindow* viewport) const
{
    if (viewport->isUvEditor()) {
        const QJsonObject choices = uvChoices();
        for (const QJsonValue& texture : choices[QStringLiteral("textures")].toArray())
            if (texture[QStringLiteral("texture")].toString().toULongLong() == viewport->uvTexture())
                return tr("UV Editor · TEXCOORD_%1 · %2").arg(viewport->uvSet()).arg(texture[QStringLiteral("label")].toString());
        return tr("UV Editor · TEXCOORD_%1").arg(viewport->uvSet());
    }
    if (const quint64 camera = viewport->lookingThrough()) {
        const QString name = mishmesh::toQString(m_controller.document().node_properties(camera).name);
        return tr("Camera: %1").arg(name.isEmpty() ? tr("Camera") : name);
    }
    const QString projection = viewport->isOrthographic() ? tr("Orthographic") : tr("Perspective");
    static const QHash<QString, QString> axes{
        {QStringLiteral("Front"), tr("Front")}, {QStringLiteral("Back"), tr("Back")},
        {QStringLiteral("Right"), tr("Right")}, {QStringLiteral("Left"), tr("Left")},
        {QStringLiteral("Top"), tr("Top")},     {QStringLiteral("Bottom"), tr("Bottom")},
    };
    return QStringLiteral("%1 %2").arg(axes.value(viewport->axisView(), tr("User")), projection);
}

void ViewportArea::updateHeader(int index)
{
    m_viewports[index]->setViewLabel(viewName(m_viewports[index]));
}

quint64 ViewportArea::cameraToLookThrough() const
{
    const rust::Vec<uint64_t> cameras = mishmesh::scene_cameras(m_controller.document());
    if (cameras.empty())
        return 0;
    const rust::Vec<uint64_t> selection = m_controller.document().selection();
    if (!selection.empty() && std::find(cameras.begin(), cameras.end(), selection.back()) != cameras.end())
        return selection.back();
    return cameras.front();
}

QJsonObject ViewportArea::uvChoices() const
{
    return QJsonDocument::fromJson(mishmesh::toQString(mishmesh::uv_choices(m_controller.document())).toUtf8()).object();
}

void ViewportArea::showUvEditor(ViewportWindow* viewport)
{
    viewport->setUvEditor(true);
    pickUvTexture(viewport, false);
}

void ViewportArea::pickUvTexture(ViewportWindow* viewport, bool force, bool keepSet)
{
    const QJsonArray textures = uvChoices()[QStringLiteral("textures")].toArray();
    // Kept while the mesh shown still uses it.
    for (const QJsonValue& texture : textures)
        if (!force && texture[QStringLiteral("texture")].toString().toULongLong() == viewport->uvTexture())
            return;
    // The first texture reading the shown set, else the first at all (and its set).
    if (textures.isEmpty()) {
        viewport->setUvTexture(0);
        return;
    }
    QJsonValue chosen = textures.first();
    bool reading = false;
    for (const QJsonValue& texture : textures) {
        if (quint32(texture[QStringLiteral("set")].toInt()) == viewport->uvSet()) {
            chosen = texture;
            reading = true;
            break;
        }
    }
    // A set chosen on purpose stays, over a checkerboard where no texture reads it.
    if (keepSet && !reading) {
        viewport->setUvTexture(0);
        return;
    }
    viewport->setUvSet(quint32(chosen[QStringLiteral("set")].toInt()));
    viewport->setUvTexture(chosen[QStringLiteral("texture")].toString().toULongLong());
}

void ViewportArea::fillUvMenu(QMenu* menu, ViewportWindow* viewport)
{
    menu->addAction(tr("3D View"), viewport, [viewport] { viewport->setUvEditor(false); });
    const QJsonObject choices = uvChoices();
    const QString mesh = choices[QStringLiteral("mesh")].toString();
    menu->addSection(tr("UV Set"));
    const QJsonArray sets = choices[QStringLiteral("sets")].toArray();
    if (sets.isEmpty())
        menu->addAction(mesh.isEmpty() ? tr("No Mesh Selected") : tr("No UV Sets"))->setEnabled(false);
    for (const QJsonValue& value : sets) {
        const quint32 set = quint32(value.toInt());
        QAction* action = menu->addAction(QStringLiteral("TEXCOORD_%1").arg(set), viewport, [this, viewport, set] {
            viewport->setUvSet(set);
            pickUvTexture(viewport, true, true);
        });
        action->setCheckable(true);
        action->setChecked(viewport->uvSet() == set);
    }
    menu->addSection(tr("Texture"));
    for (const QJsonValue& texture : choices[QStringLiteral("textures")].toArray()) {
        const quint64 id = texture[QStringLiteral("texture")].toString().toULongLong();
        const quint32 set = quint32(texture[QStringLiteral("set")].toInt());
        QAction* action = menu->addAction(texture[QStringLiteral("label")].toString(), viewport, [viewport, id, set] {
            viewport->setUvSet(set);
            viewport->setUvTexture(id);
        });
        action->setCheckable(true);
        action->setChecked(viewport->uvTexture() == id);
        if (set != viewport->uvSet())
            action->setToolTip(tr("Reads TEXCOORD_%1").arg(set));
    }
    QAction* checker = menu->addAction(tr("Checkerboard"), viewport, [viewport] { viewport->setUvTexture(0); });
    checker->setCheckable(true);
    checker->setChecked(viewport->uvTexture() == 0);
    menu->addSeparator();
    // Working on the sets (ADR-0023): a copy to lay out again, packing in place, and baking
    // textures from one set onto another in a window of its own. The view then shows the result.
    const bool hasSets = !mesh.isEmpty() && !sets.isEmpty();
    // Generating a set from the geometry (ADR-0040), into a new set unless another is chosen.
    const auto generate = [this, viewport, mesh, sets](const QString& method, const QString& title) {
        QDialog dialog(window());
        dialog.setWindowTitle(title);
        auto* form = new QFormLayout(&dialog);
        auto* into = new QComboBox(&dialog);
        qint64 free = 0;
        while (std::ranges::any_of(sets, [free](const QJsonValue& v) { return v.toInteger() == free; }))
            ++free;
        into->addItem(tr("New Set (TEXCOORD_%1)").arg(free), free);
        for (const QJsonValue& value : sets)
            into->addItem(tr("Replace TEXCOORD_%1").arg(value.toInt()), value.toInt());
        form->addRow(tr("Into"), into);
        QJsonObject args{{"mesh", mesh}, {"method", method}};
        QDoubleSpinBox* angle = nullptr;
        QDoubleSpinBox* margin = nullptr;
        QDoubleSpinBox* size = nullptr;
        if (method == QLatin1String("smart")) {
            angle = new QDoubleSpinBox(&dialog);
            angle->setRange(1, 89);
            angle->setDecimals(0);
            angle->setSuffix(QStringLiteral("°"));
            angle->setValue(66);
            angle->setToolTip(tr("Faces turned further apart than this go on separate islands"));
            margin = new QDoubleSpinBox(&dialog);
            margin->setRange(0, 0.2);
            margin->setDecimals(3);
            margin->setSingleStep(0.001);
            margin->setValue(0.004);
            margin->setToolTip(tr("Space between islands, as a share of the texture's width"));
            form->addRow(tr("Angle Limit"), angle);
            form->addRow(tr("Island Margin"), margin);
        } else {
            size = new QDoubleSpinBox(&dialog);
            size->setRange(0.001, 1e6);
            size->setDecimals(3);
            size->setSuffix(tr(" m"));
            size->setValue(1);
            size->setToolTip(tr("How far a tiling texture reaches before it repeats"));
            form->addRow(tr("Size"), size);
        }
        auto* buttons = new QDialogButtonBox(QDialogButtonBox::Ok | QDialogButtonBox::Cancel, &dialog);
        buttons->button(QDialogButtonBox::Ok)->setText(tr("Generate"));
        connect(buttons, &QDialogButtonBox::accepted, &dialog, &QDialog::accept);
        connect(buttons, &QDialogButtonBox::rejected, &dialog, &QDialog::reject);
        form->addRow(buttons);
        if (dialog.exec() != QDialog::Accepted)
            return;
        const qint64 set = into->currentData().toLongLong();
        args[QStringLiteral("set")] = set;
        if (angle) {
            args[QStringLiteral("angle")] = angle->value();
            args[QStringLiteral("margin")] = margin->value();
        }
        if (size)
            args[QStringLiteral("size")] = size->value();
        if (!m_controller.run(QStringLiteral("uv.generate"), args))
            return;
        viewport->setUvSet(quint32(set));
        pickUvTexture(viewport, true, true);
    };
    menu->addAction(tr("Smart UV Project…"), viewport, [generate] {
        generate(QStringLiteral("smart"), tr("Smart UV Project"));
    })->setEnabled(!mesh.isEmpty());
    menu->addAction(tr("Cube Projection…"), viewport, [generate] {
        generate(QStringLiteral("cube"), tr("Cube Projection"));
    })->setEnabled(!mesh.isEmpty());
    menu->addAction(tr("Duplicate UV Set"), viewport, [this, viewport, mesh] {
        if (!m_controller.run(QStringLiteral("uv.duplicate"), {{"mesh", mesh}, {"set", qint64(viewport->uvSet())}}))
            return;
        const QJsonArray sets = uvChoices()[QStringLiteral("sets")].toArray();
        viewport->setUvSet(quint32(sets.last().toInt()));
        pickUvTexture(viewport, true, true);
    })->setEnabled(hasSets);
    menu->addAction(tr("Pack Islands"), viewport, [this, viewport, mesh] {
        m_controller.run(QStringLiteral("uv.pack_islands"), {{"mesh", mesh}, {"set", qint64(viewport->uvSet())}});
    })->setEnabled(hasSets);
    menu->addAction(tr("Bake Textures…"), viewport, [this, viewport, mesh] {
        auto* dialog = new BakeDialog(m_controller, mesh.toULongLong(), viewport->uvSet(), window());
        connect(dialog, &BakeDialog::baked, viewport, [this, viewport](quint32 to) {
            viewport->setUvSet(to);
            pickUvTexture(viewport, true, true);
        });
        dialog->show();
    })->setEnabled(hasSets);
    // Ambient occlusion and thickness, ray traced into the shown UV set (ADR-0028).
    const auto bakeShading = [this, viewport, mesh](const QString& kind, const QString& title) {
        QDialog dialog(window());
        dialog.setWindowTitle(title);
        auto* form = new QFormLayout(&dialog);
        auto* size = new QComboBox(&dialog);
        for (const int s : {256, 512, 1024, 2048})
            size->addItem(QStringLiteral("%1 × %1").arg(s), s);
        size->setCurrentIndex(1);
        auto* samples = new QSpinBox(&dialog);
        samples->setRange(4, 1024);
        samples->setValue(64);
        auto* distance = new QDoubleSpinBox(&dialog);
        distance->setRange(0.0, 1e6);
        distance->setDecimals(3);
        distance->setSpecialValueText(tr("Automatic (a fifth of the mesh)"));
        form->addRow(tr("Size"), size);
        form->addRow(tr("Rays per texel"), samples);
        form->addRow(kind == QLatin1String("occlusion") ? tr("Reach") : tr("Deepest"), distance);
        auto* buttons = new QDialogButtonBox(QDialogButtonBox::Ok | QDialogButtonBox::Cancel, &dialog);
        buttons->button(QDialogButtonBox::Ok)->setText(tr("Bake"));
        connect(buttons, &QDialogButtonBox::accepted, &dialog, &QDialog::accept);
        connect(buttons, &QDialogButtonBox::rejected, &dialog, &QDialog::reject);
        form->addRow(buttons);
        if (dialog.exec() != QDialog::Accepted)
            return;
        QJsonObject args{{"mesh", mesh},
                         {"kind", kind},
                         {"set", qint64(viewport->uvSet())},
                         {"size", size->currentData().toInt()},
                         {"samples", samples->value()}};
        if (distance->value() > 0)
            args[QStringLiteral("distance")] = distance->value();
        // On the GPU in the background; the toolbar's status panel shows how far it's got.
        const QByteArray json = QJsonDocument(args).toJson(QJsonDocument::Compact);
        try {
            m_controller.startTask(m_gpu.start_occlusion_bake(m_controller.document(), json.toStdString()));
        } catch (const rust::Error& e) {
            emit m_controller.error(QString::fromUtf8(e.what()));
        }
    };
    const bool baking = m_controller.hasTask();
    menu->addAction(tr("Bake Ambient Occlusion…"), viewport, [bakeShading] {
        bakeShading(QStringLiteral("occlusion"), tr("Bake Ambient Occlusion"));
    })->setEnabled(hasSets && !baking);
    menu->addAction(tr("Bake Thickness…"), viewport, [bakeShading] {
        bakeShading(QStringLiteral("thickness"), tr("Bake Thickness"));
    })->setEnabled(hasSets && !baking);
}

void ViewportArea::fillViewMenu(QMenu* menu, ViewportWindow* viewport)
{
    menu->clear();
    if (viewport->isUvEditor()) {
        fillUvMenu(menu, viewport);
        return;
    }
    auto* projections = new QActionGroup(menu);
    for (const auto& [orthographic, text] : {std::pair{false, tr("Perspective")}, std::pair{true, tr("Orthographic")}}) {
        QAction* action = menu->addAction(text, viewport, [viewport, orthographic] {
            viewport->lookThrough(0);
            viewport->setOrthographic(orthographic);
        });
        action->setCheckable(true);
        action->setChecked(!viewport->lookingThrough() && viewport->isOrthographic() == orthographic);
        projections->addAction(action);
    }
    menu->addAction(tr("UV Editor"), viewport, [this, viewport] { showUvEditor(viewport); });
    menu->addSeparator();
    for (const auto& [axis, text] : {std::pair{QStringLiteral("Front"), tr("Front")},
                                     std::pair{QStringLiteral("Back"), tr("Back")},
                                     std::pair{QStringLiteral("Right"), tr("Right")},
                                     std::pair{QStringLiteral("Left"), tr("Left")},
                                     std::pair{QStringLiteral("Top"), tr("Top")},
                                     std::pair{QStringLiteral("Bottom"), tr("Bottom")}}) {
        QAction* action = menu->addAction(text, viewport, [viewport, axis] { viewport->viewFrom(axis); });
        action->setCheckable(true);
        action->setChecked(viewport->axisView() == axis);
    }
    menu->addSeparator();
    const rust::Vec<uint64_t> cameras = mishmesh::scene_cameras(m_controller.document());
    if (cameras.empty()) {
        menu->addAction(tr("No Cameras"))->setEnabled(false);
        return;
    }
    for (const uint64_t camera : cameras) {
        QString name = mishmesh::toQString(m_controller.document().node_properties(camera).name);
        if (name.isEmpty())
            name = tr("Camera");
        QAction* action = menu->addAction(tr("Look Through %1").arg(name), viewport,
                                          [viewport, camera] { viewport->lookThrough(camera); });
        action->setCheckable(true);
        action->setChecked(viewport->lookingThrough() == camera);
    }
}

void ViewportArea::setViewportLayout(Layout layout)
{
    m_layout = layout;
    for (int index = 0; index < int(m_containers.size()); ++index)
        m_containers[index]->setVisible(index < int(layout));
    m_columns[1]->setVisible(layout == Quad);
    // The extra views start out orthographic along axes, the first time they show.
    const auto preset = [this](int index, const QString& axis) {
        if (m_preset[index])
            return;
        m_preset[index] = true;
        m_viewports[index]->presetView(axis, true);
    };
    if (layout == SideBySide)
        preset(1, QStringLiteral("Front"));
    if (layout == Quad) {
        preset(1, QStringLiteral("Front"));
        preset(2, QStringLiteral("Top"));
        preset(3, QStringLiteral("Right"));
    }
    // Equal shares each time the layout changes, once the panes just shown have been laid out
    // (splitters drop sizes given to hidden panes). The splitters scale these to fit.
    QTimer::singleShot(0, this, [this] {
        for (QSplitter* columns : m_columns)
            columns->setSizes({1000, 1000});
        m_rows->setSizes({1000, 1000});
    });
    if (m_active >= int(layout))
        activate(0);
    updateFrames();
    emit layoutChanged(layout);
}

void ViewportArea::setBottomPanelHidden(bool hidden)
{
    m_bottomHidden = hidden;
    updateFrames();
}

void ViewportArea::setLocalOrientation(bool local)
{
    m_localOrientation = local;
    for (ViewportWindow* viewport : m_viewports)
        viewport->setLocalOrientation(local);
    emit orientationChanged(local);
}

void ViewportArea::setGizmoMode(ViewportWindow::GizmoMode mode)
{
    bool refused = false;
    for (ViewportWindow* viewport : m_viewports) {
        viewport->setGizmoMode(mode);
        refused |= viewport->gizmoMode() != mode;
    }
    // A viewport refuses only mid-drag, and the others are idle, so they all switch back.
    if (refused) {
        for (ViewportWindow* viewport : m_viewports)
            viewport->setGizmoMode(m_gizmoMode);
    } else
        m_gizmoMode = mode;
    emit gizmoModeChanged(m_gizmoMode);
}

void ViewportArea::activate(int index)
{
    if (index == m_active)
        return;
    m_active = index;
    updateFrames();
    emit activeViewportChanged(m_viewports[index]);
}

void ViewportArea::updateFrames()
{
    // The core outlines the active view, while more than one shows, in the active group's
    // colour even while the window is in the background (the inactive highlight is a barely
    // visible grey).
    const QColor accent = palette().color(QPalette::Active, QPalette::Highlight);
    for (int index = 0; index < int(m_viewports.size()); ++index) {
        m_viewports[index]->setHighlight(m_layout != Single && index == m_active ? accent : QColor());
        m_viewports[index]->setCornerButton(m_bottomHidden && index == int(m_layout) - 1);
    }
}

void ViewportArea::changeEvent(QEvent* event)
{
    QWidget::changeEvent(event);
    if (event->type() == QEvent::PaletteChange)
        updateFrames();
}
