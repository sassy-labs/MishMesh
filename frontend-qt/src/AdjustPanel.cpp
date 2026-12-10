#include "AdjustPanel.hpp"

#include "DocumentController.hpp"

#include <QCheckBox>
#include <QEvent>
#include <QHBoxLayout>
#include <QJsonArray>
#include <QJsonDocument>
#include <QKeyEvent>
#include <QLabel>
#include <QToolButton>
#include <QVBoxLayout>

#include <cmath>

namespace {

// Fields remember which argument they set; a vector's three share one name.
const char* const ParamName = "mishmeshParam";

} // namespace

ValueField::ValueField(const QString& kind, QWidget* parent)
    : QDoubleSpinBox(parent)
    , m_kind(mishmesh::utf8(kind == QLatin1String("vector") ? QStringLiteral("length") : kind))
{
    // Values change when editing finishes (Return, leaving the field) or by a step, not on every
    // keystroke: each change runs the operation again.
    setKeyboardTracking(false);
    setAccelerated(true);
    setButtonSymbols(QAbstractSpinBox::NoButtons);
    setCorrectionMode(QAbstractSpinBox::CorrectToPreviousValue);
    if (m_kind == "count") {
        setDecimals(0);
        setSingleStep(1.0);
    } else if (m_kind == "factor") {
        setDecimals(4);
        setSingleStep(0.01);
    } else if (m_kind == "angle") {
        setDecimals(4);
        setSingleStep(1.0);
    } else if (m_kind == "scale") {
        setDecimals(5);
        setSingleStep(0.1);
    } else {
        setDecimals(6);
        setSingleStep(0.01);
    }
    setMinimumWidth(96);
}

QString ValueField::textFromValue(double value) const
{
    return mishmesh::toQString(mishmesh::format_value(value, m_kind));
}

double ValueField::valueFromText(const QString& text) const
{
    const double value = mishmesh::parse_value(mishmesh::utf8(text), m_kind);
    return std::isnan(value) ? this->value() : value;
}

QValidator::State ValueField::validate(QString& text, int& /*position*/) const
{
    // Anything may be half typed; only what reads as a value is accepted.
    return std::isnan(mishmesh::parse_value(mishmesh::utf8(text), m_kind)) ? QValidator::Intermediate
                                                                          : QValidator::Acceptable;
}

void ValueField::fixup(QString& text) const
{
    text = textFromValue(value());
}

AdjustPanel::AdjustPanel(DocumentController& controller, QWidget* window)
    : QFrame(window, Qt::Tool | Qt::FramelessWindowHint)
    , m_controller(controller)
    , m_window(window)
    , m_title(new QToolButton(this))
    , m_fields(new QWidget(this))
    , m_fieldLayout(new QVBoxLayout(m_fields))
{
    setObjectName(QStringLiteral("AdjustPanel"));
    setAttribute(Qt::WA_ShowWithoutActivating);
    // macOS hides tool windows while the app is in the background; this one belongs with the
    // main window, which stays visible.
    setAttribute(Qt::WA_MacAlwaysShowToolWindow);
    setFrameShape(QFrame::StyledPanel);
    setStyleSheet(QStringLiteral("#AdjustPanel { border: 1px solid palette(mid); border-radius: 0px; }"));

    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(8, 4, 8, 8);
    layout->setSpacing(4);

    auto* header = new QHBoxLayout;
    header->setSpacing(4);
    m_title->setAutoRaise(true);
    m_title->setToolButtonStyle(Qt::ToolButtonTextBesideIcon);
    m_title->setArrowType(Qt::DownArrow);
    m_title->setToolTip(tr("Fold the panel to its title"));
    connect(m_title, &QToolButton::clicked, this, [this] { setCollapsed(!m_collapsed); });
    header->addWidget(m_title, 1);
    auto* close = new QToolButton(this);
    close->setAutoRaise(true);
    close->setText(QStringLiteral("×"));
    close->setToolTip(tr("Hide until the next operation (F9 shows it again)"));
    connect(close, &QToolButton::clicked, this, [this] {
        m_dismissed = m_operation;
        hide();
        m_window->activateWindow();
    });
    header->addWidget(close);
    layout->addLayout(header);

    m_fieldLayout->setContentsMargins(0, 0, 0, 0);
    m_fieldLayout->setSpacing(4);
    layout->addWidget(m_fields);

    m_window->installEventFilter(this);
    connect(&m_controller, &DocumentController::lastOperationChanged, this, &AdjustPanel::refresh);
    hide();
}

