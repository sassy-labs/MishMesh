#include "InspectorView.hpp"

#include "PreviewCache.hpp"

#include "ContentBrowserPanel.hpp"
#include "DocumentController.hpp"
#include "InspectorStyle.hpp"

#include <QCheckBox>
#include <QColorDialog>
#include <QAbstractItemView>
#include <QComboBox>
#include <QDoubleSpinBox>
#include <QFile>
#include <QFileDialog>
#include <QFileInfo>
#include <QJsonArray>
#include <QFormLayout>
#include <QDragEnterEvent>
#include <QFrame>
#include <QPainter>
#include <QHBoxLayout>
#include <QJsonDocument>
#include <QLabel>
#include <QLineEdit>
#include <QLocale>
#include <QMenu>
#include <QMessageBox>
#include <QRegularExpression>
#include <QPushButton>
#include <QSignalBlocker>
#include <QSlider>
#include <QTimer>
#include <QToolButton>
#include <QVBoxLayout>

#include <algorithm>
#include <cmath>
#include <numbers>

namespace {

constexpr int InteractionIdleMs = 400;

QString key(const QString& table, quint64 row, const QString& column)
{
    return table + QLatin1Char('/') + QString::number(row) + QLatin1Char('/') + column;
}

// The value at `path` within `value`.
QJsonValue at(QJsonValue value, const QStringList& path)
{
    for (const QString& step : path)
        value = value.toObject().value(step);
    return value;
}

// `value` with the value at `path` replaced.
QJsonValue with(const QJsonValue& value, const QStringList& path, const QJsonValue& leaf)
{
    if (path.isEmpty())
        return leaf;
    QJsonObject object = value.toObject();
    object[path.first()] = with(object.value(path.first()), path.mid(1), leaf);
    return object;
}

// A menu of rows that lists them afresh whenever it opens, so it never offers stale ones.
class RowMenu final : public QComboBox
{
public:
    using QComboBox::QComboBox;
    std::function<void()> refill;

    void showPopup() override
    {
        if (refill)
            refill();
        QComboBox::showPopup();
    }
};

// A reference editor that takes objects of its table dropped on it (from the content browser),
// outlined while one is dragged over it.
class DropTarget final : public QWidget
{
public:
    DropTarget(DocumentController& controller, const QString& table, QWidget* parent)
        : QWidget(parent)
        , m_controller(controller)
        , m_table(table)
    {
        setAcceptDrops(true);
    }
    std::function<void(quint64)> drop;

protected:
    void dragEnterEvent(QDragEnterEvent* event) override
    {
        const auto object = objectdrag::decode(event->mimeData());
        if (!drop || !object || object->table != m_table || !objectdrag::usable(m_controller, *object))
            return;
        event->acceptProposedAction();
        m_over = true;
        update();
    }
    void dragLeaveEvent(QDragLeaveEvent*) override
    {
        m_over = false;
        update();
    }
    void dropEvent(QDropEvent* event) override
    {
        m_over = false;
        update();
        if (const auto object = objectdrag::decode(event->mimeData()); drop && object && object->table == m_table) {
            event->acceptProposedAction();
            // After the drop returns: choosing rebuilds the inspector, which deletes this. An
            // object of another document is copied in first.
            QTimer::singleShot(0, this, [this, dragged = *object] {
                const auto choose = drop;
                objectdrag::land(m_controller, dragged, tr("Drop"), choose);
            });
        }
    }
    void paintEvent(QPaintEvent*) override
    {
        if (!m_over)
            return;
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing);
        painter.setPen(QPen(palette().color(QPalette::Highlight), 2));
        painter.drawRoundedRect(QRectF(rect()).adjusted(1, 1, -1, -1), 5, 5);
    }

private:
    DocumentController& m_controller;
    QString m_table;
    bool m_over = false;
};

// What a value is made of, without its numbers: which fields a structured value has and which
// are unset. The editors depend on it (a texture slot with a texture shows its fields).
QString shape(const QJsonValue& value)
{
    if (value.isNull())
        return QStringLiteral("-");
    if (!value.isObject())
        return QStringLiteral("v");
    const QJsonObject object = value.toObject();
    if (object.contains(QStringLiteral("$table")))
        return QStringLiteral("@");
    QString text = QStringLiteral("{");
    for (auto it = object.begin(); it != object.end(); ++it)
        text += it.key() + QLatin1Char('=') + shape(it.value()) + QLatin1Char(';');
    return text + QLatin1Char('}');
}

// How the core says a value is shown (ADR-0020): "color" (linear, shown as an sRGB swatch),
// "angle" (radians, shown in degrees), "index" (a whole number from 0) or "optional" (a number
// that can be unset), by the value's path
// within its field ("" for the field itself).
QString hintAt(const QJsonObject& field, const QStringList& path)
{
    return field[QStringLiteral("hints")].toObject()[path.join(QLatin1Char('.'))].toString();
}

// The values a field within a structured value can take (a projection's type), by its path.
QJsonArray choicesAt(const QJsonObject& field, const QStringList& path)
{
    return field[QStringLiteral("choices")].toObject()[path.join(QLatin1Char('.'))].toArray();
}

double toSrgb(double linear)
{
    return linear <= 0.0031308 ? linear * 12.92 : 1.055 * std::pow(linear, 1 / 2.4) - 0.055;
}

double toLinear(double srgb)
{
    return srgb <= 0.04045 ? srgb / 12.92 : std::pow((srgb + 0.055) / 1.055, 2.4);
}

QString words(const QString& name)
{
    QString text = name;
    text.replace(QLatin1Char('_'), QLatin1Char(' '));
    if (!text.isEmpty())
        text[0] = text[0].toUpper();
    return text;
}

// An enum option's name as words: `CubicSpline` as "Cubic Spline", `DataUri` as "Data URI".
// Choices a table defines as text (ADR-0015) show as they are.
QString optionText(const QString& name)
{
    if (name.isEmpty() || !name[0].isUpper() || name.contains(QLatin1Char(' ')))
        return name;
    QString text;
    for (int i = 0; i < name.size(); ++i) {
        if (i > 0 && name[i].isUpper() && name[i - 1].isLower())
            text += QLatin1Char(' ');
        text += name[i];
    }
    text.replace(QStringLiteral("Uri"), QStringLiteral("URI"));
    return text;
}

QDoubleSpinBox* spinBox(QWidget* parent, bool angle)
{
    auto* box = new QDoubleSpinBox(parent);
    box->setRange(-1e7, 1e7);
    box->setDecimals(angle ? 1 : 3);
    box->setSingleStep(angle ? 1.0 : 0.05);
    box->setKeyboardTracking(false);
    // Fields, not steppers: values are typed or stepped with the arrow keys and the scroll wheel.
    box->setButtonSymbols(QAbstractSpinBox::NoButtons);
    box->setAlignment(Qt::AlignRight);
    // Narrow panels: the boxes share the width rather than ask for room for seven digits.
    box->setMinimumWidth(28);
    box->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Fixed);
    if (angle)
        box->setSuffix(QStringLiteral("°"));
    return box;
}

} // namespace

InspectorView::InspectorView(DocumentController& controller, PreviewCache* previews, QWidget* parent)
    : QWidget(parent)
    , m_controller(controller)
    , m_previews(previews)
    , m_layout(new QVBoxLayout(this))
    , m_interactionTimer(new QTimer(this))
{
    m_layout->setContentsMargins(0, 0, 0, 0);
    m_interactionTimer->setSingleShot(true);
    m_interactionTimer->setInterval(InteractionIdleMs);
    connect(m_interactionTimer, &QTimer::timeout, this, &InspectorView::finishInteraction);
}

void InspectorView::inspect(const QString& table, quint64 row, bool withSelf, bool selfOnly)
{
    if (table != m_table || row != m_row || withSelf != m_withSelf || selfOnly != m_selfOnly)
        m_structure.clear();
    m_table = table;
    m_row = row;
    m_withSelf = withSelf;
    m_selfOnly = selfOnly;
    refresh();
}

