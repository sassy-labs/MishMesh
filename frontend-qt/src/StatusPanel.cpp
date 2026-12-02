#include "StatusPanel.hpp"
#include "InspectorStyle.hpp"

#include "DocumentController.hpp"

#include <QEvent>
#include <QFileInfo>
#include <QHelpEvent>
#include <QIcon>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLocale>
#include <QPainter>
#include <QPainterPath>
#include <QToolButton>
#include <QToolTip>

namespace {

constexpr int Height = 28;
constexpr int Padding = 10;
constexpr int IconSize = 14;
constexpr int BarHeight = 3;

QColor tint(const QPalette& palette, double alpha)
{
    QColor color = palette.color(QPalette::WindowText);
    color.setAlphaF(float(alpha));
    return color;
}

} // namespace

StatusPanel::StatusPanel(DocumentController& controller, QWidget* parent)
    : QWidget(parent)
    , m_controller(controller)
    , m_cancel(new QToolButton(this))
{
    setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Fixed);
    setFocusPolicy(Qt::NoFocus);
    m_cancel->setAutoRaise(true);
    m_cancel->setIconSize(QSize(IconSize, IconSize));
    m_cancel->setFixedSize(20, 20);
    if (const QIcon icon = inspectorstyle::symbol(QStringLiteral("xmark.circle.fill")); !icon.isNull())
        m_cancel->setIcon(icon);
    else
        m_cancel->setText(QStringLiteral("×"));
    m_cancel->setToolTip(tr("Stop"));
    m_cancel->hide();
    connect(m_cancel, &QToolButton::clicked, &m_controller, &DocumentController::cancelTask);

    // Counting is cheap but not free: once edits pause.
    m_statsTimer.setSingleShot(true);
    m_statsTimer.setInterval(250);
    connect(&m_statsTimer, &QTimer::timeout, this, &StatusPanel::refreshStats);
    connect(&m_controller, &DocumentController::changed, this, [this](bool document, bool, bool, bool) {
        refreshName();
        if (document)
            m_statsTimer.start();
    });
    connect(&m_controller, &DocumentController::documentReplaced, this, [this] {
        m_ended.clear();
        refreshName();
        refreshStats();
    });
    connect(&m_controller, &DocumentController::taskChanged, this, [this] {
        m_cancel->setVisible(m_controller.hasTask());
        update();
    });
    connect(&m_controller, &DocumentController::taskEnded, this,
            [this](const QString& message, bool applied, const QString& failure) {
                m_cancel->hide();
                m_failure = failure;
                m_ended = applied ? message
                                  : failure.isEmpty() ? tr("%1 — Cancelled").arg(message) : tr("%1 — Failed").arg(message);
                m_endedAt = QDateTime::currentDateTime();
                update();
            });
    refreshName();
    refreshStats();
}

QSize StatusPanel::sizeHint() const
{
    return {480, Height};
}

QSize StatusPanel::minimumSizeHint() const
{
    return {220, Height};
}

void StatusPanel::refreshName()
{
    const QString path = m_controller.path();
    QString name = path.isEmpty() ? tr("Untitled") : QFileInfo(path).fileName();
    if (name != m_name) {
        m_name = name;
        update();
    }
}

void StatusPanel::refreshStats()
{
    const QJsonObject stats =
        QJsonDocument::fromJson(mishmesh::toQString(mishmesh::document_stats(m_controller.document())).toUtf8()).object();
    const QLocale locale;
    const auto count = [&](const char* key, const QString& one, const QString& many) {
        const qint64 n = stats[QLatin1String(key)].toInteger();
        return (n == 1 ? one : many).arg(locale.toString(n));
    };
    QStringList line{count("meshes", tr("%1 mesh"), tr("%1 meshes")),
                     count("triangles", tr("%1 triangle"), tr("%1 triangles"))};
    // The file as last saved.
    const QFileInfo file(m_controller.path());
    if (!m_controller.path().isEmpty() && file.exists())
        line << locale.formattedDataSize(file.size());
    m_stats = line.join(QStringLiteral(" · "));
    m_allStats = QStringList{count("scenes", tr("%1 scene"), tr("%1 scenes")),
                             count("nodes", tr("%1 node"), tr("%1 nodes")),
                             count("meshes", tr("%1 mesh"), tr("%1 meshes")),
                             count("triangles", tr("%1 triangle"), tr("%1 triangles")),
                             count("materials", tr("%1 material"), tr("%1 materials")),
                             count("textures", tr("%1 texture"), tr("%1 textures")),
                             count("animations", tr("%1 animation"), tr("%1 animations"))}
                     .join(QLatin1Char('\n'));
    update();
}

