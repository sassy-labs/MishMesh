#include "ContentBrowserPanel.hpp"

#include "DocumentController.hpp"
#include "InspectorStyle.hpp"
#include "PreviewCache.hpp"
#include "QuickLook.hpp"
#include "Theme.hpp"

#include <QApplication>
#include <QCheckBox>
#include <QComboBox>
#include <QDialog>
#include <QDialogButtonBox>
#include <QPushButton>
#include <QFormLayout>
#include <QKeyEvent>
#include <QSpinBox>
#include <QDragMoveEvent>
#include <QDropEvent>
#include <QFile>
#include <QFileDialog>
#include <QFileInfo>
#include <QMessageBox>
#include <QMimeData>
#include <QFontMetrics>
#include <QImage>
#include <QPainter>
#include <QPainterPath>
#include <QPixmap>
#include <QTimer>
#include <QHBoxLayout>
#include <QIcon>
#include <QJsonArray>
#include <QLabel>
#include <QLineEdit>
#include <QListWidget>
#include <QMenu>
#include <QToolButton>
#include <QVBoxLayout>

namespace {

constexpr int TableRole = Qt::UserRole;
constexpr int RowRole = Qt::UserRole + 1;
constexpr int PreviewSize = PreviewCache::Size;

// A kind's symbol at its usual size, centred in a thumbnail's space, so a grid mixing symbols and
// previews lines up without blowing symbols up.
QIcon thumbnailSymbol(const QIcon& symbol, qreal ratio)
{
    constexpr int SymbolSize = 30;
    QPixmap pixmap(QSize(PreviewSize, PreviewSize) * ratio);
    pixmap.setDevicePixelRatio(ratio);
    pixmap.fill(Qt::transparent);
    QPainter painter(&pixmap);
    const int offset = (PreviewSize - SymbolSize) / 2;
    symbol.paint(&painter, QRect(offset, offset, SymbolSize, SymbolSize));
    painter.end();
    return QIcon(pixmap);
}

// A preview with its kind's symbol in a badge at the upper left, so a grid of previews tells a
// scene from a node from a mesh, and for a node how many children it has in a badge at the lower
// right, so nodes read as folders to open.
QIcon decorated(const QIcon& preview, const QString& table, int children, const QFont& font, const QPalette& palette,
                qreal ratio)
{
    QPixmap pixmap(QSize(PreviewSize, PreviewSize) * ratio);
    pixmap.setDevicePixelRatio(ratio);
    pixmap.fill(Qt::transparent);
    QPainter painter(&pixmap);
    painter.setRenderHint(QPainter::Antialiasing);
    preview.paint(&painter, QRect(0, 0, PreviewSize, PreviewSize));
    const QRectF kind(3, 3, 18, 18);
    painter.setPen(Qt::NoPen);
    QColor plate = palette.color(QPalette::Window);
    plate.setAlphaF(0.85);
    painter.setBrush(plate);
    painter.drawRoundedRect(kind, 5, 5);
    inspectorstyle::objectIcon(table).paint(&painter, kind.adjusted(3, 3, -3, -3).toRect());
    if (children > 0) {
        QFont small = font;
        small.setPointSizeF(theme::points(9));
        small.setWeight(QFont::DemiBold);
        painter.setFont(small);
        const QString text = QString::number(children);
        const int width = std::max(16, QFontMetrics(small).horizontalAdvance(text) + 8);
        const QRectF pill(PreviewSize - width - 2, PreviewSize - 18, width, 16);
        painter.setBrush(palette.color(QPalette::Accent));
        painter.drawRoundedRect(pill, 8, 8);
        painter.setPen(Qt::white);
        painter.drawText(pill, Qt::AlignCenter, text);
    }
    painter.end();
    return QIcon(pixmap);
}

// The kinds the New menu makes, with their labels.
const QList<std::pair<QString, const char*>> NewKinds{
    {QStringLiteral("Scene"), QT_TRANSLATE_NOOP("ContentBrowserPanel", "New Scene")},
    {QStringLiteral("Material"), QT_TRANSLATE_NOOP("ContentBrowserPanel", "New Material")},
    {QStringLiteral("Camera"), QT_TRANSLATE_NOOP("ContentBrowserPanel", "New Camera")},
    {QStringLiteral("Light"), QT_TRANSLATE_NOOP("ContentBrowserPanel", "New Light")},
    {QStringLiteral("Sampler"), QT_TRANSLATE_NOOP("ContentBrowserPanel", "New Sampler")},
    {QStringLiteral("MaterialVariant"), QT_TRANSLATE_NOOP("ContentBrowserPanel", "New Material Variant")},
};

// The rows of `table` in the document's assets.
QList<quint64> assetRows(const QJsonArray& collections, const QString& table)
{
    QList<quint64> rows;
    for (const QJsonValue& collection : collections) {
        if (collection[QStringLiteral("table")].toString() != table)
            continue;
        for (const QJsonValue& entry : collection[QStringLiteral("items")].toArray())
            rows.append(quint64(entry[QStringLiteral("row")].toInteger()));
    }
    return rows;
}

// A grid whose items drag as objects of the document.
class AssetGrid final : public QListWidget
{
public:
    AssetGrid(const DocumentController& controller, QWidget* parent)
        : QListWidget(parent)
        , m_controller(controller)
    {
    }

protected:
    QMimeData* mimeData(const QList<QListWidgetItem*>& items) const override
    {
        if (items.isEmpty())
            return nullptr;
        const QListWidgetItem* item = items.first();
        return objectdrag::encode(m_controller, item->data(TableRole).toString(), item->data(RowRole).value<quint64>());
    }