void AdjustPanel::setAnchor(QWidget* view)
{
    if (m_anchor == view)
        return;
    if (m_anchor)
        m_anchor->removeEventFilter(this);
    m_anchor = view;
    if (m_anchor)
        m_anchor->installEventFilter(this);
    reposition();
}

void AdjustPanel::setObstacle(QWidget* obstacle)
{
    if (m_obstacle)
        m_obstacle->removeEventFilter(this);
    m_obstacle = obstacle;
    if (m_obstacle)
        m_obstacle->installEventFilter(this);
    reposition();
}

bool AdjustPanel::shouldShow() const
{
    return !m_operation.isEmpty() && m_operation != m_dismissed && m_anchor && m_anchor->isVisible()
        && m_window->isVisible() && !m_window->isMinimized();
}

void AdjustPanel::refresh()
{
    const std::string json = std::string(m_controller.document().last_operation());
    const QJsonObject operation = QJsonDocument::fromJson(QByteArray::fromStdString(json)).object();
    if (operation.isEmpty()) {
        m_operation = {};
        m_dismissed = {};
        hide();
        return;
    }
    // The same operation adjusted keeps its fields (and the one being edited keeps the cursor);
    // another one gets new ones.
    const bool same = operation.value(QStringLiteral("id")) == m_operation.value(QStringLiteral("id"))
        && operation.value(QStringLiteral("params")) == m_operation.value(QStringLiteral("params"));
    if (same)
        updateValues(operation.value(QStringLiteral("args")).toObject());
    else
        rebuild(operation);
    m_operation = operation;
    if (shouldShow()) {
        reposition();
        show();
    } else {
        hide();
    }
}

void AdjustPanel::rebuild(const QJsonObject& operation)
{
    while (QLayoutItem* item = m_fieldLayout->takeAt(0)) {
        // Hidden now, so the panel shrinks at once; deleted once their signals are done.
        if (QWidget* widget = item->widget()) {
            widget->hide();
            widget->deleteLater();
        } else if (QLayout* row = item->layout()) {
            while (QLayoutItem* inner = row->takeAt(0)) {
                if (QWidget* widget = inner->widget()) {
                    widget->hide();
                    widget->deleteLater();
                }
                delete inner;
            }
        }
        delete item;
    }
    m_title->setText(operation.value(QStringLiteral("label")).toString());
    const QJsonArray params = operation.value(QStringLiteral("params")).toArray();
    for (const QJsonValue& entry : params) {
        const QJsonObject param = entry.toObject();
        const QString name = param.value(QStringLiteral("name")).toString();
        const QString kind = param.value(QStringLiteral("kind")).toString();
        auto* row = new QHBoxLayout;
        row->setSpacing(4);
        auto* label = new QLabel(param.value(QStringLiteral("label")).toString(), m_fields);
        label->setMinimumWidth(96);
        row->addWidget(label);
        if (kind == QLatin1String("toggle")) {
            // On or off: a checkbox where a field would be.
            auto* box = new QCheckBox(m_fields);
            box->setProperty(ParamName, name);
            connect(box, &QCheckBox::toggled, this, [this, name](bool on) { adjust(name, on); });
            row->addWidget(box, 1);
            m_fieldLayout->addLayout(row);
            continue;
        }
        const int count = kind == QLatin1String("vector") || kind == QLatin1String("scale") ? 3 : 1;
        for (int component = 0; component < count; ++component) {
            auto* field = new ValueField(kind, m_fields);
            field->setProperty(ParamName, name);
            field->setRange(param.value(QStringLiteral("min")).toDouble(), param.value(QStringLiteral("max")).toDouble());
            if (count == 3)
                field->setToolTip(QStringList{tr("X"), tr("Y"), tr("Z")}[component]);
            field->installEventFilter(this);
            connect(field, &QDoubleSpinBox::valueChanged, this, [this, field, name, count] {
                if (count == 1) {
                    const bool whole = field->decimals() == 0;
                    adjust(name, whole ? QJsonValue(qint64(std::llround(field->value()))) : QJsonValue(field->value()));
                    return;
                }
                QJsonArray vector;
                for (ValueField* part : m_fields->findChildren<ValueField*>())
                    if (!part->isHidden() && part->property(ParamName).toString() == name)
                        vector.append(part->value());
                adjust(name, vector);
            });
            row->addWidget(field, 1);
        }
        m_fieldLayout->addLayout(row);
    }
    // Defaults for arguments the operation left out.
    QJsonObject args = operation.value(QStringLiteral("args")).toObject();
    for (const QJsonValue& entry : params) {
        const QJsonObject param = entry.toObject();
        const QString name = param.value(QStringLiteral("name")).toString();
        if (!args.contains(name)) {
            const double fallback = param.value(QStringLiteral("default")).toDouble();
            const QString kind = param.value(QStringLiteral("kind")).toString();
            args.insert(name, kind == QLatin1String("toggle") ? QJsonValue(fallback != 0.0)
                    : kind == QLatin1String("vector") || kind == QLatin1String("scale")
                    ? QJsonValue(QJsonArray{fallback, fallback, fallback})
                    : QJsonValue(fallback));
        }
    }
    updateValues(args);
    m_fields->setVisible(!m_collapsed);
    m_fieldLayout->activate();
    layout()->activate();
    adjustSize();
}