void InspectorView::clear()
{
    m_table.clear();
    m_row = 0;
    m_structure.clear();
    rebuild({});
}

void InspectorView::refresh()
{
    if (m_table.isEmpty()) {
        rebuild({});
        return;
    }
    const QString json = mishmesh::toQString(m_controller.document().inspect(
        rust::Str(m_table.toStdString()), m_row));
    QJsonArray sections;
    for (const QJsonValue& section : QJsonDocument::fromJson(json.toUtf8()).array()) {
        // The document's extensions go with the asset's own fields.
        if (m_selfOnly && section[QStringLiteral("kind")].toString() != QLatin1String("self")
            && section[QStringLiteral("kind")].toString() != QLatin1String("extensions"))
            continue;
        if (m_withSelf || section[QStringLiteral("kind")].toString() != QLatin1String("self"))
            sections.append(section);
        else
            sections.append(QJsonObject{{"kind", "self"},
                                        {"table", section[QStringLiteral("table")]},
                                        {"row", section[QStringLiteral("row")]},
                                        {"addable", section[QStringLiteral("addable")]},
                                        {"hidden", true}});
    }
    // The same sections, fields and users: update the editors in place (keeping focus).
    QString structure;
    for (const QJsonValue& section : sections) {
        structure += section[QStringLiteral("table")].toString() + QLatin1Char(':')
            + QString::number(section[QStringLiteral("row")].toInteger()) + QLatin1Char(':')
            + QString::number(section[QStringLiteral("users")].toInt()) + QLatin1Char('|');
        for (const QJsonValue& field : section[QStringLiteral("fields")].toArray())
            structure += field[QStringLiteral("column")].toString() + shape(field[QStringLiteral("value")])
                + QLatin1Char(',');
        structure += QString::number(section[QStringLiteral("addable")].toArray().size());
        // The variants section has no fields of its own: any change to it rebuilds.
        if (section[QStringLiteral("kind")].toString() == QLatin1String("variants")
            || section[QStringLiteral("kind")].toString() == QLatin1String("extensions"))
            structure += QString::fromUtf8(QJsonDocument(section.toObject()).toJson(QJsonDocument::Compact));
        // Nor has the morph targets', but weights change while a slider drags: those don't.
        if (section[QStringLiteral("kind")].toString() == QLatin1String("morphs")) {
            QJsonObject shape = section.toObject();
            QJsonArray targets;
            for (const QJsonValue& target : shape[QStringLiteral("targets")].toArray()) {
                QJsonObject t = target.toObject();
                t.remove(QStringLiteral("weight"));
                targets.append(t);
            }
            shape[QStringLiteral("targets")] = targets;
            structure += QString::fromUtf8(QJsonDocument(shape).toJson(QJsonDocument::Compact));
        }
    }
    if (structure == m_structure && m_content) {
        for (const QJsonValue& section : sections) {
            const QString table = section[QStringLiteral("table")].toString();
            const quint64 row = quint64(section[QStringLiteral("row")].toInteger());
            for (const QJsonValue& field : section[QStringLiteral("fields")].toArray()) {
                const QString columnKey = key(table, row, field[QStringLiteral("column")].toString());
                m_values[columnKey] = field[QStringLiteral("value")];
                inspectorstyle::markAnimation(m_marked.value(columnKey), field[QStringLiteral("animation")].toString());
            }
        }
        for (const auto& [column, update] : m_updaters)
            update(m_values[column]);
        return;
    }
    m_structure = structure;
    rebuild(sections);
}

void InspectorView::rebuild(const QJsonArray& sections)
{
    // Edits rebuild the inspector from inside an editor's own signal (choosing a texture for an
    // empty slot changes the field's shape), so the old editors go once that signal has returned.
    if (m_content) {
        m_layout->removeWidget(m_content);
        m_content->hide();
        m_content->deleteLater();
    }
    m_content = new QWidget(this);
    m_updaters.clear();
    m_values.clear();
    m_marked.clear();
    auto* layout = new QVBoxLayout(m_content);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);
    QJsonArray addable;
    quint64 owner = 0;
    for (const QJsonValue& section : sections) {
        layout->addWidget(this->section(section.toObject()));
        if (section[QStringLiteral("kind")].toString() == QLatin1String("self")) {
            addable = section[QStringLiteral("addable")].toArray();
            owner = quint64(section[QStringLiteral("row")].toInteger());
        }
    }
    // Unity-style: what can be added to the object, at the bottom.
    if (!addable.isEmpty()) {
        auto* add = new QPushButton(tr("Add Component"), m_content);
        add->setIcon(inspectorstyle::symbol(QStringLiteral("plus")));
        auto* menu = new QMenu(add);
        for (const QJsonValue& entry : addable) {
            const QString addTable = entry[QStringLiteral("table")].toString();
            // A new object (a node's camera or light), or a row attached to this one.
            if (entry.toObject().contains(QStringLiteral("new"))) {
                QJsonObject args = entry[QStringLiteral("new")].toObject();
                args[QStringLiteral("table")] = addTable;
                menu->addAction(tr("New %1").arg(entry[QStringLiteral("label")].toString()), this, [this, args] {
                    finishInteraction();
                    m_controller.run(QStringLiteral("object.new"), args);
                });
                continue;
            }
            menu->addAction(entry[QStringLiteral("label")].toString(), this, [this, addTable, owner] {
                finishInteraction();
                m_controller.run(QStringLiteral("object.add_component"),
                                 {{"table", addTable}, {"owner", QString::number(owner)}});
            });
        }
        add->setMenu(menu);
        auto* rule = new QFrame(m_content);
        rule->setFrameShape(QFrame::HLine);
        rule->setFrameShadow(QFrame::Plain);
        rule->setForegroundRole(QPalette::Mid);
        rule->setFixedHeight(1);
        layout->addWidget(rule);
        layout->addSpacing(10);
        layout->addWidget(add, 0, Qt::AlignHCenter);
    }
    inspectorstyle::compact(m_content);
    m_layout->addWidget(m_content);
}

