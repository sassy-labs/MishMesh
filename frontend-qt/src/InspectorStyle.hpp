#pragma once

#include <QFormLayout>
#include <QHash>
#include <QIcon>
#include <QCheckBox>
#include <QEvent>
#include <QStyle>
#include <QLabel>
#include <QPainter>
#include <QToolButton>
#include <QWidget>

#include "SymbolIcon.hpp"

// How the properties panel looks, shared by the inspector and the node's transform: one column of
// right-aligned labels and SF Symbols for icons (or their stand-ins off macOS); the controls' look comes from the theme
// (Theme.hpp).
namespace inspectorstyle {

// The label column's width, the same in every section so fields line up.
inline constexpr int LabelWidth = 92;
// Margins of a section's content, and the extra indent of a section nested under another.
inline constexpr int Margin = 12;
inline constexpr int NestedIndent = 14;

// An SF Symbol on macOS; elsewhere, or for a symbol this macOS lacks, the bundled stand-in
// (SymbolIcon.hpp). Null if neither exists. MISHMESH_BUNDLED_SYMBOLS=1 shows the stand-ins on
// macOS too, to check them without another machine.
inline QIcon symbol(const QString& name)
{
#ifdef Q_OS_MACOS
    static const bool bundled = qEnvironmentVariableIsSet("MISHMESH_BUNDLED_SYMBOLS");
    if (QIcon icon = bundled ? QIcon() : QIcon::fromTheme(name); !icon.isNull())
        return icon;
#endif
    return symbolicon::icon(name);
}

// The symbol for an object of `table` (a mesh, material, camera, ...), shared by the outliner and
// the content browser.
inline QIcon objectIcon(const QString& table)
{
    static const QHash<QString, QString> symbols{
        {QStringLiteral("Scene"), QStringLiteral("square.stack.3d.up")},
        {QStringLiteral("Node"), QStringLiteral("cube.transparent")},
        {QStringLiteral("Mesh"), QStringLiteral("cube")},
        {QStringLiteral("Primitive"), QStringLiteral("triangle")},
        {QStringLiteral("Material"), QStringLiteral("circle.lefthalf.filled")},
        {QStringLiteral("Texture"), QStringLiteral("photo")},
        {QStringLiteral("Image"), QStringLiteral("photo.on.rectangle")},
        {QStringLiteral("Sampler"), QStringLiteral("square.grid.3x3")},
        {QStringLiteral("Camera"), QStringLiteral("camera")},
        {QStringLiteral("Light"), QStringLiteral("lightbulb")},
        {QStringLiteral("Skin"), QStringLiteral("figure.stand")},
        {QStringLiteral("Animation"), QStringLiteral("film")},
        {QStringLiteral("MaterialVariant"), QStringLiteral("swatchpalette")},
        {QStringLiteral("Shape"), QStringLiteral("square.on.circle")},
        {QStringLiteral("PhysicsMaterial"), QStringLiteral("drop")},
        {QStringLiteral("CollisionFilter"), QStringLiteral("line.3.horizontal.decrease.circle")},
        {QStringLiteral("PhysicsJoint"), QStringLiteral("link")},
        {QStringLiteral("RigidBody"), QStringLiteral("scalemass")},
        {QStringLiteral("Collider"), QStringLiteral("square.dashed")},
        {QStringLiteral("XmpPacket"), QStringLiteral("doc.text")},
    };
    return symbol(symbols.value(table, QStringLiteral("questionmark.square")));
}

// A form whose labels share the label column (`nested` forms, inside a field, size their own).
inline QFormLayout* form(QWidget* parent, bool nested = false)
{
    auto* layout = new QFormLayout(parent);
    layout->setFieldGrowthPolicy(QFormLayout::AllNonFixedFieldsGrow);
    layout->setRowWrapPolicy(QFormLayout::DontWrapRows);
    layout->setLabelAlignment(Qt::AlignRight | Qt::AlignVCenter);
    layout->setFormAlignment(Qt::AlignLeft | Qt::AlignTop);
    layout->setHorizontalSpacing(8);
    layout->setVerticalSpacing(5);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setProperty("nested", nested);
    return layout;
}

// A field's label: secondary text, wrapped within the label column.
inline QLabel* label(const QString& text, QWidget* parent, bool nested)
{
    auto* label = new QLabel(text, parent);
    label->setAlignment(Qt::AlignRight | Qt::AlignVCenter);
    label->setForegroundRole(QPalette::PlaceholderText);
    label->setWordWrap(true);
    if (!nested)
        label->setFixedWidth(LabelWidth);
    return label;
}

// A labelled field; without a label, a nested form's field takes the whole row.
inline void addField(QFormLayout* layout, const QString& text, QWidget* field)
{
    const bool nested = layout->property("nested").toBool();
    if (text.isEmpty() && nested)
        layout->addRow(field);
    else
        layout->addRow(text.isEmpty() ? nullptr : label(text, layout->parentWidget(), nested), field);
}

// An outline over a field the active animation animates, in Blender's colours: green animated,
// yellow keyed at the current frame, orange changed since and waiting for a key.
class AnimationMark final : public QWidget
{
public:
    explicit AnimationMark(QWidget* field)
        : QWidget(field)
    {
        setObjectName(QStringLiteral("AnimationMark"));
        setAttribute(Qt::WA_TransparentForMouseEvents);
        field->installEventFilter(this);
        place();
    }