    QStringList mimeTypes() const override { return {objectdrag::MimeType}; }

private:
    const DocumentController& m_controller;
};

} // namespace

ContentBrowserPanel::ContentBrowserPanel(DocumentController& controller, PreviewCache& previews, QWidget* parent)
    : QWidget(parent)
    , m_controller(controller)
    , m_previews(previews)
    , m_filters(new QWidget(this))
    , m_kind(new QComboBox(m_filters))
    , m_search(new QLineEdit(m_filters))
    , m_grid(new AssetGrid(controller, this))
    , m_pathBar(new QWidget(this))
{
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(4);
    auto* filters = new QHBoxLayout(m_filters);
    filters->setContentsMargins(0, 0, 0, 0);
    m_kind->setAttribute(Qt::WA_MacSmallSize);
    m_kind->setSizeAdjustPolicy(QComboBox::AdjustToContents);
    m_search->setAttribute(Qt::WA_MacSmallSize);
    m_search->setPlaceholderText(tr("Filter"));
    m_search->setClearButtonEnabled(true);
    inspectorstyle::search(m_search);
    m_search->addAction(inspectorstyle::symbol(QStringLiteral("line.3.horizontal.decrease")), QLineEdit::LeadingPosition);
    m_search->setFixedWidth(180);
    auto* add = new QToolButton(m_filters);
    inspectorstyle::flat(add);
    add->setIcon(inspectorstyle::symbol(QStringLiteral("plus")));
    add->setToolTip(tr("New Object"));
    add->setPopupMode(QToolButton::InstantPopup);
    add->setMenu(newMenu(add));
    filters->addWidget(add);
    filters->addWidget(m_kind);
    filters->addWidget(m_search);
    auto* path = new QHBoxLayout(m_pathBar);
    path->setContentsMargins(4, 0, 4, 0);
    path->setSpacing(2);
    m_pathBar->hide();
    layout->addWidget(m_pathBar);
    layout->addWidget(m_grid, 1);

    m_grid->setViewMode(QListView::IconMode);
    m_grid->setResizeMode(QListView::Adjust);
    m_grid->setMovement(QListView::Static);
    m_grid->setIconSize(QSize(PreviewSize, PreviewSize));
    m_grid->setGridSize(QSize(PreviewSize + 32, PreviewSize + 48));
    m_grid->setWordWrap(true);
    m_grid->setUniformItemSizes(true);
    m_grid->setSpacing(4);
    m_grid->setSelectionMode(QAbstractItemView::SingleSelection);
    m_grid->setDragEnabled(true);
    m_grid->setDragDropMode(QAbstractItemView::DragDrop);
    m_grid->viewport()->installEventFilter(this);
    m_grid->installEventFilter(this);
    m_grid->setContextMenuPolicy(Qt::CustomContextMenu);

    // A node is selected, like clicking it in the outliner; the rest show in the properties.
    connect(m_grid, &QListWidget::itemClicked, this, [this](QListWidgetItem* item) {
        const QString table = item->data(TableRole).toString();
        const quint64 row = item->data(RowRole).value<quint64>();
        if (table == QLatin1String("Node"))
            m_controller.select({row}, DocumentController::Replace);
        else
            emit assetChosen(table, row);
    });
    connect(m_grid, &QListWidget::itemDoubleClicked, this, [this](QListWidgetItem* item) {
        open(item->data(TableRole).toString(), item->data(RowRole).value<quint64>());
    });
    // Quick Look follows the chosen item.
    connect(m_grid, &QListWidget::currentItemChanged, this, [this](QListWidgetItem* item) {
        if (item && m_quickLook && m_quickLook->isVisible())
            m_quickLook->showObject(item->data(TableRole).toString(), item->data(RowRole).value<quint64>(),
                                    item->text());
    });
    connect(m_grid, &QWidget::customContextMenuRequested, this, &ContentBrowserPanel::contextMenu);
    connect(m_kind, &QComboBox::currentIndexChanged, this, [this] {
        m_nodePath.clear();
        rebuild();
    });
    connect(m_search, &QLineEdit::textChanged, this, &ContentBrowserPanel::rebuild);
    connect(&m_previews, &PreviewCache::ready, this, [this](const QString& table, quint64 row, const QIcon& icon) {
        for (int i = 0; i < m_grid->count(); ++i) {
            QListWidgetItem* item = m_grid->item(i);
            if (item->data(RowRole).value<quint64>() == row && item->data(TableRole).toString() == table)
                item->setIcon(decorated(icon, table, table == QLatin1String("Node") ? m_children.value(row) : 0,
                                        font(), palette(), devicePixelRatioF()));
        }
    });
    connect(&m_controller, &DocumentController::changed, this, [this](bool document, bool, bool, bool) {
        // Not on every dab of a brush stroke or step of a drag: once it ends.
        // The bold animation follows the timeline's.
        m_stale = m_stale || document || m_controller.document().playback().animation != m_playing;
        if (m_stale && !m_controller.isDocumentInteracting())
            rebuild();
    });
    connect(&m_controller, &DocumentController::documentReplaced, this, &ContentBrowserPanel::rebuild);
    rebuild();
}