QWidget* InspectorView::section(const QJsonObject& section)
{
    using namespace inspectorstyle;
    const QString table = section[QStringLiteral("table")].toString();
    const quint64 row = quint64(section[QStringLiteral("row")].toInteger());
    const QString kind = section[QStringLiteral("kind")].toString();
    // Rows attached to a component (a mesh's primitives) sit indented under it.
    const bool nested = section.contains(QStringLiteral("parent"));
    const int indent = Margin + (nested ? NestedIndent : 0);
    auto* box = new QWidget(m_content);
    auto* layout = new QVBoxLayout(box);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);
    if (section[QStringLiteral("hidden")].toBool())
        return box;

    // A hairline between top-level sections.
    if (!nested && kind != QLatin1String("self")) {
        auto* rule = new QFrame(box);
        rule->setFrameShape(QFrame::HLine);
        rule->setFrameShadow(QFrame::Plain);
        rule->setForegroundRole(QPalette::Mid);
        rule->setFixedHeight(1);
        layout->addWidget(rule);
    }

    // Header: a disclosure chevron with the title, then whether it's shared and its actions.
    auto* header = new QWidget(box);
    auto* headerLayout = new QHBoxLayout(header);
    headerLayout->setContentsMargins(indent - 4, 8, Margin - 4, 4);
    headerLayout->setSpacing(4);
    const QString collapseKey = nested ? table + QStringLiteral("/nested") : table;
    auto* arrow = new QToolButton(header);
    arrow->setCheckable(true);
    arrow->setChecked(!m_collapsed[collapseKey]);
    arrow->setToolButtonStyle(Qt::ToolButtonTextBesideIcon);
    arrow->setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Preferred);
    arrow->setAutoRaise(true);
    arrow->setIconSize(QSize(10, 10));
    arrow->setStyleSheet(QStringLiteral("QToolButton { border: none; background: transparent; text-align: left; padding: 0; }"));
    const QIcon open = symbol(QStringLiteral("chevron.down"));
    const QIcon closed = symbol(QStringLiteral("chevron.right"));
    const auto showOpen = [arrow, open, closed](bool isOpen) {
        if (open.isNull())
            arrow->setArrowType(isOpen ? Qt::DownArrow : Qt::RightArrow);
        else
            arrow->setIcon(isOpen ? open : closed);
    };
    showOpen(arrow->isChecked());
    arrow->setText(section[QStringLiteral("title")].toString());
    QFont title = arrow->font();
    title.setWeight(nested ? QFont::Medium : QFont::DemiBold);
    arrow->setFont(title);
    headerLayout->addWidget(arrow, 1);

    const auto iconButton = [header](const QString& icon, const QString& fallback, const QString& tip) {
        auto* button = new QToolButton(header);
        flat(button);
        button->setIconSize(QSize(13, 13));
        if (const QIcon i = symbol(icon); !i.isNull())
            button->setIcon(i);
        else
            button->setText(fallback);
        button->setToolTip(tip);
        return button;
    };
    const int users = section[QStringLiteral("users")].toInt();
    if (users > 1) {
        auto* shared = new QLabel(tr("%1 users").arg(users), header);
        shared->setForegroundRole(QPalette::PlaceholderText);
        shared->setToolTip(tr("Shared: changes here affect every object that uses it"));
        headerLayout->addWidget(shared);
        if (section.contains(QStringLiteral("user"))) {
            auto* single = iconButton(QStringLiteral("doc.on.doc"), tr("Make Single User"),
                                      tr("Make Single User: give this object its own copy"));
            const QJsonObject user = section[QStringLiteral("user")].toObject();
            connect(single, &QToolButton::clicked, this, [this, table, row, user] {
                finishInteraction();
                m_controller.run(QStringLiteral("object.make_single_user"),
                                 {{"table", table},
                                  {"row", QString::number(row)},
                                  {"user", QJsonObject{{"table", user[QStringLiteral("table")]},
                                                       {"row", QString::number(user[QStringLiteral("row")].toInteger())},
                                                       {"column", user[QStringLiteral("column")]}}}});
            });
            headerLayout->addWidget(single);
        }
    }
    // Removing: an attached row is deleted; a component the object uses (its mesh, camera,
    // skin) is let go of, and a linked one (a node's light) loses its link. The object itself
    // stays in the file.
    std::function<void()> remove;
    if (kind == QLatin1String("attached") && !nested) {
        remove = [this, table, row] {
            m_controller.run(QStringLiteral("object.remove_component"),
                             {{"table", table}, {"row", QString::number(row)}});
        };
    } else if (section.contains(QStringLiteral("link"))) {
        const QJsonObject link = section[QStringLiteral("link")].toObject();
        remove = [this, link] {
            m_controller.run(QStringLiteral("object.remove_component"),
                             {{"table", link[QStringLiteral("table")]},
                              {"row", QString::number(link[QStringLiteral("row")].toInteger())}});
        };
    } else if (kind == QLatin1String("component") && section.contains(QStringLiteral("user"))) {
        const QJsonObject user = section[QStringLiteral("user")].toObject();
        remove = [this, user] {
            m_controller.run(QStringLiteral("table.set"),
                             {{"table", user[QStringLiteral("table")]},
                              {"row", QString::number(user[QStringLiteral("row")].toInteger())},
                              {"column", user[QStringLiteral("column")]},
                              {"value", QJsonValue()}});
        };
    }
    if (remove) {
        auto* button = iconButton(QStringLiteral("minus.circle"), QStringLiteral("✕"), tr("Remove"));
        connect(button, &QToolButton::clicked, this, [this, remove] {
            finishInteraction();
            remove();
        });
        headerLayout->addWidget(button);
    }
    layout->addWidget(header);

    if (kind == QLatin1String("variants") || kind == QLatin1String("morphs") || kind == QLatin1String("extensions")) {
        QWidget* body = kind == QLatin1String("morphs")       ? morphs(section, indent, box)
                        : kind == QLatin1String("extensions") ? extensions(section, indent, box)
                                                              : variants(section, indent, box);
        const QString variantsKey = collapseKey + QLatin1Char('/') + kind;
        arrow->setChecked(!m_collapsed[variantsKey]);
        showOpen(arrow->isChecked());
        body->setVisible(arrow->isChecked());
        connect(arrow, &QToolButton::toggled, this, [this, showOpen, body, variantsKey](bool isOpen) {
            showOpen(isOpen);
            body->setVisible(isOpen);
            m_collapsed[variantsKey] = !isOpen;
        });
        layout->addWidget(body);
        return box;
    }

    auto* body = new QWidget(box);
    auto* fields = form(body);
    fields->setContentsMargins(indent, 2, Margin, 10);
    for (const QJsonValue& value : section[QStringLiteral("fields")].toArray()) {
        const QJsonObject field = value.toObject();
        const QString column = field[QStringLiteral("column")].toString();
        m_values[key(table, row, column)] = field[QStringLiteral("value")];
        const QJsonValue fieldValue = field[QStringLiteral("value")];
        const bool editable = field[QStringLiteral("editable")].toBool();
        // A structured value (a camera's projection) lays its fields out with the others; a
        // reference, bulk data or a texture slot is one field.
        QList<std::pair<QString, QWidget*>> rows;
        const QJsonObject structured = fieldValue.toObject();
        if (fieldValue.isObject() && !structured.contains(QStringLiteral("$table"))
            && !structured.contains(QStringLiteral("$data")) && !field[QStringLiteral("texture_slot")].toBool()) {
            for (auto it = structured.begin(); it != structured.end(); ++it) {
                if (it.key() == QLatin1String("extras") || it.key() == QLatin1String("extensions"))
                    continue;
                rows.append({words(it.key()),
                             editor(section, field, {it.key()}, it.key(), it.value(), editable, body)});
            }
        } else {
            rows.append({field[QStringLiteral("label")].toString(),
                         editor(section, field, {}, column, fieldValue, editable, body)});
        }
        // Animated by the active animation: outlined, as Blender colours its fields.
        m_marked[key(table, row, column)] = rows.first().second;
        for (const auto& [text, widget] : rows) {
            inspectorstyle::markAnimation(widget, field[QStringLiteral("animation")].toString());
            addField(fields, text, widget);
            // Animatable through an animation pointer: Insert Keyframe on its label's context menu.
            if (const QJsonArray pointers = field[QStringLiteral("pointers")].toArray(); !pointers.isEmpty()) {
                if (QWidget* label = fields->labelForField(widget)) {
                    label->setContextMenuPolicy(Qt::CustomContextMenu);
                    label->setToolTip(tr("Right-click to insert a keyframe"));
                    connect(label, &QWidget::customContextMenuRequested, this, [this, label, pointers](const QPoint& at) {
                        QMenu menu(label);
                        const auto add = [this](QMenu* into, const QString& text, const QJsonObject& pointer) {
                            into->addAction(text, this, [this, pointer] {
                                finishInteraction();
                                m_controller.run(QStringLiteral("anim.add_track"),
                                                 {{"table", pointer[QStringLiteral("table")]},
                                                  {"row", QString::number(pointer[QStringLiteral("row")].toInteger())},
                                                  {"property", pointer[QStringLiteral("property")]}});
                            });
                        };
                        if (pointers.size() == 1) {
                            add(&menu, tr("Insert Keyframe"), pointers.first().toObject());
                        } else {
                            QMenu* sub = menu.addMenu(tr("Insert Keyframe"));
                            for (const QJsonValue& pointer : pointers)
                                add(sub, pointer[QStringLiteral("label")].toString(), pointer.toObject());
                        }
                        menu.exec(label->mapToGlobal(at));
                    });
                }
            }
        }
    }
    body->setVisible(arrow->isChecked());
    connect(arrow, &QToolButton::toggled, this, [this, showOpen, body, collapseKey](bool isOpen) {
        showOpen(isOpen);
        body->setVisible(isOpen);
        m_collapsed[collapseKey] = !isOpen;
    });
    layout->addWidget(body);
    return box;
}