void AdjustPanel::updateValues(const QJsonObject& args)
{
    for (QCheckBox* box : m_fields->findChildren<QCheckBox*>()) {
        const QJsonValue value = args.value(box->property(ParamName).toString());
        if (box->isHidden() || value.isUndefined())
            continue;
        const QSignalBlocker block(box);
        box->setChecked(value.toBool());
    }
    QHash<QString, int> seen;
    for (ValueField* field : m_fields->findChildren<ValueField*>()) {
        if (field->isHidden())
            continue;
        const QString name = field->property(ParamName).toString();
        const QJsonValue value = args.value(name);
        if (value.isUndefined())
            continue;
        const int component = seen[name]++;
        const double number = value.isArray() ? value.toArray().at(component).toDouble() : value.toDouble();
        if (field->hasFocus() && qFuzzyCompare(field->value() + 1.0, number + 1.0))
            continue;
        const QSignalBlocker block(field);
        field->setValue(number);
    }
}

void AdjustPanel::adjust(const QString& name, const QJsonValue& value)
{
    const QJsonObject args{{name, value}};
    const QByteArray json = QJsonDocument(args).toJson(QJsonDocument::Compact);
    m_controller.edit([&](mishmesh::Document& document) {
        try {
            document.adjust_last(std::string(json.constData(), size_t(json.size())));
        } catch (const rust::Error&) {
            // Refused: the old result stays, and refreshing shows its values again.
        }
    });
}

void AdjustPanel::setCollapsed(bool collapsed)
{
    m_collapsed = collapsed;
    m_title->setArrowType(collapsed ? Qt::RightArrow : Qt::DownArrow);
    m_fields->setVisible(!collapsed);
    adjustSize();
    reposition();
}

void AdjustPanel::focusFirstField()
{
    m_dismissed = {};
    refresh();
    if (!isVisible())
        return;
    setCollapsed(false);
    activateWindow();
    if (ValueField* field = m_fields->findChild<ValueField*>()) {
        field->setFocus(Qt::ShortcutFocusReason);
        field->selectAll();
    }
}

void AdjustPanel::reposition()
{
    if (!m_anchor)
        return;
    adjustSize();
    const int margin = 10;
    QPoint at = m_anchor->mapToGlobal(QPoint(margin, m_anchor->height() - height() - margin));
    if (m_obstacle && m_obstacle->isVisible()) {
        const QRect obstacle = m_obstacle->frameGeometry();
        if (obstacle.intersects(QRect(at, size())))
            at.setX(obstacle.right() + 1 + margin);
    }
    move(at);
}

bool AdjustPanel::eventFilter(QObject* watched, QEvent* event)
{
    switch (event->type()) {
    case QEvent::Move:
    case QEvent::Resize:
        if (watched == m_window || watched == m_anchor || watched == m_obstacle)
            reposition();
        break;
    case QEvent::Show:
    case QEvent::Hide:
    case QEvent::WindowStateChange:
        if (watched == m_obstacle) {
            reposition();
        } else if (watched == m_window || watched == m_anchor) {
            if (shouldShow()) {
                reposition();
                show();
            } else {
                hide();
            }
        }
        break;
    case QEvent::KeyPress:
        // Esc hands the keyboard back to the main window.
        if (static_cast<QKeyEvent*>(event)->key() == Qt::Key_Escape && qobject_cast<ValueField*>(watched)) {
            m_window->activateWindow();
            return true;
        }
        break;
    default:
        break;
    }
    return QFrame::eventFilter(watched, event);
}