void ContentBrowserPanel::rebuild()
{
    m_stale = false;
    const QString json = mishmesh::toQString(m_controller.document().assets());
    const QJsonArray collections = QJsonDocument::fromJson(json.toUtf8()).array();

    // The kinds this document has, each with its count; the chosen one kept.
    const QString kind = m_kind->currentData().toString();
    {
        const QSignalBlocker blocker(m_kind);
        m_kind->clear();
        m_kind->addItem(tr("All Objects"), QString());
        for (const QJsonValue& collection : collections) {
            const int count = int(collection[QStringLiteral("items")].toArray().size());
            if (count > 0)
                m_kind->addItem(inspectorstyle::objectIcon(collection[QStringLiteral("table")].toString()),
                                QStringLiteral("%1 (%2)").arg(collection[QStringLiteral("label")].toString()).arg(count),
                                collection[QStringLiteral("table")].toString());
        }
        m_kind->setCurrentIndex(std::max(0, m_kind->findData(kind)));
    }

    // The nodes' tree, and the opened node's path while all its nodes still exist.
    m_children.clear();
    m_nodeTitles.clear();
    for (const QJsonValue& collection : collections) {
        if (collection[QStringLiteral("table")].toString() != QLatin1String("Node"))
            continue;
        for (const QJsonValue& entry : collection[QStringLiteral("items")].toArray()) {
            const quint64 row = quint64(entry[QStringLiteral("row")].toInteger());
            m_children.insert(row, entry[QStringLiteral("children")].toInt());
            m_nodeTitles.insert(row, entry[QStringLiteral("title")].toString());
        }
    }
    while (!m_nodePath.isEmpty() && !m_nodeTitles.contains(m_nodePath.last()))
        m_nodePath.removeLast();
    const quint64 openNode = m_nodePath.isEmpty() ? 0 : m_nodePath.last();
    {
        auto* path = static_cast<QHBoxLayout*>(m_pathBar->layout());
        while (QLayoutItem* item = path->takeAt(0)) {
            delete item->widget();
            delete item;
        }
        const auto crumb = [this, path](const QString& text, int depth, bool current) {
            auto* button = new QToolButton(m_pathBar);
            inspectorstyle::flat(button);
            button->setText(text);
            button->setEnabled(!current);
            QFont font = button->font();
            font.setWeight(current ? QFont::DemiBold : QFont::Normal);
            button->setFont(font);
            connect(button, &QToolButton::clicked, this, [this, depth] {
                m_nodePath = m_nodePath.mid(0, depth);
                rebuild();
            });
            path->addWidget(button);
        };
        auto* back = new QToolButton(m_pathBar);
        inspectorstyle::flat(back);
        back->setIcon(inspectorstyle::symbol(QStringLiteral("chevron.left")));
        back->setToolTip(tr("Back to the Parent Node"));
        connect(back, &QToolButton::clicked, this, [this] {
            if (!m_nodePath.isEmpty())
                m_nodePath.removeLast();
            rebuild();
        });
        path->addWidget(back);
        crumb(tr("Root Nodes"), 0, false);
        for (qsizetype i = 0; i < m_nodePath.size(); ++i) {
            auto* separator = new QLabel(QStringLiteral("›"), m_pathBar);
            separator->setForegroundRole(QPalette::PlaceholderText);
            path->addWidget(separator);
            crumb(m_nodeTitles.value(m_nodePath[i]), int(i + 1), i + 1 == m_nodePath.size());
        }
        path->addStretch(1);
        m_pathBar->setVisible(openNode != 0);
    }

    const QString shownKind = m_kind->currentData().toString();
    const QString search = m_search->text().trimmed();
    const QListWidgetItem* current = m_grid->currentItem();
    const QString currentKey = current ? current->data(TableRole).toString() + QString::number(current->data(RowRole).value<quint64>()) : QString();
    m_grid->clear();
    const quint64 playing = m_playing = m_controller.document().playback().animation;
    for (const QJsonValue& collection : collections) {
        const QString table = collection[QStringLiteral("table")].toString();
        if (!shownKind.isEmpty() && table != shownKind)
            continue;
        // Inside a node, its children are all there is.
        const bool nodes = table == QLatin1String("Node");
        if (openNode != 0 && !nodes)
            continue;
        const QIcon kindIcon = thumbnailSymbol(inspectorstyle::objectIcon(table), devicePixelRatioF());
        for (const QJsonValue& entry : collection[QStringLiteral("items")].toArray()) {
            const QString title = entry[QStringLiteral("title")].toString();
            if (!search.isEmpty() && !title.contains(search, Qt::CaseInsensitive))
                continue;
            const quint64 row = quint64(entry[QStringLiteral("row")].toInteger());
            if (nodes && quint64(entry[QStringLiteral("parent")].toInteger()) != openNode)
                continue;
            // Only a shown panel asks for previews; a hidden one asks when it's shown again.
            const QIcon preview = isVisible() ? m_previews.icon(table, row) : QIcon();
            const int children = entry[QStringLiteral("children")].toInt();
            // A kind's symbol alone needs no badge, but a node's children still show.
            const QIcon icon = !preview.isNull() || children > 0
                ? decorated(preview.isNull() ? kindIcon : preview, table, children, font(), palette(),
                            devicePixelRatioF())
                : kindIcon;
            auto* item = new QListWidgetItem(icon, title, m_grid);
            item->setData(TableRole, table);
            item->setData(RowRole, QVariant::fromValue(row));
            if (table == QLatin1String("Scene")) {
                // The scene to open, not an asset to assign.
                item->setFlags(item->flags() & ~Qt::ItemIsDragEnabled);
                const bool isDefault = entry[QStringLiteral("default")].toBool();
                item->setToolTip(QStringLiteral("%1\n%2\n%3").arg(
                    title, isDefault ? tr("The default scene: the one viewers show") : tr("Scene"),
                    tr("Double-click to open it")));
                if (isDefault) {
                    QFont bold = item->font();
                    bold.setWeight(QFont::DemiBold);
                    item->setFont(bold);
                }
            } else if (nodes) {
                // Root nodes drag onto a scene (in the outliner or a viewport) to join it.
                if (openNode != 0)
                    item->setFlags(item->flags() & ~Qt::ItemIsDragEnabled);
                item->setToolTip(children == 0 ? QStringLiteral("%1\n%2").arg(title, tr("Node"))
                                               : QStringLiteral("%1\n%2\n%3").arg(
                                                     title, tr("Node with %n children", nullptr, children),
                                                     tr("Double-click to open it")));
            } else if (table == QLatin1String("Animation")) {
                // Nothing uses an animation; it plays on its own. The one the timeline plays is
                // bold, as the default scene is.
                const int channels = entry[QStringLiteral("channels")].toInt();
                item->setToolTip(QStringLiteral("%1\n%2\n%3").arg(
                    title,
                    tr("Animation, %1 s, %n channel(s)", nullptr, channels)
                        .arg(entry[QStringLiteral("duration")].toDouble(), 0, 'f', 2),
                    tr("Double-click to open it in the timeline")));
                if (row == playing) {
                    QFont bold = item->font();
                    bold.setWeight(QFont::DemiBold);
                    item->setFont(bold);
                }
            } else {
                const int users = entry[QStringLiteral("users")].toInt();
                item->setToolTip(QStringLiteral("%1\n%2").arg(title,
                                                             users == 0 ? tr("%1, unused").arg(table)
                                                                        : tr("%1, used by %2").arg(table).arg(users)));
                if (users == 0)
                    item->setForeground(palette().color(QPalette::PlaceholderText));
            }
            if (table + QString::number(row) == currentKey)
                m_grid->setCurrentItem(item);
        }
    }
}