QWidget* InspectorView::editor(const QJsonObject& section, const QJsonObject& field,
                               const QStringList& path, const QString& name,
                               const QJsonValue& value, bool editable, QWidget* parent)
{
    const QString table = section[QStringLiteral("table")].toString();
    const quint64 row = quint64(section[QStringLiteral("row")].toInteger());
    const QString column = field[QStringLiteral("column")].toString();
    const QString columnKey = key(table, row, column);
    auto update = [this, columnKey, path](std::function<void(const QJsonValue&)> apply) {
        m_updaters.emplace_back(columnKey, [path, apply](const QJsonValue& v) { apply(at(v, path)); });
    };
    const QString hint = hintAt(field, path);
    const bool angle = hint == QLatin1String("angle") && value.isDouble();

    // A reference that can be chosen: a menu of its table's rows.
    const bool reference = value.isObject() && value.toObject().contains(QStringLiteral("$table"));
    const QString target = reference ? value[QStringLiteral("$table")].toString()
                                     : (path.isEmpty() ? field[QStringLiteral("references")].toString() : QString());
    // New objects can be made for the field's reference, or for a texture slot's texture.
    const bool textureSlot = field[QStringLiteral("texture_slot")].toBool();
    const bool creatable = field[QStringLiteral("creatable")].toBool() && (path.isEmpty() || textureSlot);
    if (editable && !target.isEmpty() && (reference || value.isNull())) {
        const bool nullable = path.isEmpty() && field[QStringLiteral("nullable")].toBool();
        std::function<void()> create;
        if (creatable)
            create = [this, target, table, row, column, path] { newObject(target, table, row, column, path); };
        return picker(target, nullable, value, editable,
                      [this, table, row, column, path](const QJsonValue& chosen) {
                          setValue(table, row, column, path, chosen, false);
                      },
                      create, update, parent);
    }
    // A texture slot without a texture: choose one, which the slot then holds with UV set 0.
    if (editable && path.isEmpty() && textureSlot && value.isNull()) {
        return picker(QStringLiteral("Texture"), true, value, editable,
                      [this, table, row, column](const QJsonValue& chosen) {
                          setValue(table, row, column, {},
                                   chosen.isNull() ? QJsonValue() : QJsonValue(QJsonObject{{"texture", chosen}}), false);
                      },
                      [this, table, row, column] {
                          newObject(QStringLiteral("Texture"), table, row, column, {QStringLiteral("texture")});
                      },
                      update, parent);
    }
    // A reference: the object's table and a link to show it.
    if (reference) {
        const QString target = value[QStringLiteral("$table")].toString();
        const quint64 id = quint64(value[QStringLiteral("$id")].toInteger());
        auto* link = new QPushButton(words(target) + QStringLiteral(" →"), parent);
        link->setFlat(true);
        link->setStyleSheet(QStringLiteral("text-align: left"));
        connect(link, &QPushButton::clicked, this,
                [this, target, id] { emit inspectRequested(target, id); });
        return link;
    }
    // Bulk data (accessor values, images): a summary.
    if (value.isObject() && value.toObject().contains(QStringLiteral("$data"))) {
        // An accessor reads as its element type and count ("VEC3 F32 × 66,951"); anything else
        // lists its fields.
        const QJsonObject data = value.toObject();
        QString text;
        if (data.contains(QStringLiteral("count")) && data.contains(QStringLiteral("type"))) {
            text = QStringLiteral("%1 %2%3 × %4")
                       .arg(data[QStringLiteral("type")].toString(), data[QStringLiteral("component")].toString(),
                            data[QStringLiteral("normalized")].toBool() ? tr(" normalized") : QString(),
                            QLocale().toString(data[QStringLiteral("count")].toInteger()));
        } else {
            QStringList parts;
            for (auto it = data.begin(); it != data.end(); ++it) {
                if (it.key() != QLatin1String("$data") && !it.value().isObject() && !it.value().isArray())
                    parts << it.key() + QStringLiteral(" ") + it.value().toVariant().toString();
            }
            text = data.value(QStringLiteral("$data")).toString()
                + (parts.isEmpty() ? QString() : QStringLiteral(": ") + parts.join(QStringLiteral(", ")));
        }
        auto* label = new QLabel(text, parent);
        label->setWordWrap(true);
        // An accessor's values save to a file (ADR-0048): CSV to read, or binary as glTF holds it.
        if (data.value(QStringLiteral("$data")).toString() == QLatin1String("accessor")) {
            QJsonObject at{{"table", table}, {"row", QString::number(row)}, {"column", column}};
            if (column == QLatin1String("attributes") || column == QLatin1String("targets"))
                at[QStringLiteral("name")] = name;
            if (column == QLatin1String("targets") && !path.isEmpty())
                at[QStringLiteral("target")] = path.first();
            const QString title = column == QLatin1String("attributes") ? name : words(column);
            label->setContextMenuPolicy(Qt::CustomContextMenu);
            label->setToolTip(tr("Right-click to save the values to a file"));
            connect(label, &QWidget::customContextMenuRequested, this, [this, label, at, title](const QPoint& pos) {
                QMenu menu(label);
                menu.addAction(tr("Save Data…"), this, [this, at, title] { saveAccessor(at, title); });
                menu.exec(label->mapToGlobal(pos));
            });
        }
        return label;
    }
    // A structured value (a texture reference, a camera's projection): its fields, nested.
    if (value.isObject()) {
        auto* group = new QWidget(parent);
        auto* form = inspectorstyle::form(group, true);
        const QJsonObject object = value.toObject();
        const bool textureSlot = path.isEmpty() && field[QStringLiteral("texture_slot")].toBool();
        // A texture slot: its texture with a menu of the rest (transform, removing it), its UV set,
        // and its transform (KHR_texture_transform) once added.
        if (textureSlot) {
            QWidget* texture = editor(section, field, {QStringLiteral("texture")}, QStringLiteral("texture"),
                                      object.value(QStringLiteral("texture")), editable, group);
            if (auto* pickerRow = qobject_cast<QHBoxLayout*>(texture->layout()); pickerRow && editable) {
                auto* more = new QToolButton(texture);
                inspectorstyle::flat(more);
                more->setIconSize(QSize(14, 14));
                more->setPopupMode(QToolButton::InstantPopup);
                more->setStyleSheet(more->styleSheet() + QStringLiteral(" QToolButton::menu-indicator { image: none; }"));
                if (const QIcon icon = inspectorstyle::symbol(QStringLiteral("ellipsis.circle")); !icon.isNull())
                    more->setIcon(icon);
                else
                    more->setText(QStringLiteral("…"));
                more->setToolTip(tr("More"));
                auto* menu = new QMenu(more);
                const QStringList transform{QStringLiteral("transform")};
                if (object.value(QStringLiteral("transform")).isNull())
                    menu->addAction(tr("Add Transform"), this, [this, table, row, column, transform] {
                        setValue(table, row, column, transform, QJsonObject{}, false);
                    });
                else
                    menu->addAction(tr("Remove Transform"), this, [this, table, row, column, transform] {
                        setValue(table, row, column, transform, QJsonValue(), false);
                    });
                if (field[QStringLiteral("nullable")].toBool()) {
                    menu->addSeparator();
                    menu->addAction(tr("Remove Texture"), this, [this, table, row, column] {
                        setValue(table, row, column, {}, QJsonValue(), false);
                    });
                }
                more->setMenu(menu);
                pickerRow->addWidget(more);
            }
            inspectorstyle::addField(form, QString(), texture);
            QWidget* uv = editor(section, field, {QStringLiteral("tex_coord")}, QStringLiteral("tex_coord"),
                                 object.value(QStringLiteral("tex_coord")), editable, group);
            uv->setSizePolicy(QSizePolicy::Fixed, QSizePolicy::Fixed);
            uv->setFixedWidth(56);
            inspectorstyle::addField(form, tr("UV set"), uv);
            if (const QJsonValue transform = object.value(QStringLiteral("transform")); !transform.isNull())
                inspectorstyle::addField(form, tr("Transform"),
                                         editor(section, field, {QStringLiteral("transform")}, QStringLiteral("transform"),
                                                transform, editable, group));
            return group;
        }
        for (auto it = object.begin(); it != object.end(); ++it) {
            // Raw JSON (extras, unknown extensions) isn't edited here.
            if (it.key() == QLatin1String("extras") || it.key() == QLatin1String("extensions"))
                continue;
            if (it.key() == QLatin1String("type") && choicesAt(field, path + QStringList{it.key()}).isEmpty()) {
                inspectorstyle::addField(form, tr("Type"), new QLabel(it.value().toString(), group));
                continue;
            }
            inspectorstyle::addField(form, words(it.key()), editor(section, field, path + QStringList{it.key()}, it.key(),
                                                 it.value(), editable, group));
        }
        return group;
    }
    // An optional number: a checkbox to set or clear it, and its value.
    if ((field[QStringLiteral("optional")].toBool() && path.isEmpty()) || hint == QLatin1String("optional")) {
        auto* widget = new QWidget(parent);
        auto* layout = new QHBoxLayout(widget);
        layout->setContentsMargins(0, 0, 0, 0);
        auto* set = new QCheckBox(widget);
        // A camera's far plane unset is infinitely far.
        const bool far = name == QLatin1String("zfar");
        set->setToolTip(far ? tr("Unset: an infinite far plane") : tr("Unset means none"));
        auto* box = spinBox(widget, hint == QLatin1String("angle"));
        layout->addWidget(set);
        layout->addWidget(box, 1);
        auto show = [set, box](const QJsonValue& v) {
            const QSignalBlocker blockers[] = {QSignalBlocker(set), QSignalBlocker(box)};
            set->setChecked(!v.isNull());
            box->setEnabled(!v.isNull());
            if (!v.isNull())
                box->setValue(v.toDouble());
        };
        show(value);
        set->setEnabled(editable);
        connect(set, &QCheckBox::toggled, this, [this, box, table, row, column, path, far](bool on) {
            setValue(table, row, column, path,
                     on ? QJsonValue(box->value() > 0 ? box->value() : (far ? 100.0 : 1.0)) : QJsonValue(), false);
        });
        connect(box, &QDoubleSpinBox::valueChanged, this, [this, set, table, row, column, path](double v) {
            if (set->isChecked())
                setValue(table, row, column, path, v, true);
        });
        connect(box, &QDoubleSpinBox::editingFinished, this, &InspectorView::finishInteraction);
        update(show);
        return widget;
    }
    if (value.isBool()) {
        auto* box = new QCheckBox(parent);
        box->setChecked(value.toBool());
        box->setEnabled(editable);
        connect(box, &QCheckBox::toggled, this, [this, table, row, column, path](bool on) {
            setValue(table, row, column, path, on, false);
        });
        update([box](const QJsonValue& v) {
            const QSignalBlocker blocker(box);
            box->setChecked(v.toBool());
        });
        return box;
    }
    if (value.isDouble()) {
        auto* box = spinBox(parent, angle);
        // Indices (a texture reference's UV set) are whole numbers.
        if (hint == QLatin1String("index")) {
            box->setDecimals(0);
            box->setSingleStep(1);
            box->setMinimum(0);
        }
        box->setValue(angle ? value.toDouble() * 180 / std::numbers::pi : value.toDouble());
        box->setEnabled(editable);
        connect(box, &QDoubleSpinBox::valueChanged, this, [this, table, row, column, path, angle](double v) {
            setValue(table, row, column, path, angle ? v * std::numbers::pi / 180 : v, true);
        });
        connect(box, &QDoubleSpinBox::editingFinished, this, &InspectorView::finishInteraction);
        update([box, angle](const QJsonValue& v) {
            const QSignalBlocker blocker(box);
            box->setValue(angle ? v.toDouble() * 180 / std::numbers::pi : v.toDouble());
        });
        return box;
    }
    // Named values (a primitive's attributes, as [name, value] pairs): a row per name, shown read
    // only.
    if (value.isArray() && !value.toArray().isEmpty()
        && std::ranges::all_of(value.toArray(), [](const QJsonValue& item) {
               return item.isArray() && item.toArray().size() == 2 && item.toArray().first().isString();
           })) {
        auto* group = new QWidget(parent);
        auto* form = inspectorstyle::form(group, true);
        // A primitive's attributes can be removed from its mesh (ADR-0040), all but POSITION.
        const bool removable = editable && path.isEmpty() && table == QLatin1String("Primitive")
            && column == QLatin1String("attributes");
        for (const QJsonValue& item : value.toArray()) {
            const QJsonArray pair = item.toArray();
            const QString attribute = pair[0].toString();
            QWidget* shown = editor(section, field, path, attribute, pair[1], false, group);
            if (removable && attribute != QLatin1String("POSITION")) {
                auto* withButton = new QWidget(group);
                auto* rowLayout = new QHBoxLayout(withButton);
                rowLayout->setContentsMargins(0, 0, 0, 0);
                rowLayout->setSpacing(6);
                shown->setParent(withButton);
                rowLayout->addWidget(shown, 1);
                auto* remove = new QToolButton(withButton);
                inspectorstyle::flat(remove);
                remove->setIconSize(QSize(13, 13));
                if (const QIcon icon = inspectorstyle::symbol(QStringLiteral("minus.circle")); !icon.isNull())
                    remove->setIcon(icon);
                else
                    remove->setText(QStringLiteral("✕"));
                remove->setToolTip(tr("Remove %1 from every primitive of the mesh").arg(attribute));
                connect(remove, &QToolButton::clicked, this, [this, row, attribute] {
                    finishInteraction();
                    m_controller.run(QStringLiteral("mesh.remove_attribute"),
                                     {{"primitive", QString::number(row)}, {"name", attribute}});
                });
                rowLayout->addWidget(remove);
                shown = withButton;
            }
            inspectorstyle::addField(form, attribute, shown);
        }
        return group;
    }
    if (value.isArray() && !value.toArray().isEmpty() && value.toArray().size() <= 4
        && value.toArray().first().isDouble()) {
        auto* widget = new QWidget(parent);
        auto* layout = new QHBoxLayout(widget);
        layout->setContentsMargins(0, 0, 0, 0);
        const QJsonArray array = value.toArray();
        auto boxes = std::make_shared<std::vector<QDoubleSpinBox*>>();
        for (const QJsonValue& component : array) {
            auto* box = spinBox(widget, false);
            box->setValue(component.toDouble());
            box->setEnabled(editable);
            layout->addWidget(box);
            boxes->push_back(box);
        }
        auto collect = [boxes] {
            QJsonArray values;
            for (QDoubleSpinBox* box : *boxes)
                values.append(box->value());
            return values;
        };
        for (QDoubleSpinBox* box : *boxes) {
            connect(box, &QDoubleSpinBox::valueChanged, this, [this, table, row, column, path, collect] {
                setValue(table, row, column, path, collect(), true);
            });
            connect(box, &QDoubleSpinBox::editingFinished, this, &InspectorView::finishInteraction);
        }
        QPushButton* swatch = nullptr;
        if (hint == QLatin1String("color") && array.size() >= 3) {
            swatch = new QPushButton(widget);
            swatch->setFixedWidth(24);
            swatch->setEnabled(editable);
            layout->insertWidget(0, swatch);
            connect(swatch, &QPushButton::clicked, this, [this, table, row, column, path, boxes] {
                const auto& b = *boxes;
                const QColor initial = QColor::fromRgbF(float(toSrgb(b[0]->value())), float(toSrgb(b[1]->value())),
                                                        float(toSrgb(b[2]->value())));
                const QColor color = QColorDialog::getColor(initial, this, tr("Colour"));
                if (!color.isValid())
                    return;
                QJsonArray values{toLinear(color.redF()), toLinear(color.greenF()), toLinear(color.blueF())};
                for (size_t i = 3; i < b.size(); ++i)
                    values.append(b[i]->value());
                setValue(table, row, column, path, values, false);
            });
        }
        auto showSwatch = [swatch](const QJsonArray& values) {
            if (!swatch)
                return;
            const QColor shown = QColor::fromRgbF(float(toSrgb(values[0].toDouble())), float(toSrgb(values[1].toDouble())),
                                                  float(toSrgb(values[2].toDouble())));
            swatch->setStyleSheet(QStringLiteral("background-color: %1").arg(shown.name()));
        };
        showSwatch(array);
        update([boxes, showSwatch](const QJsonValue& v) {
            const QJsonArray values = v.toArray();
            for (size_t i = 0; i < boxes->size() && i < size_t(values.size()); ++i) {
                const QSignalBlocker blocker((*boxes)[i]);
                (*boxes)[i]->setValue(values[qsizetype(i)].toDouble());
            }
            showSwatch(values);
        });
        return widget;
    }
    if (const QJsonArray options = path.isEmpty() ? field[QStringLiteral("options")].toArray() : choicesAt(field, path);
        value.isString() && !options.isEmpty()) {
        auto* box = new QComboBox(parent);
        // Shown as words (`DataUri` as "Data URI"), set by the option's own name.
        for (const QJsonValue& option : options)
            box->addItem(optionText(option.toString()), option.toString());
        box->setCurrentIndex(box->findData(value.toString()));
        box->setEnabled(editable);
        connect(box, &QComboBox::activated, this, [this, box, table, row, column, path] {
            setValue(table, row, column, path, box->currentData().toString(), false);
        });
        update([box](const QJsonValue& v) {
            const QSignalBlocker blocker(box);
            box->setCurrentIndex(box->findData(v.toString()));
        });
        return box;
    }
    // Optional text can be typed in when unset, and emptying it unsets it.
    const bool optionalText = path.isEmpty() && field[QStringLiteral("text")].toBool();
    if (value.isString() || (value.isNull() && (name == QLatin1String("name") || optionalText))) {
        auto* edit = new QLineEdit(value.toString(), parent);
        edit->setEnabled(editable);
        if (optionalText && name != QLatin1String("name"))
            edit->setPlaceholderText(tr("none"));
        connect(edit, &QLineEdit::editingFinished, this, [this, edit, table, row, column, path, optionalText, name] {
            if (!edit->isModified())
                return;
            edit->setModified(false);
            const QString text = edit->text().trimmed();
            setValue(table, row, column, path,
                     text.isEmpty() && optionalText && name != QLatin1String("name") ? QJsonValue() : QJsonValue(edit->text()),
                     false);
        });
        // A long value shows from its start, not scrolled to the cursor at its end.
        edit->setCursorPosition(0);
        update([edit](const QJsonValue& v) {
            if (!edit->hasFocus()) {
                edit->setText(v.toString());
                edit->setCursorPosition(0);
            }
        });
        return edit;
    }
    // Unset optional values and anything else: shown, not edited here.
    const auto isNone = [](const QJsonValue& v) { return v.isNull() || (v.isArray() && v.toArray().isEmpty()); };
    auto* label = new QLabel(isNone(value) ? tr("none")
                                            : QString::fromUtf8(QJsonDocument(QJsonArray{value}).toJson(QJsonDocument::Compact)).mid(1).chopped(1),
                             parent);
    label->setWordWrap(true);
    update([label, isNone](const QJsonValue& v) {
        label->setText(isNone(v) ? QObject::tr("none")
                                  : QString::fromUtf8(QJsonDocument(QJsonArray{v}).toJson(QJsonDocument::Compact)).mid(1).chopped(1));
    });
    return label;
}