    void setState(const QString& state)
    {
        m_state = state;
        setVisible(!state.isEmpty());
        setToolTip(tooltip());
        update();
    }

protected:
    bool eventFilter(QObject* watched, QEvent* event) override
    {
        if (watched == parent() && (event->type() == QEvent::Resize || event->type() == QEvent::ChildAdded))
            place();
        return false;
    }

    // Over the whole field; a check box (which spans the field's width) only around its box.
    void place()
    {
        QWidget* field = parentWidget();
        QRect area = field->rect();
        if (auto* box = qobject_cast<QCheckBox*>(field); box && box->text().isEmpty()) {
            const int indicator = box->style()->pixelMetric(QStyle::PM_IndicatorWidth, nullptr, box);
            const int side = std::min(area.height(), indicator + 6);
            area = QRect(0, (area.height() - side) / 2, side, side);
        }
        setGeometry(area);
        raise();
    }

    void paintEvent(QPaintEvent*) override
    {
        const QColor color = m_state == QLatin1String("keyed")     ? QColor(232, 190, 40)
            : m_state == QLatin1String("changed")                  ? QColor(240, 130, 40)
                                                                   : QColor(96, 180, 90);
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing);
        QColor fill = color;
        fill.setAlphaF(0.12);
        painter.setBrush(fill);
        painter.setPen(QPen(color, 1.5));
        painter.drawRoundedRect(QRectF(rect()).adjusted(0.75, 0.75, -0.75, -0.75), 5, 5);
    }

private:
    QString tooltip() const
    {
        if (m_state == QLatin1String("keyed"))
            return QObject::tr("Keyed at this frame: editing changes the key");
        if (m_state == QLatin1String("changed"))
            return QObject::tr("Changed: Insert Keyframe (I) keys it, another frame drops the change");
        return QObject::tr("Animated: editing keys it at this frame");
    }

    QString m_state;
};

// Marks `field` as animated ("animated", "keyed" or "changed"), or clears the mark ("").
inline void markAnimation(QWidget* field, const QString& state)
{
    if (!field)
        return;
    // Found by name: the mark has no Q_OBJECT for findChild to cast with.
    auto* mark = static_cast<AnimationMark*>(
        field->findChild<QWidget*>(QStringLiteral("AnimationMark"), Qt::FindDirectChildrenOnly));
    if (!mark && state.isEmpty())
        return;
    if (!mark)
        mark = new AnimationMark(field);
    mark->setState(state);
}

// A borderless icon button, tinted while hovered (the theme's flat tool buttons).
inline void flat(QToolButton* button)
{
    button->setAutoRaise(true);
    button->setCursor(Qt::ArrowCursor);
}

// Makes `edit` a search field: filled, rounded and borderless until focused (see Theme).
inline void search(QWidget* edit)
{
    edit->setProperty("search", true);
}

// macOS's small controls throughout `root`, where the native style draws them (the theme's
// Fusion style sizes controls from its stylesheet instead).
inline void compact(QWidget* root)
{
    root->setAttribute(Qt::WA_MacSmallSize);
    for (QWidget* child : root->findChildren<QWidget*>())
        child->setAttribute(Qt::WA_MacSmallSize);
}

} // namespace inspectorstyle