void ContentBrowserPanel::open(const QString& table, quint64 row)
{
    if (table == QLatin1String("Scene"))
        m_controller.run(QStringLiteral("scene.view"), {{"scene", QString::number(row)}});
    else if (table == QLatin1String("Node") && m_children.value(row) > 0)
        openNode(row);
    else if (table == QLatin1String("Animation")) {
        m_controller.run(QStringLiteral("playback.set_animation"), {{"animation", QString::number(row)}});
        emit animationOpened();
    }
}

void ContentBrowserPanel::openNode(quint64 node)
{
    m_nodePath.append(node);
    m_search->clear();
    rebuild();
}

QMenu* ContentBrowserPanel::newMenu(QWidget* parent)
{
    auto* menu = new QMenu(tr("New"), parent);
    for (const auto& [table, label] : NewKinds) {
        menu->addAction(inspectorstyle::objectIcon(table), tr(label), this, [this, table] { newObject(table); });
        if (table == QLatin1String("Scene"))
            menu->addSeparator();
    }
    return menu;
}

void ContentBrowserPanel::newObject(const QString& table)
{
    const auto rows = [this, table] {
        const QString json = mishmesh::toQString(m_controller.document().assets());
        return assetRows(QJsonDocument::fromJson(json.toUtf8()).array(), table);
    };
    const QList<quint64> before = rows();
    if (!m_controller.run(QStringLiteral("object.new"), {{"table", table}}))
        return;
    quint64 made = 0;
    for (const quint64 row : rows())
        if (!before.contains(row))
            made = row;
    if (!made)
        return;
    // A new scene opens; the new object is chosen, to name it in the properties.
    if (table == QLatin1String("Scene"))
        m_controller.run(QStringLiteral("scene.view"), {{"scene", QString::number(made)}});
    for (int i = 0; i < m_grid->count(); ++i) {
        QListWidgetItem* item = m_grid->item(i);
        if (item->data(RowRole).value<quint64>() == made && item->data(TableRole).toString() == table) {
            m_grid->setCurrentItem(item);
            m_grid->scrollToItem(item);
        }
    }
    emit assetChosen(table, made);
}