QWidget* InspectorView::extensions(const QJsonObject& section, int indent, QWidget* parent)
{
    using namespace inspectorstyle;
    const QJsonArray extensions = section[QStringLiteral("extensions")].toArray();
    auto* body = new QWidget(parent);
    auto* layout = new QVBoxLayout(body);
    layout->setContentsMargins(indent, 2, Margin, 10);
    layout->setSpacing(2);
    if (extensions.isEmpty()) {
        auto* text = new QLabel(tr("Core glTF only: the document uses no extensions."), body);
        text->setWordWrap(true);
        text->setForegroundRole(QPalette::PlaceholderText);
        layout->addWidget(text);
    }
    for (const QJsonValue& extension : extensions) {
        const QString name = extension[QStringLiteral("name")].toString();
        auto* row = new QWidget(body);
        auto* rowLayout = new QHBoxLayout(row);
        rowLayout->setContentsMargins(0, 0, 0, 0);
        rowLayout->setSpacing(6);
        auto* label = new QLabel(name, row);
        label->setTextInteractionFlags(Qt::TextSelectableByMouse);
        label->setToolTip(extension[QStringLiteral("supported")].toBool()
                              ? tr("Supported: MishMesh reads, shows and writes it")
                              : tr("Not implemented: kept as it came and written back"));
        rowLayout->addWidget(label, 1);
        if (extension[QStringLiteral("required")].toBool()) {
            auto* required = new QLabel(tr("Required"), row);
            required->setForegroundRole(QPalette::PlaceholderText);
            required->setToolTip(tr("Listed in extensionsRequired: viewers without it can't show the file"));
            rowLayout->addWidget(required);
        }
        auto* remove = new QToolButton(row);
        flat(remove);
        remove->setIconSize(QSize(13, 13));
        if (const QIcon icon = symbol(QStringLiteral("minus.circle")); !icon.isNull())
            remove->setIcon(icon);
        else
            remove->setText(QStringLiteral("✕"));
        remove->setToolTip(tr("Remove %1: %2").arg(name, extension[QStringLiteral("effect")].toString()));
        connect(remove, &QToolButton::clicked, this, [this, name] {
            finishInteraction();
            m_controller.run(QStringLiteral("document.remove_extension"), {{"extension", name}});
        });
        rowLayout->addWidget(remove);
        layout->addWidget(row);
    }
    return body;
}