QString StatusPanel::status() const
{
    if (m_controller.hasTask())
        return tr("%1 — %2%").arg(m_controller.taskLabel()).arg(qRound(m_controller.taskProgress() * 100));
    if (m_ended.isEmpty())
        return tr("Ready");
    const QLocale locale;
    const QString time = m_endedAt.date() == QDate::currentDate()
                             ? tr("Today at %1").arg(locale.toString(m_endedAt.time(), QLocale::ShortFormat))
                             : locale.toString(m_endedAt, QLocale::ShortFormat);
    return QStringLiteral("%1 | %2").arg(m_ended, time);
}

QString StatusPanel::details() const
{
    QStringList lines{m_controller.path().isEmpty() ? m_name : m_controller.path()};
    if (m_controller.isModified())
        lines << tr("Edited since last saved");
    lines << QString() << m_allStats;
    if (!m_failure.isEmpty() && !m_controller.hasTask())
        lines << QString() << m_failure;
    return lines.join(QLatin1Char('\n'));
}

void StatusPanel::resizeEvent(QResizeEvent*)
{
    m_cancel->move(width() - Padding / 2 - m_cancel->width(), (height() - m_cancel->height()) / 2);
}

bool StatusPanel::event(QEvent* event)
{
    if (event->type() == QEvent::ToolTip) {
        QToolTip::showText(static_cast<QHelpEvent*>(event)->globalPos(), details(), this);
        return true;
    }
    return QWidget::event(event);
}

void StatusPanel::paintEvent(QPaintEvent*)
{
    QPainter painter(this);
    painter.setRenderHint(QPainter::Antialiasing);
    const QRectF outer = QRectF(rect()).adjusted(0.5, 0.5, -0.5, -0.5);
    QPainterPath shape;
    shape.addRoundedRect(outer, 8, 8);
    painter.fillPath(shape, tint(palette(), 0.06));

    const bool busy = m_controller.hasTask();
    if (busy) {
        // The progress along the bottom edge, inside the rounded shape.
        painter.save();
        painter.setClipPath(shape);
        const QRectF track(outer.left(), outer.bottom() - BarHeight, outer.width(), BarHeight);
        painter.fillRect(track, tint(palette(), 0.08));
        QRectF bar = track;
        bar.setWidth(track.width() * m_controller.taskProgress());
        painter.fillRect(bar, palette().color(QPalette::Highlight));
        painter.restore();
    }

    int left = Padding;
    int right = width() - Padding - (busy ? m_cancel->width() + 2 : 0);
    const int middle = height() / 2;
    // Status first: it's what changes.
    const QFontMetrics metrics(font());
    const QString status = metrics.elidedText(this->status(), Qt::ElideMiddle, (right - left) * 3 / 5);
    const int statusWidth = metrics.horizontalAdvance(status);
    painter.setPen(tint(palette(), 0.85));
    painter.drawText(QRect(right - statusWidth, 0, statusWidth, height()), Qt::AlignVCenter | Qt::AlignRight, status);
    right -= statusWidth + 2 * Padding;

    if (const QIcon icon = inspectorstyle::symbol(QStringLiteral("cube")); !icon.isNull() && right - left > IconSize) {
        icon.paint(&painter, QRect(left, middle - IconSize / 2, IconSize, IconSize));
        left += IconSize + 6;
    }
    QFont bold = font();
    bold.setWeight(QFont::DemiBold);
    const QFontMetrics boldMetrics(bold);
    const QString name = boldMetrics.elidedText(m_name, Qt::ElideMiddle, qMax(0, right - left));
    painter.setFont(bold);
    painter.setPen(tint(palette(), 0.9));
    painter.drawText(QRect(left, 0, right - left, height()), Qt::AlignVCenter | Qt::AlignLeft, name);
    left += boldMetrics.horizontalAdvance(name);
    painter.setFont(font());
    // The counts only where they fit whole enough to read.
    const QString separator = QStringLiteral("  ›  ");
    const int room = right - left - metrics.horizontalAdvance(separator);
    if (!m_stats.isEmpty() && room > 80) {
        painter.setPen(tint(palette(), 0.5));
        painter.drawText(QRect(left, 0, right - left, height()), Qt::AlignVCenter | Qt::AlignLeft,
                         separator + metrics.elidedText(m_stats, Qt::ElideRight, room));
    }
}