void ContentBrowserPanel::toggleQuickLook()
{
    if (m_quickLook && m_quickLook->isVisible()) {
        m_quickLook->close();
        return;
    }
    QListWidgetItem* item = m_grid->currentItem();
    if (!item)
        return;
    if (!m_quickLook) {
        m_quickLook = new QuickLook(m_controller, m_previews.gpu(), this);
        connect(m_quickLook, &QuickLook::step, this, [this](int direction, bool rows) {
            // As if the arrow key had been pressed in the grid, which knows its layout.
            const int key = rows ? (direction < 0 ? Qt::Key_Up : Qt::Key_Down)
                                 : (direction < 0 ? Qt::Key_Left : Qt::Key_Right);
            QKeyEvent press(QEvent::KeyPress, key, Qt::NoModifier);
            QApplication::sendEvent(m_grid, &press);
        });
    }
    m_quickLook->showObject(item->data(TableRole).toString(), item->data(RowRole).value<quint64>(), item->text());
}

QWidget* ContentBrowserPanel::quickLookFirst(const QString& table)
{
    for (int i = 0; i < m_grid->count(); ++i) {
        if (m_grid->item(i)->data(TableRole).toString() == table) {
            m_grid->setCurrentItem(m_grid->item(i));
            toggleQuickLook();
            return m_quickLook;
        }
    }
    return nullptr;
}