QWidget* InspectorView::variants(const QJsonObject& section, int indent, QWidget* parent)
{
    using namespace inspectorstyle;
    const QString mesh = QString::number(section[QStringLiteral("row")].toInteger());
    const QJsonArray primitives = section[QStringLiteral("primitives")].toArray();
    const QJsonArray variants = section[QStringLiteral("variants")].toArray();
    auto* body = new QWidget(parent);
    auto* layout = new QVBoxLayout(body);
    layout->setContentsMargins(indent, 2, Margin, 10);
    layout->setSpacing(6);

    const auto newVariant = [this] {
        finishInteraction();
        m_controller.run(QStringLiteral("object.new"), {{"table", "MaterialVariant"}});
    };
    if (variants.isEmpty()) {
        auto* text = new QLabel(tr("No material variants yet. Variants give primitives other materials, "
                                   "such as a product's colourways."),
                                body);
        text->setWordWrap(true);
        text->setForegroundRole(QPalette::PlaceholderText);
        layout->addWidget(text);
    }
    for (const QJsonValue& variant : variants) {
        const QString id = QString::number(variant[QStringLiteral("id")].toInteger());
        const bool shown = variant[QStringLiteral("shown")].toBool();
        // The variant's name, and showing it in the viewports (showing it again shows the
        // default materials).
        auto* header = new QWidget(body);
        auto* headerLayout = new QHBoxLayout(header);
        headerLayout->setContentsMargins(0, 4, 0, 0);
        headerLayout->setSpacing(4);
        auto* name = new QLabel(variant[QStringLiteral("name")].toString(), header);
        QFont font = name->font();
        font.setWeight(QFont::Medium);
        name->setFont(font);
        headerLayout->addWidget(name, 1);
        auto* show = new QToolButton(header);
        flat(show);
        show->setCheckable(true);
        show->setChecked(shown);
        show->setIconSize(QSize(13, 13));
        show->setIcon(symbol(shown ? QStringLiteral("eye.fill") : QStringLiteral("eye")));
        show->setToolTip(shown ? tr("Shown in the viewports: click to show the default materials")
                               : tr("Show this variant in the viewports"));
        connect(show, &QToolButton::clicked, this, [this, id, shown] {
            finishInteraction();
            m_controller.run(QStringLiteral("variant.show"),
                             {{"variant", shown ? QJsonValue() : QJsonValue(id)}});
        });
        headerLayout->addWidget(show);
        auto* remove = new QToolButton(header);
        flat(remove);
        remove->setIconSize(QSize(13, 13));
        remove->setIcon(symbol(QStringLiteral("minus.circle")));
        remove->setToolTip(tr("Remove this variant from the document, with every mesh's materials for it"));
        connect(remove, &QToolButton::clicked, this, [this, id] {
            finishInteraction();
            m_controller.run(QStringLiteral("variant.remove"), {{"variant", id}});
        });
        headerLayout->addWidget(remove);
        layout->addWidget(header);

        auto* rows = new QWidget(body);
        auto* fields = form(rows);
        fields->setContentsMargins(0, 0, 0, 0);
        const QJsonArray materials = variant[QStringLiteral("materials")].toArray();
        for (const QJsonValue& primitive : primitives) {
            const int index = primitive[QStringLiteral("index")].toInt();
            const QString own = primitive[QStringLiteral("material_name")].toString();
            QWidget* menu = picker(
                QStringLiteral("Material"), true, materials.at(index), true,
                [this, mesh, index, id](const QJsonValue& chosen) {
                    finishInteraction();
                    m_controller.run(QStringLiteral("variant.map"),
                                     {{"mesh", mesh},
                                      {"primitive", index},
                                      {"variant", id},
                                      {"material", chosen.isObject()
                                                       ? QJsonValue(QString::number(chosen[QStringLiteral("$id")].toInteger()))
                                                       : QJsonValue()}});
                },
                {}, [](Updater) {}, rows,
                own.isEmpty() ? tr("Its Own (None)") : tr("Its Own (%1)").arg(own));
            menu->setToolTip(tr("The material primitive %1 shows in this variant; its own keeps the "
                                "primitive's material")
                                 .arg(index));
            addField(fields, primitive[QStringLiteral("title")].toString(), menu);
        }
        layout->addWidget(rows);
    }
    auto* add = new QPushButton(tr("New Variant"), body);
    add->setIcon(symbol(QStringLiteral("plus")));
    connect(add, &QPushButton::clicked, this, newVariant);
    layout->addWidget(add, 0, Qt::AlignLeft);
    return body;
}

QWidget* InspectorView::morphs(const QJsonObject& section, int indent, QWidget* parent)
{
    using namespace inspectorstyle;
    const QString mesh = QString::number(section[QStringLiteral("row")].toInteger());
    const QJsonArray targets = section[QStringLiteral("targets")].toArray();
    const bool canEdit = section[QStringLiteral("can_edit")].toBool();
    auto* body = new QWidget(parent);
    auto* layout = new QVBoxLayout(body);
    layout->setContentsMargins(indent, 2, Margin, 10);
    layout->setSpacing(4);
    if (targets.isEmpty()) {
        auto* text = new QLabel(tr("No morph targets yet. Targets are shapes the mesh blends towards by "
                                   "weight, such as a face's expressions."),
                                body);
        text->setWordWrap(true);
        text->setForegroundRole(QPalette::PlaceholderText);
        layout->addWidget(text);
    }
    for (const QJsonValue& target : targets) {
        const int index = target[QStringLiteral("index")].toInt();
        const bool editing = target[QStringLiteral("editing")].toBool();
        auto* row = new QWidget(body);
        auto* rowLayout = new QHBoxLayout(row);
        rowLayout->setContentsMargins(0, 0, 0, 0);
        rowLayout->setSpacing(4);
        auto* name = new QLineEdit(target[QStringLiteral("name")].toString(), row);
        name->setAttribute(Qt::WA_MacSmallSize);
        name->setMinimumWidth(60);
        connect(name, &QLineEdit::editingFinished, this, [this, name, mesh, index] {
            finishInteraction();
            m_controller.run(QStringLiteral("morph.rename"), {{"mesh", mesh}, {"target", index}, {"name", name->text()}});
        });
        rowLayout->addWidget(name, 2);
        // The default weight, 0 to 1, as one undo step per drag.
        auto* weight = new QSlider(Qt::Horizontal, row);
        weight->setAttribute(Qt::WA_MacSmallSize);
        weight->setRange(0, 1000);
        weight->setValue(int(std::lround(target[QStringLiteral("weight")].toDouble() * 1000)));
        weight->setToolTip(tr("Default weight: how far the mesh blends towards this shape"));
        auto* value = new QLabel(QString::number(target[QStringLiteral("weight")].toDouble(), 'f', 2), row);
        value->setMinimumWidth(28);
        value->setForegroundRole(QPalette::PlaceholderText);
        connect(weight, &QSlider::valueChanged, this, [this, mesh, index, value](int v) {
            m_controller.beginInteraction(tr("Set Morph Weight"));
            m_interactionTimer->start();
            value->setText(QString::number(v / 1000.0, 'f', 2));
            m_controller.run(QStringLiteral("morph.set_weight"), {{"mesh", mesh}, {"target", index}, {"weight", v / 1000.0}});
        });
        connect(weight, &QSlider::sliderReleased, this, [this] { finishInteraction(); });
        rowLayout->addWidget(weight, 3);
        rowLayout->addWidget(value);
        // Edit its shape in edit mode; again to stop.
        auto* edit = new QToolButton(row);
        flat(edit);
        edit->setCheckable(true);
        edit->setChecked(editing);
        edit->setEnabled(canEdit);
        edit->setIconSize(QSize(13, 13));
        edit->setIcon(symbol(editing ? QStringLiteral("pencil.circle.fill") : QStringLiteral("pencil.circle")));
        edit->setToolTip(canEdit ? (editing ? tr("Editing this shape: click to edit the mesh again")
                                            : tr("Edit this shape: moving points shapes the target"))
                                 : tr("Enter edit mode (Tab) to edit this shape"));
        connect(edit, &QToolButton::clicked, this, [this, index, editing] {
            finishInteraction();
            m_controller.run(QStringLiteral("morph.edit"), {{"target", editing ? QJsonValue() : QJsonValue(index)}});
        });
        rowLayout->addWidget(edit);
        auto* remove = new QToolButton(row);
        flat(remove);
        remove->setIconSize(QSize(13, 13));
        remove->setIcon(symbol(QStringLiteral("minus.circle")));
        remove->setToolTip(tr("Remove this target"));
        remove->setEnabled(!editing);
        connect(remove, &QToolButton::clicked, this, [this, mesh, index] {
            finishInteraction();
            m_controller.run(QStringLiteral("morph.remove"), {{"mesh", mesh}, {"target", index}});
        });
        rowLayout->addWidget(remove);
        layout->addWidget(row);
    }
    // Adding one: empty, like the current mix, or like other selected meshes.
    auto* add = new QPushButton(tr("Add Target"), body);
    add->setIcon(symbol(QStringLiteral("plus")));
    auto* menu = new QMenu(add);
    const auto addAction = [&](const QString& text, const QString& tip, const QString& command) {
        QAction* action = menu->addAction(text, this, [this, mesh, command] {
            finishInteraction();
            m_controller.run(command, {{"mesh", mesh}});
        });
        action->setToolTip(tip);
        return action;
    };
    addAction(tr("Empty"), tr("An empty target, to shape in edit mode"), QStringLiteral("morph.add"));
    addAction(tr("From Current Mix"), tr("Shaped like the mesh at its current weights"),
              QStringLiteral("morph.add_from_mix"))
        ->setEnabled(!targets.isEmpty());
    addAction(tr("From Selected Meshes"), tr("One for each other selected mesh with as many points, shaped like it"),
              QStringLiteral("morph.add_from_meshes"));
    menu->setToolTipsVisible(true);
    add->setMenu(menu);
    layout->addWidget(add, 0, Qt::AlignLeft);
    return body;
}