void ContentBrowserPanel::convertImage(quint64 image, const QString& format)
{
    m_controller.run(QStringLiteral("image.convert"),
                     {{QStringLiteral("image"), QString::number(image)}, {QStringLiteral("format"), format}});
}

void ContentBrowserPanel::resizeImage(quint64 image)
{
    const QJsonObject info = QJsonDocument::fromJson(
                                 mishmesh::toQString(mishmesh::image_info(m_controller.document(), "Image", image)).toUtf8())
                                 .object();
    if (info.isEmpty())
        return;
    const int width = info[QStringLiteral("width")].toInt();
    const int height = info[QStringLiteral("height")].toInt();

    QDialog dialog(this);
    dialog.setWindowTitle(tr("Resize Image"));
    auto* layout = new QVBoxLayout(&dialog);
    auto* form = new QFormLayout;
    auto* widthBox = new QSpinBox(&dialog);
    auto* heightBox = new QSpinBox(&dialog);
    for (QSpinBox* box : {widthBox, heightBox}) {
        box->setRange(1, 16384);
        box->setSuffix(tr(" px"));
    }
    widthBox->setValue(width);
    heightBox->setValue(height);
    auto* keep = new QCheckBox(tr("Keep proportions"), &dialog);
    keep->setChecked(true);
    auto* filter = new QComboBox(&dialog);
    filter->addItem(tr("Lanczos (sharpest)"), QStringLiteral("lanczos"));
    filter->addItem(tr("Linear"), QStringLiteral("linear"));
    filter->addItem(tr("Nearest (pixel art)"), QStringLiteral("nearest"));
    // Common steps: halve, double, and the nearest powers of two (which GPUs mip best).
    auto* presets = new QHBoxLayout;
    const auto preset = [&](const QString& text, int w, int h) {
        auto* button = new QToolButton(&dialog);
        button->setText(text);
        connect(button, &QToolButton::clicked, &dialog, [=] {
            const QSignalBlocker a(widthBox), b(heightBox);
            widthBox->setValue(w);
            heightBox->setValue(h);
        });
        presets->addWidget(button);
    };
    const auto power = [](int v, bool up) {
        int p = 1;
        while (p * 2 <= v)
            p *= 2;
        return up && p < v ? p * 2 : p;
    };
    preset(QStringLiteral("½"), std::max(1, width / 2), std::max(1, height / 2));
    preset(QStringLiteral("×2"), std::min(16384, width * 2), std::min(16384, height * 2));
    preset(tr("Power of Two ↓"), power(width, false), power(height, false));
    preset(tr("Power of Two ↑"), std::min(16384, power(width, true)), std::min(16384, power(height, true)));
    presets->addStretch(1);
    connect(widthBox, &QSpinBox::valueChanged, &dialog, [=](int w) {
        if (keep->isChecked()) {
            const QSignalBlocker blocker(heightBox);
            heightBox->setValue(std::max(1, int(std::lround(double(w) * height / width))));
        }
    });
    connect(heightBox, &QSpinBox::valueChanged, &dialog, [=](int h) {
        if (keep->isChecked()) {
            const QSignalBlocker blocker(widthBox);
            widthBox->setValue(std::max(1, int(std::lround(double(h) * width / height))));
        }
    });
    form->addRow(tr("Now:"), new QLabel(tr("%1 × %2 pixels").arg(width).arg(height), &dialog));
    form->addRow(tr("Width:"), widthBox);
    form->addRow(tr("Height:"), heightBox);
    form->addRow(QString(), keep);
    form->addRow(tr("Filter:"), filter);
    form->addRow(tr("Presets:"), presets);
    layout->addLayout(form);
    auto* buttons = new QDialogButtonBox(QDialogButtonBox::Ok | QDialogButtonBox::Cancel, &dialog);
    buttons->button(QDialogButtonBox::Ok)->setText(tr("Resize"));
    connect(buttons, &QDialogButtonBox::accepted, &dialog, &QDialog::accept);
    connect(buttons, &QDialogButtonBox::rejected, &dialog, &QDialog::reject);
    layout->addWidget(buttons);
    if (dialog.exec() != QDialog::Accepted)
        return;
    m_controller.run(QStringLiteral("image.resize"), {{QStringLiteral("image"), QString::number(image)},
                                                      {QStringLiteral("width"), widthBox->value()},
                                                      {QStringLiteral("height"), heightBox->value()},
                                                      {QStringLiteral("filter"), filter->currentData().toString()}});
}

void ContentBrowserPanel::saveImage(quint64 image, const QString& name)
{
    // The image's own bytes, as the document holds them (ADR-0048).
    const mishmesh::FileBytes file = mishmesh::image_file(m_controller.document(), "Image", image);
    if (file.bytes.empty())
        return;
    const QString extension = mishmesh::toQString(file.extension);
    const QFileInfo document(m_controller.path().isEmpty() ? QStringLiteral("untitled.glb") : m_controller.path());
    const QString base = name.isEmpty() ? tr("image") : QFileInfo(name).completeBaseName();
    QString path = QFileDialog::getSaveFileName(this, tr("Save Image"),
                                                document.dir().filePath(base + u'.' + extension),
                                                tr("%1 image (*.%2)").arg(extension.toUpper(), extension));
    if (path.isEmpty())
        return;
    if (QFileInfo(path).suffix().isEmpty())
        path += u'.' + extension;
    QFile out(path);
    if (!out.open(QIODevice::WriteOnly)
        || out.write(reinterpret_cast<const char*>(file.bytes.data()), qint64(file.bytes.size())) != qint64(file.bytes.size()))
        QMessageBox::warning(this, tr("Save Image"), tr("Couldn't write %1: %2").arg(path, out.errorString()));
}

void ContentBrowserPanel::contextMenu(const QPoint& at)
{
    QMenu menu(this);
    if (QListWidgetItem* item = m_grid->itemAt(at)) {
        const QString table = item->data(TableRole).toString();
        const quint64 row = item->data(RowRole).value<quint64>();
        m_grid->setCurrentItem(item);
        QAction* look = menu.addAction(inspectorstyle::symbol(QStringLiteral("eye")), tr("Quick Look"), this,
                                       &ContentBrowserPanel::toggleQuickLook);
        look->setShortcut(Qt::Key_Space);
        menu.addSeparator();
        if (table == QLatin1String("Image") || table == QLatin1String("Texture")) {
            const QJsonObject info = QJsonDocument::fromJson(
                                         mishmesh::toQString(mishmesh::image_info(m_controller.document(),
                                                                                  mishmesh::utf8(table), row))
                                             .toUtf8())
                                         .object();
            if (!info.isEmpty()) {
                const quint64 image = quint64(info[QStringLiteral("image")].toInteger());
                const QString format = info[QStringLiteral("format")].toString();
                QMenu* convert = menu.addMenu(tr("Convert Image To"));
                const QList<std::pair<QString, QString>> formats{
                    {QStringLiteral("png"), tr("PNG (lossless)")},
                    {QStringLiteral("jpeg"), tr("JPEG (no transparency)")},
                    {QStringLiteral("webp"), tr("WebP (lossless, EXT_texture_webp)")},
                };
                for (const auto& [name, label] : formats) {
                    QAction* action = convert->addAction(label, this, [this, image, name] { convertImage(image, name); });
                    action->setCheckable(true);
                    action->setChecked(format == QStringLiteral("image/") + name);
                }
                menu.addAction(tr("Resize Image…"), this, [this, image] { resizeImage(image); });
                const QString name = info[QStringLiteral("name")].toString();
                menu.addAction(tr("Save Image…"), this, [this, image, name] { saveImage(image, name); });
                menu.addSeparator();
            }
        }
        if (table == QLatin1String("Material")) {
            // Remap Users, as Blender has it: every primitive, slot and variant using this
            // material uses the chosen one (ADR-0044).
            QMenu* replace = menu.addMenu(tr("Replace With"));
            const QJsonArray materials = QJsonDocument::fromJson(
                mishmesh::toQString(m_controller.document().rows("Material")).toUtf8()).array();
            for (const QJsonValue& material : materials) {
                const quint64 other = quint64(material[QStringLiteral("row")].toInteger());
                if (other == row)
                    continue;
                replace->addAction(material[QStringLiteral("title")].toString(), this, [this, row, other] {
                    m_controller.run(QStringLiteral("material.replace"),
                                     {{"from", QString::number(row)}, {"to", QString::number(other)}});
                });
            }
            replace->setEnabled(!replace->isEmpty() && m_controller.document().can_run("material.replace"));
            menu.addSeparator();
        }
        if (table == QLatin1String("Animation"))
            menu.addAction(tr("Open in Timeline"), this, [this, table, row] { open(table, row); });
        if (table == QLatin1String("Scene")) {
            menu.addAction(tr("Open Scene"), this, [this, table, row] { open(table, row); });
            menu.addAction(tr("Set as Default Scene"), this, [this, row] {
                m_controller.run(QStringLiteral("scene.set_default"), {{"scene", QString::number(row)}});
            });
            menu.addSeparator();
        } else if (table == QLatin1String("Node") && m_children.value(row) > 0) {
            menu.addAction(tr("Open"), this, [this, row] { openNode(row); });
            menu.addSeparator();
        }
    }
    if (!m_nodePath.isEmpty()) {
        menu.addAction(tr("Back to the Parent Node"), this, [this] {
            m_nodePath.removeLast();
            rebuild();
        });
        menu.addSeparator();
    }
    QMenu* create = newMenu(&menu);
    menu.addActions(create->actions());
    menu.exec(m_grid->viewport()->mapToGlobal(at));
}