void InspectorView::setValue(const QString& table, quint64 row, const QString& column,
                             const QStringList& path, const QJsonValue& value, bool continuous)
{
    if (continuous) {
        m_controller.beginInteraction(tr("Edit %1").arg(words(column)));
        m_interactionTimer->start();
    } else {
        finishInteraction();
    }
    QJsonValue& current = m_values[key(table, row, column)];
    current = with(current, path, value);
    m_controller.run(QStringLiteral("table.set"), {{"table", table},
                                                   {"row", QString::number(row)},
                                                   {"column", column},
                                                   {"value", current}});
}

void InspectorView::finishInteraction()
{
    m_interactionTimer->stop();
    m_controller.endInteraction();
}

void InspectorView::newObject(const QString& target, const QString& table, quint64 row, const QString& column,
                              const QStringList& path)
{
    finishInteraction();
    QJsonObject args{{"table", target},
                     {"assign", QJsonObject{{"table", table},
                                            {"row", QString::number(row)},
                                            {"column", column},
                                            {"path", QJsonArray::fromStringList(path)}}}};
    if (target == QLatin1String("Texture")) {
        const QString file = QFileDialog::getOpenFileName(this, tr("Image for the New Texture"), QString(),
                                                          tr("Images (*.png *.jpg *.jpeg)"));
        if (file.isEmpty())
            return;
        QFile image(file);
        if (!image.open(QIODevice::ReadOnly)) {
            emit m_controller.error(tr("Could not read %1:\n%2").arg(file, image.errorString()));
            return;
        }
        args[QStringLiteral("image")] = QJsonObject{{"data", QString::fromLatin1(image.readAll().toBase64())},
                                                    {"name", QFileInfo(file).completeBaseName()}};
    }
    m_controller.run(QStringLiteral("object.new"), args);
}

QWidget* InspectorView::picker(const QString& target, bool nullable, const QJsonValue& current, bool editable,
                               Updater choose, std::function<void()> create,
                               const std::function<void(Updater)>& update, QWidget* parent,
                               const QString& noneText)
{
    auto* widget = new DropTarget(m_controller, target, parent);
    // An asset of the right kind dragged from the content browser is chosen.
    if (editable)
        widget->drop = [choose, target](quint64 id) {
            choose(QJsonObject{{"$table", target}, {"$id", qint64(id)}});
        };
    auto* layout = new QHBoxLayout(widget);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(4);
    auto* menu = new RowMenu(widget);
    // Wide enough to read a name, narrow enough for the panel.
    menu->setSizeAdjustPolicy(QComboBox::AdjustToMinimumContentsLengthWithIcon);
    menu->setMinimumContentsLength(6);
    menu->setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Fixed);
    menu->setEnabled(editable);
    auto* link = new QToolButton(widget);
    inspectorstyle::flat(link);
    link->setIconSize(QSize(14, 14));
    if (const QIcon icon = inspectorstyle::symbol(QStringLiteral("arrow.right.circle")); !icon.isNull())
        link->setIcon(icon);
    else
        link->setText(QStringLiteral("→"));
    link->setToolTip(tr("Show it"));
    layout->addWidget(menu, 1);
    layout->addWidget(link);

    // The chosen row's id, kept for showing it when the menu is listed again.
    auto selected = std::make_shared<qulonglong>(0);
    // Each row with its preview, as Unity's object fields show one, or its kind's symbol.
    const bool previews = m_previews && PreviewCache::previewable(target);
    if (previews) {
        menu->setIconSize(QSize(16, 16));
        menu->view()->setIconSize(QSize(32, 32));
    }
    auto fill = [this, menu, target, nullable, selected, create, previews, noneText] {
        const QSignalBlocker blocker(menu);
        menu->clear();
        if (nullable)
            menu->addItem(noneText.isEmpty() ? tr("None") : noneText, QVariant());
        const QString json = mishmesh::toQString(m_controller.document().rows(rust::Str(target.toStdString())));
        const QIcon symbol = inspectorstyle::objectIcon(target);
        for (const QJsonValue& item : QJsonDocument::fromJson(json.toUtf8()).array()) {
            const quint64 row = quint64(item[QStringLiteral("row")].toInteger());
            const QIcon preview = previews ? m_previews->icon(target, row) : QIcon();
            menu->addItem(preview.isNull() ? symbol : preview, item[QStringLiteral("title")].toString(),
                          QVariant::fromValue(qulonglong(row)));
        }
        if (create) {
            menu->insertSeparator(menu->count());
            menu->addItem(target == QLatin1String("Texture") ? tr("New Texture from Image…")
                                                              : tr("New %1").arg(words(target)),
                          QStringLiteral("new"));
        }
        const int index = *selected ? menu->findData(QVariant::fromValue(*selected)) : menu->findData(QVariant());
        menu->setCurrentIndex(index);
    };
    auto show = [selected, fill, link](const QJsonValue& value) {
        *selected = value.isObject() ? qulonglong(value[QStringLiteral("$id")].toInteger()) : 0;
        link->setEnabled(*selected != 0);
        fill();
    };
    menu->refill = fill;
    show(current);
    if (previews)
        connect(m_previews, &PreviewCache::ready, menu, [menu, target](const QString& table, quint64 row, const QIcon& icon) {
            const int index = table == target ? menu->findData(QVariant::fromValue(qulonglong(row))) : -1;
            if (index >= 0)
                menu->setItemIcon(index, icon);
        });
    connect(menu, &QComboBox::activated, this, [menu, target, choose, create, fill] {
        const QVariant id = menu->currentData();
        if (id == QVariant(QStringLiteral("new"))) {
            fill(); // Back to what's chosen until the new object is assigned.
            create();
            return;
        }
        choose(id.isValid() ? QJsonValue(QJsonObject{{"$table", target}, {"$id", qint64(id.toULongLong())}})
                            : QJsonValue());
    });
    connect(link, &QToolButton::clicked, this, [this, target, selected] {
        if (*selected)
            emit inspectRequested(target, *selected);
    });
    update(show);
    return widget;
}

void InspectorView::saveAccessor(const QJsonObject& at, const QString& title)
{
    const QString csvFilter = tr("CSV, one element per line (*.csv)");
    const QString binFilter = tr("Binary, as glTF stores it (*.bin)");
    const QFileInfo document(m_controller.path().isEmpty() ? QStringLiteral("untitled.glb") : m_controller.path());
    QString base = title;
    base.replace(QRegularExpression(QStringLiteral("[^A-Za-z0-9_-]+")), QStringLiteral("_"));
    QString filter = csvFilter;
    QString path = QFileDialog::getSaveFileName(this, tr("Save Data"), document.dir().filePath(base + QStringLiteral(".csv")),
                                                csvFilter + QStringLiteral(";;") + binFilter, &filter);
    if (path.isEmpty())
        return;
    QString format = QFileInfo(path).suffix().toLower();
    if (format != QLatin1String("csv") && format != QLatin1String("bin")) {
        format = filter == binFilter ? QStringLiteral("bin") : QStringLiteral("csv");
        path += u'.' + format;
    }
    try {
        const rust::Vec<uint8_t> bytes = mishmesh::accessor_file(
            m_controller.document(), mishmesh::utf8(QString::fromUtf8(QJsonDocument(at).toJson(QJsonDocument::Compact))),
            mishmesh::utf8(format));
        QFile out(path);
        if (!out.open(QIODevice::WriteOnly)
            || out.write(reinterpret_cast<const char*>(bytes.data()), qint64(bytes.size())) != qint64(bytes.size()))
            QMessageBox::warning(this, tr("Save Data"), tr("Couldn't write %1: %2").arg(path, out.errorString()));
    } catch (const rust::Error& error) {
        QMessageBox::warning(this, tr("Save Data"), QString::fromUtf8(error.what()));
    }
}