bool ContentBrowserPanel::eventFilter(QObject* watched, QEvent* event)
{
    if (watched == m_grid) {
        // Space opens Quick Look here rather than playing the animation, as in Finder.
        if (event->type() == QEvent::ShortcutOverride || event->type() == QEvent::KeyPress) {
            auto* key = static_cast<QKeyEvent*>(event);
            if (key->key() == Qt::Key_Space && key->modifiers() == Qt::NoModifier) {
                event->accept();
                if (event->type() == QEvent::KeyPress && !key->isAutoRepeat())
                    toggleQuickLook();
                return true;
            }
        }
        return QWidget::eventFilter(watched, event);
    }
    if (watched != m_grid->viewport())
        return QWidget::eventFilter(watched, event);
    const auto accepts = [this](const QMimeData* data) {
        const auto object = objectdrag::decode(data);
        return !objectdrag::imageFiles(data).isEmpty()
            || (object && object->document != m_controller.documentId() && objectdrag::usable(m_controller, *object));
    };
    switch (event->type()) {
    case QEvent::DragEnter:
    case QEvent::DragMove: {
        auto* drag = static_cast<QDragMoveEvent*>(event);
        if (accepts(drag->mimeData())) {
            drag->setDropAction(Qt::CopyAction);
            drag->accept();
        } else {
            drag->ignore();
        }
        return true;
    }
    case QEvent::Drop: {
        auto* drop = static_cast<QDropEvent*>(event);
        if (!accepts(drop->mimeData()))
            return true;
        drop->setDropAction(Qt::CopyAction);
        drop->accept();
        const QStringList files = objectdrag::imageFiles(drop->mimeData());
        const auto object = objectdrag::decode(drop->mimeData());
        // After the drop returns, as one undo step.
        QTimer::singleShot(0, this, [this, files, object] {
            if (!files.isEmpty()) {
                m_controller.beginInteraction(tr("Add Images"));
                const QList<quint64> made = objectdrag::addTextures(m_controller, files);
                m_controller.endInteraction();
                if (!made.isEmpty())
                    emit assetChosen(QStringLiteral("Texture"), made.last());
            } else if (object) {
                objectdrag::land(m_controller, *object, tr("Copy In"), [this, table = object->table](quint64 row) {
                    emit assetChosen(table, row);
                });
            }
        });
        return true;
    }
    default:
        return QWidget::eventFilter(watched, event);
    }
}

std::pair<QString, quint64> ContentBrowserPanel::currentAsset() const
{
    static const QStringList copyable{QStringLiteral("Image"),  QStringLiteral("Texture"), QStringLiteral("Sampler"),
                                      QStringLiteral("Material"), QStringLiteral("Mesh"),  QStringLiteral("Camera"),
                                      QStringLiteral("Light")};
    const QListWidgetItem* item = m_grid->currentItem();
    if (!item || !item->isSelected())
        return {};
    const QString table = item->data(TableRole).toString();
    if (!copyable.contains(table))
        return {};
    return {table, item->data(RowRole).value<quint64>()};
}

void ContentBrowserPanel::showEvent(QShowEvent* event)
{
    QWidget::showEvent(event);
    rebuild();
}
