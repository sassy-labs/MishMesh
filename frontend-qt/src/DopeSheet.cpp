#include "DopeSheet.hpp"

#include "DocumentController.hpp"
#include "InspectorStyle.hpp"
#include "Theme.hpp"

#include <QContextMenuEvent>
#include <QHelpEvent>
#include <QJsonArray>
#include <QJsonValue>
#include <QKeyEvent>
#include <QMenu>
#include <QMouseEvent>
#include <QNativeGestureEvent>
#include <QPainter>
#include <QPainterPath>
#include <QScrollBar>
#include <QToolTip>
#include <QWheelEvent>

#include <QJsonDocument>

#include <algorithm>
#include <cmath>
#include <limits>

namespace {

constexpr int RulerHeight = 24;
constexpr int RowHeight = 22;
constexpr int Indent = 14;
constexpr int Diamond = 5;
// Seconds that compare equal, as the core's keys do.
constexpr double SameKey = 1e-4;
// Samples between keys of a curve, as the core's `sheet::CURVE_STEPS`.
constexpr int CurveSteps = 16;

qint64 micros(double seconds)
{
    return qint64(std::llround(seconds * 1e6));
}

// Ctrl in Qt is Command on the Mac.
bool commandHeld(Qt::KeyboardModifiers modifiers)
{
    return modifiers & Qt::ControlModifier;
}

// A small drawing of an interpolation: a stair, a line or an S curve.
void drawInterpolation(QPainter& painter, const QRectF& box, const QString& kind)
{
    QPainterPath path;
    const qreal l = box.left(), r = box.right(), t = box.top(), b = box.bottom();
    if (kind == QLatin1String("step")) {
        path.moveTo(l, b);
        path.lineTo((l + r) / 2, b);
        path.lineTo((l + r) / 2, t);
        path.lineTo(r, t);
    } else if (kind == QLatin1String("cubic")) {
        path.moveTo(l, b);
        path.cubicTo((l + r) / 2, b, (l + r) / 2, t, r, t);
    } else {
        path.moveTo(l, b);
        path.lineTo(r, t);
    }
    painter.drawPath(path);
}

} // namespace

DopeSheet::DopeSheet(DocumentController& controller, QWidget* parent)
    : QAbstractScrollArea(parent)
    , m_controller(controller)
{
    setFrameShape(QFrame::NoFrame);
    setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    setVerticalScrollBarPolicy(Qt::ScrollBarAsNeeded);
    setFocusPolicy(Qt::ClickFocus);
    viewport()->setMouseTracking(true);
    viewport()->setAttribute(Qt::WA_AcceptTouchEvents, false);
    connect(verticalScrollBar(), &QScrollBar::valueChanged, viewport(), qOverload<>(&QWidget::update));
}

void DopeSheet::setSheet(const QJsonObject& sheet, float time, float frameRate)
{
    const quint64 animation = quint64(sheet[QStringLiteral("animation")].toInteger());
    const bool changedAnimation = animation != m_animation;
    m_animation = animation;
    m_duration = sheet[QStringLiteral("duration")].toDouble();
    m_time = time;
    m_frameRate = frameRate > 0 ? frameRate : 30.0;
    m_rows.clear();
    int target = -1;
    for (const QJsonValue& value : sheet[QStringLiteral("rows")].toArray()) {
        Row row;
        row.kind = value[QStringLiteral("kind")].toString();
        row.depth = value[QStringLiteral("depth")].toInt();
        row.label = value[QStringLiteral("label")].toString();
        for (const QJsonValue& key : value[QStringLiteral("keys")].toArray())
            row.keys << key.toDouble();
        row.table = value[QStringLiteral("table")].toString();
        row.row = quint64(value[QStringLiteral("row")].toInteger());
        row.channel = quint64(value[QStringLiteral("channel")].toInteger());
        row.sampler = quint64(value[QStringLiteral("sampler")].toInteger());
        row.interpolation = value[QStringLiteral("interpolation")].toString();
        row.kindOf = value[QStringLiteral("kind_of")].toString();
        for (const QJsonValue& name : value[QStringLiteral("shared")].toArray())
            row.shared << name.toString();
        row.width = value[QStringLiteral("width")].toInt();
        row.rotation = value[QStringLiteral("rotation")].toBool();
        for (const QJsonValue& v : value[QStringLiteral("values")].toArray())
            row.values << v.toDouble();
        for (const QJsonValue& v : value[QStringLiteral("in_tangents")].toArray())
            row.inTangents << v.toDouble();
        for (const QJsonValue& v : value[QStringLiteral("out_tangents")].toArray())
            row.outTangents << v.toDouble();
        for (const QJsonValue& v : value[QStringLiteral("curve")].toArray())
            row.curve << v.toDouble();
        if (row.kind == QLatin1String("target"))
            target = int(m_rows.size());
        row.parent = row.kind == QLatin1String("channel") ? target : -1;
        m_rows.append(row);
    }
    // The selection keeps only keys that still exist.
    QSet<Key> existing;
    for (const Row& row : m_rows)
        if (row.channel)
            for (const double key : row.keys)
                existing.insert({row.channel, micros(key)});
    m_selection.intersect(existing);
    QSet<Point> points;
    for (const Point& point : std::as_const(m_points))
        if (existing.contains(point.first))
            points.insert(point);
    m_points = points;
    // Rows first: fitting reads the shown rows, which still index the last sheet's until then.
    layoutRows();
    if (changedAnimation) {
        m_selection.clear();
        m_points.clear();
        m_valuesFitted = false;
        m_anchorRow = -1;
        fit();
    }
}

void DopeSheet::setTime(float time)
{
    if (time != m_time) {
        m_time = time;
        viewport()->update();
    }
}

void DopeSheet::setFilter(const QString& text)
{
    m_filter = text.trimmed();
    layoutRows();
}

void DopeSheet::fit()
{
    if (!isVisible() || viewport()->width() <= m_listWidth + 100) {
        m_fitPending = true;
        return;
    }
    m_fitPending = false;
    const double width = std::max(100, viewport()->width() - m_listWidth - 40);
    const double length = m_duration > 0 ? m_duration : 2.0;
    m_pixelsPerSecond = width / length;
    m_origin = -20.0 / m_pixelsPerSecond;
    if (m_graph)
        fitValues();
    viewport()->update();
}

void DopeSheet::setGraph(bool graph)
{
    if (graph == m_graph)
        return;
    m_graph = graph;
    // The selection carries over: keys become all their points, points their keys.
    if (graph) {
        pointsFromKeys();
        if (!m_valuesFitted)
            fitValues();
    } else {
        m_selection = keysOfPoints();
    }
    m_drag = Drag::None;
    m_grabbing = false;
    viewport()->update();
    emit graphChanged(graph);
}

QList<double> DopeSheet::keyTimes() const
{
    for (const Row& row : m_rows)
        if (row.kind == QLatin1String("summary"))
            return row.keys;
    return {};
}

void DopeSheet::layoutRows()
{
    m_visible.clear();
    const bool summaryOpen = !m_collapsed.contains(QStringLiteral("summary"));
    const auto matches = [this](const Row& row) {
        return m_filter.isEmpty() || row.label.contains(m_filter, Qt::CaseInsensitive);
    };
    for (int i = 0; i < m_rows.size(); ++i) {
        const Row& row = m_rows[i];
        if (row.kind == QLatin1String("summary")) {
            m_visible << i;
            continue;
        }
        if (!summaryOpen)
            continue;
        if (row.kind == QLatin1String("target")) {
            // Shown if it or one of its channels matches.
            bool shown = matches(row);
            for (int j = i + 1; !shown && j < m_rows.size() && m_rows[j].parent == i; ++j)
                shown = matches(m_rows[j]);
            if (shown)
                m_visible << i;
            continue;
        }
        const Row& target = m_rows[row.parent];
        const QString key = target.table + QString::number(target.row);
        if (!m_collapsed.contains(key) && (matches(row) || matches(target)))
            m_visible << i;
    }
    updateScrollBar();
    viewport()->update();
}

void DopeSheet::updateScrollBar()
{
    const int content = int(m_visible.size()) * RowHeight;
    const int page = std::max(0, viewport()->height() - RulerHeight);
    verticalScrollBar()->setRange(0, std::max(0, content - page));
    verticalScrollBar()->setPageStep(page);
    verticalScrollBar()->setSingleStep(RowHeight);
}

void DopeSheet::resizeEvent(QResizeEvent* event)
{
    QAbstractScrollArea::resizeEvent(event);
    if (m_fitPending)
        fit();
    updateScrollBar();
}

int DopeSheet::rowAt(int y) const
{
    if (y < RulerHeight)
        return -1;
    const int index = (y - RulerHeight + verticalScrollBar()->value()) / RowHeight;
    return index < m_visible.size() ? m_visible[index] : -1;
}

double DopeSheet::timeAt(double x) const
{
    return m_origin + (x - m_listWidth) / m_pixelsPerSecond;
}

double DopeSheet::xAt(double time) const
{
    return m_listWidth + (time - m_origin) * m_pixelsPerSecond;
}

QRect DopeSheet::keyArea() const
{
    return QRect(m_listWidth, RulerHeight, viewport()->width() - m_listWidth, viewport()->height() - RulerHeight);
}

QList<DopeSheet::Key> DopeSheet::keysOf(int index, double time) const
{
    QList<Key> keys;
    const Row& row = m_rows[index];
    const auto add = [&keys, time](const Row& channel) {
        for (const double key : channel.keys)
            if (std::abs(key - time) < SameKey)
                keys << Key{channel.channel, micros(key)};
    };
    if (row.kind == QLatin1String("channel")) {
        add(row);
    } else {
        for (int i = 0; i < m_rows.size(); ++i)
            if (m_rows[i].kind == QLatin1String("channel")
                && (row.kind == QLatin1String("summary") || m_rows[i].parent == index))
                add(m_rows[i]);
    }
    return keys;
}

bool DopeSheet::diamondAt(const QPoint& at, int* row, double* time) const
{
    const int index = rowAt(at.y());
    if (index < 0 || at.x() < m_listWidth)
        return false;
    for (const double key : m_rows[index].keys) {
        if (std::abs(xAt(key) - at.x()) <= Diamond + 2) {
            *row = index;
            *time = key;
            return true;
        }
    }
    return false;
}

void DopeSheet::paintEvent(QPaintEvent*)
{
    QPainter painter(viewport());
    painter.setRenderHint(QPainter::Antialiasing);
    const QPalette& pal = palette();
    const QRect area = viewport()->rect();
    const bool dark = pal.color(QPalette::Window).lightness() < 128;
    painter.fillRect(area, pal.color(QPalette::Base));

    // Past the animation's end, shaded.
    QColor shade = pal.color(QPalette::Text);
    shade.setAlphaF(0.05);
    const double end = xAt(m_duration);
    if (end < area.right())
        painter.fillRect(QRectF(std::max<double>(end, m_listWidth), RulerHeight, area.right() - end, area.height()), shade);
    const double start = xAt(0);
    if (start > m_listWidth)
        painter.fillRect(QRectF(m_listWidth, RulerHeight, start - m_listWidth, area.height()), shade);

    // Frame lines: a step that leaves room for labels.
    const double perFrame = m_pixelsPerSecond / m_frameRate;
    int step = 1;
    for (const int candidate : {1, 2, 5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000}) {
        step = candidate;
        if (candidate * perFrame >= 48)
            break;
    }
    const int firstFrame = int(std::floor(timeAt(m_listWidth) * m_frameRate / step)) * step;
    const int lastFrame = int(std::ceil(timeAt(area.width()) * m_frameRate));
    QColor grid = pal.color(QPalette::Text);
    grid.setAlphaF(0.07);

    // Rows: alternating fills across both columns, the summary tinted.
    const int scroll = verticalScrollBar()->value();
    for (int v = 0; v < m_visible.size(); ++v) {
        const int y = RulerHeight + v * RowHeight - scroll;
        if (y + RowHeight < RulerHeight || y > area.height())
            continue;
        const Row& row = m_rows[m_visible[v]];
        if (m_graph)
            break;
        QColor fill = pal.color(QPalette::Text);
        fill.setAlphaF(row.kind == QLatin1String("summary") ? 0.07 : row.kind == QLatin1String("target") ? 0.04 : (v % 2 ? 0.015 : 0.0));
        painter.fillRect(QRect(0, y, area.width(), RowHeight), fill);
    }
    painter.setPen(grid);
    for (int frame = firstFrame; frame <= lastFrame; frame += step) {
        const double x = xAt(frame / m_frameRate);
        if (x >= m_listWidth)
            painter.drawLine(QPointF(x, RulerHeight), QPointF(x, area.height()));
    }

    if (m_graph)
        paintGraph(painter);
    // Keys.
    const QColor keyColor = dark ? QColor(220, 220, 220) : QColor(90, 90, 90);
    const QColor selectedColor(255, 166, 0);
    painter.save();
    painter.setClipRect(m_graph ? QRect() : keyArea());
    for (int v = 0; !m_graph && v < m_visible.size(); ++v) {
        const int index = m_visible[v];
        const Row& row = m_rows[index];
        const double y = RulerHeight + v * RowHeight - scroll + RowHeight / 2.0;
        if (y + RowHeight < RulerHeight || y - RowHeight > area.height())
            continue;
        const bool gathered = row.kind != QLatin1String("channel");
        const double size = gathered ? Diamond - 0.5 : Diamond;
        for (const double key : row.keys) {
            const QList<Key> keys = keysOf(index, key);
            const bool selected = !keys.isEmpty()
                && std::all_of(keys.cbegin(), keys.cend(), [this](const Key& k) { return m_selection.contains(k); });
            double time = key;
            if (selected && m_drag == Drag::Move)
                time += m_moveOffset;
            const double x = xAt(time);
            if (x < m_listWidth - Diamond || x > area.width() + Diamond)
                continue;
            QPolygonF diamond({QPointF(x, y - size), QPointF(x + size, y), QPointF(x, y + size), QPointF(x - size, y)});
            QColor color = selected ? selectedColor : keyColor;
            if (gathered && !selected)
                color.setAlphaF(0.75);
            painter.setBrush(color);
            painter.setPen(QPen(dark ? QColor(0, 0, 0, 160) : QColor(255, 255, 255, 200), 1));
            painter.drawPolygon(diamond);
        }
    }
    painter.restore();

    // The box being drawn.
    if (m_drag == Drag::Box) {
        QColor fill = pal.color(QPalette::Highlight);
        fill.setAlphaF(0.18);
        painter.setPen(pal.color(QPalette::Highlight));
        painter.setBrush(fill);
        painter.drawRect(QRect(m_pressAt, m_dragAt).normalized());
    }

    // The channel list.
    const QRect list(0, RulerHeight, m_listWidth, area.height());
    painter.fillRect(list, pal.color(QPalette::Window));
    for (int v = 0; v < m_visible.size(); ++v) {
        const int y = RulerHeight + v * RowHeight - scroll;
        if (y + RowHeight < RulerHeight || y > area.height())
            continue;
        const Row& row = m_rows[m_visible[v]];
        if (rowSelected(m_visible[v])) {
            QColor chosen = pal.color(QPalette::Accent);
            chosen.setAlphaF(0.22);
            painter.fillRect(QRect(0, y, m_listWidth, RowHeight), chosen);
        }
        const int indent = 8 + row.depth * Indent;
        QRect text(indent + 14, y, m_listWidth - indent - 14 - 8, RowHeight);
        painter.setPen(pal.color(QPalette::Text));
        if (row.kind != QLatin1String("channel")) {
            // Disclosure triangle.
            const QString key = row.kind == QLatin1String("summary") ? QStringLiteral("summary") : row.table + QString::number(row.row);
            const bool open = !m_collapsed.contains(key);
            const QPointF c(indent + 5, y + RowHeight / 2.0);
            QPolygonF triangle = open ? QPolygonF({c + QPointF(-3.5, -2), c + QPointF(3.5, -2), c + QPointF(0, 2.5)})
                                      : QPolygonF({c + QPointF(-2, -3.5), c + QPointF(2.5, 0), c + QPointF(-2, 3.5)});
            painter.setBrush(pal.color(QPalette::PlaceholderText));
            painter.setPen(Qt::NoPen);
            painter.drawPolygon(triangle);
            painter.setPen(pal.color(QPalette::Text));
        }
        if (row.kind == QLatin1String("target")) {
            inspectorstyle::objectIcon(row.table).paint(&painter, QRect(text.left(), y + 4, 14, 14));
            text.setLeft(text.left() + 19);
        }
        QFont font = painter.font();
        font.setWeight(row.kind == QLatin1String("channel") ? QFont::Normal : QFont::DemiBold);
        painter.setFont(font);
        if (row.kind == QLatin1String("channel")) {
            // Interpolation, and a warning when the keys are shared.
            QPen curve(pal.color(QPalette::PlaceholderText), 1.4);
            painter.setPen(curve);
            painter.setBrush(Qt::NoBrush);
            drawInterpolation(painter, QRectF(m_listWidth - 22, y + 6, 12, 10), row.interpolation);
            text.setRight(m_listWidth - 28);
            if (!row.shared.isEmpty()) {
                inspectorstyle::symbol(QStringLiteral("exclamationmark.triangle.fill"))
                    .paint(&painter, QRect(m_listWidth - 42, y + 4, 14, 14));
                text.setRight(m_listWidth - 46);
            }
            painter.setPen(pal.color(QPalette::Text));
        }
        painter.drawText(text, Qt::AlignVCenter | Qt::AlignLeft,
                         painter.fontMetrics().elidedText(row.label, Qt::ElideRight, text.width()));
    }
    painter.setPen(pal.color(QPalette::Mid));
    painter.drawLine(m_listWidth, 0, m_listWidth, area.height());

    // The ruler.
    const QRect ruler(m_listWidth, 0, area.width() - m_listWidth, RulerHeight);
    painter.fillRect(QRect(0, 0, area.width(), RulerHeight), pal.color(QPalette::Window));
    painter.setPen(pal.color(QPalette::Mid));
    painter.drawLine(0, RulerHeight, area.width(), RulerHeight);
    // "+ Track" in the corner above the list.
    {
        const QRect button = trackButton();
        painter.setPen(Qt::NoPen);
        QColor fill = pal.color(QPalette::Text);
        fill.setAlphaF(0.06);
        painter.setBrush(fill);
        painter.drawRoundedRect(button, 5, 5);
        inspectorstyle::symbol(QStringLiteral("plus")).paint(&painter, QRect(button.left() + 6, button.center().y() - 6, 12, 12));
        painter.setPen(pal.color(QPalette::Text));
        painter.setFont(font());
        painter.drawText(button.adjusted(22, 0, 0, 0), Qt::AlignVCenter | Qt::AlignLeft, tr("Track"));
    }
    QFont small = font();
    small.setPointSizeF(small.pointSizeF() - theme::points(1));
    painter.setFont(small);
    painter.save();
    painter.setClipRect(ruler);
    for (int frame = firstFrame; frame <= lastFrame; frame += step) {
        const double x = xAt(frame / m_frameRate);
        painter.setPen(pal.color(QPalette::PlaceholderText));
        painter.drawLine(QPointF(x, RulerHeight - 6), QPointF(x, RulerHeight));
        painter.drawText(QRectF(x + 3, 0, 60, RulerHeight - 4), Qt::AlignLeft | Qt::AlignVCenter, QString::number(frame));
    }
    // The playhead: a line through the rows and its frame in the ruler.
    const QColor accent = pal.color(QPalette::Accent);
    const double x = xAt(m_time);
    if (x >= m_listWidth) {
        painter.setClipRect(QRect(m_listWidth, 0, area.width() - m_listWidth, area.height()));
        painter.setPen(QPen(accent, 1.5));
        painter.drawLine(QPointF(x, RulerHeight), QPointF(x, area.height()));
        const QString label = QString::number(std::lround(m_time * m_frameRate));
        const int w = painter.fontMetrics().horizontalAdvance(label) + 10;
        const QRectF box(x - w / 2.0, 3, w, RulerHeight - 6);
        painter.setPen(Qt::NoPen);
        painter.setBrush(accent);
        painter.drawRoundedRect(box, 4, 4);
        painter.setPen(Qt::white);
        painter.drawText(box, Qt::AlignCenter, label);
    }
    painter.restore();

    if (m_rows.size() <= 1) {
        painter.setPen(pal.color(QPalette::PlaceholderText));
        painter.setFont(font());
        const QString text = m_animation == 0 ? tr("No animation: choose one, make a new one, or add a track with + Track")
                                              : tr("No keys for the selected nodes. Select animated nodes, "
                                                   "turn off Only Selected, add a track with + Track, or key with I.");
        painter.drawText(keyArea().adjusted(12, RowHeight, -12, 0), Qt::AlignLeft | Qt::AlignTop | Qt::TextWordWrap, text);
    }
}

void DopeSheet::scrubTo(double x)
{
    const int frame = int(std::lround(std::max(0.0, timeAt(x)) * m_frameRate));
    m_controller.run(QStringLiteral("playback.set_time"), {{QStringLiteral("frame"), frame}});
}

void DopeSheet::zoom(double factor, double x)
{
    const double time = timeAt(x);
    m_pixelsPerSecond = std::clamp(m_pixelsPerSecond * factor, 2.0, 20000.0);
    m_origin = time - (x - m_listWidth) / m_pixelsPerSecond;
    viewport()->update();
}

void DopeSheet::selectBox(const QRect& box, bool add)
{
    if (!add)
        m_selection.clear();
    const double from = timeAt(box.left() - Diamond), to = timeAt(box.right() + Diamond);
    const int scroll = verticalScrollBar()->value();
    for (int v = 0; v < m_visible.size(); ++v) {
        const int y = RulerHeight + v * RowHeight - scroll + RowHeight / 2;
        if (y < box.top() - Diamond || y > box.bottom() + Diamond)
            continue;
        const int index = m_visible[v];
        for (const double key : m_rows[index].keys)
            if (key >= from && key <= to)
                for (const Key& k : keysOf(index, key))
                    m_selection.insert(k);
    }
}

QJsonArray DopeSheet::keysArgument() const
{
    QJsonArray keys;
    for (const Key& key : m_selection)
        keys.append(QJsonObject{{"channel", QString::number(key.first)}, {"time", key.second / 1e6}});
    return keys;
}

double DopeSheet::snapped(double offset, bool free) const
{
    return free ? offset : std::round(offset * m_frameRate) / m_frameRate;
}

void DopeSheet::finishMove(bool apply)
{
    const double offset = m_moveOffset;
    m_drag = Drag::None;
    m_grabbing = false;
    m_moveOffset = 0.0;
    if (apply && std::abs(offset) > SameKey && !m_selection.isEmpty()) {
        const QJsonArray keys = keysArgument();
        // The moved keys stay selected at their new times.
        QSet<Key> moved;
        for (const Key& key : std::as_const(m_selection))
            moved.insert({key.first, micros(std::max(0.0, key.second / 1e6 + offset))});
        m_selection = moved;
        m_controller.run(QStringLiteral("anim.move_keys"), {{"keys", keys}, {"offset", offset}});
    }
    viewport()->update();
}

void DopeSheet::deleteSelected()
{
    if (m_graph) {
        m_selection = keysOfPoints();
        m_points.clear();
    }
    if (m_selection.isEmpty())
        return;
    const QJsonArray keys = keysArgument();
    m_selection.clear();
    m_controller.run(QStringLiteral("anim.delete_keys"), {{"keys", keys}});
}

QList<quint64> DopeSheet::selectedChannels() const
{
    QList<quint64> channels;
    for (const Key& key : m_graph ? keysOfPoints() : m_selection)
        if (!channels.contains(key.first))
            channels << key.first;
    return channels;
}

void DopeSheet::interpolationMenu(const QPoint& global, QList<quint64> channels)
{
    if (channels.isEmpty())
        return;
    QMenu menu(this);
    menu.addSection(tr("Interpolation"));
    for (const auto& [kind, text] : {std::pair{QStringLiteral("step"), tr("Constant")},
                                     std::pair{QStringLiteral("linear"), tr("Linear")},
                                     std::pair{QStringLiteral("cubic"), tr("Bézier")}}) {
        menu.addAction(text, this, [this, channels, kind] {
            QJsonArray ids;
            for (const quint64 channel : channels)
                ids.append(QString::number(channel));
            m_controller.run(QStringLiteral("anim.set_interpolation"), {{"channels", ids}, {"interpolation", kind}});
        });
    }
    menu.exec(global);
}

void DopeSheet::mousePressEvent(QMouseEvent* event)
{
    const QPoint at = event->position().toPoint();
    if (m_grabbing) {
        if (m_graph)
            finishGraphMove(event->button() == Qt::LeftButton);
        else
            finishMove(event->button() == Qt::LeftButton);
        return;
    }
    if (m_drag == Drag::Handle) {
        finishHandle(false);
        return;
    }
    if (event->button() != Qt::LeftButton)
        return;
    m_pressAt = m_dragAt = at;
    m_pressAdds = event->modifiers() & Qt::ShiftModifier;
    if (std::abs(at.x() - m_listWidth) <= 3) {
        m_drag = Drag::Divider;
        return;
    }
    if (trackButton().contains(at)) {
        QMenu menu(this);
        addTrackMenu(&menu);
        menu.exec(viewport()->mapToGlobal(trackButton().bottomLeft()));
        return;
    }
    if (at.y() < RulerHeight && at.x() > m_listWidth) {
        m_drag = Drag::Scrub;
        scrubTo(at.x());
        return;
    }
    const int index = rowAt(at.y());
    if (at.x() < m_listWidth) {
        if (index < 0)
            return;
        const Row& row = m_rows[index];
        const int indent = 8 + row.depth * Indent;
        if (row.kind != QLatin1String("channel") && at.x() < indent + 14) {
            const QString key = row.kind == QLatin1String("summary") ? QStringLiteral("summary") : row.table + QString::number(row.row);
            if (!m_collapsed.remove(key))
                m_collapsed.insert(key);
            layoutRows();
            return;
        }
        // Rows choose as Finder's do: a click one row's keys, Command-click adds or removes a row,
        // Shift-click the rows from the last one clicked.
        const bool toggle = commandHeld(event->modifiers());
        const bool range = m_pressAdds && m_anchorRow >= 0 && m_visible.contains(m_anchorRow);
        if (toggle) {
            const bool selected = rowSelected(index);
            for (const Key& k : rowKeys(index)) {
                if (selected)
                    m_selection.remove(k);
                else
                    m_selection.insert(k);
            }
        } else if (range) {
            m_selection.clear();
            const qsizetype from = m_visible.indexOf(m_anchorRow), to = m_visible.indexOf(index);
            for (qsizetype v = std::min(from, to); v <= std::max(from, to); ++v)
                for (const Key& k : rowKeys(m_visible[v]))
                    m_selection.insert(k);
        } else {
            m_selection.clear();
            for (const Key& k : rowKeys(index))
                m_selection.insert(k);
        }
        if (!range)
            m_anchorRow = index;
        viewport()->update();
        return;
    }
    if (m_graph) {
        Handle handle;
        if (handleAt(at, &handle)) {
            m_handle = handle;
            m_drag = Drag::Handle;
            for (const Row& row : std::as_const(m_rows))
                if (row.channel == handle.channel)
                    for (qsizetype k = 0; k < row.keys.size(); ++k)
                        if (micros(row.keys[k]) == handle.key)
                            m_handleTangent = tangentOf(row, int(k), handle.component, handle.out);
            m_handleAligned = !(event->modifiers() & Qt::AltModifier);
            m_handleMoved = false;
            return;
        }
        Point point;
        if (pointAt(at, &point)) {
            const bool selected = m_points.contains(point);
            if (m_pressAdds && selected) {
                m_points.remove(point);
                m_drag = Drag::None;
            } else {
                if (!selected && !m_pressAdds)
                    m_points.clear();
                m_points.insert(point);
                m_drag = Drag::Move;
                m_moveOffset = 0.0;
                m_valueOffset = 0.0;
            }
        } else {
            m_drag = Drag::Box;
        }
        viewport()->update();
        return;
    }
    int row = -1;
    double time = 0;
    if (diamondAt(at, &row, &time) && (event->modifiers() & Qt::AltModifier)) {
        if (!m_pressAdds)
            m_selection.clear();
        selectColumn(time);
        viewport()->update();
        return;
    }
    if (diamondAt(at, &row, &time)) {
        const QList<Key> keys = keysOf(row, time);
        const bool selected = std::all_of(keys.cbegin(), keys.cend(), [this](const Key& k) { return m_selection.contains(k); });
        if (m_pressAdds && selected) {
            for (const Key& k : keys)
                m_selection.remove(k);
            m_drag = Drag::None;
        } else {
            if (!selected && !m_pressAdds)
                m_selection.clear();
            for (const Key& k : keys)
                m_selection.insert(k);
            m_drag = Drag::Move;
            m_moveOffset = 0.0;
        }
        viewport()->update();
        return;
    }
    m_drag = Drag::Box;
}

void DopeSheet::mouseMoveEvent(QMouseEvent* event)
{
    const QPoint at = event->position().toPoint();
    const bool free = event->modifiers() & Qt::ShiftModifier;
    if (m_grabbing) {
        m_drag = Drag::Move;
        m_moveOffset = snapped((at.x() - m_pressAt.x()) / m_pixelsPerSecond, free);
        if (m_graph)
            m_valueOffset = valueAt(at.y()) - valueAt(m_pressAt.y());
        viewport()->update();
        return;
    }
    switch (m_drag) {
    case Drag::Divider:
        m_listWidth = std::clamp(at.x(), 120, std::max(120, viewport()->width() - 120));
        viewport()->update();
        return;
    case Drag::Scrub:
        scrubTo(at.x());
        return;
    case Drag::Box:
        m_dragAt = at;
        viewport()->update();
        return;
    case Drag::Handle:
        dragHandle(at, event->modifiers() & Qt::AltModifier);
        return;
    case Drag::Move:
        // Pressing on a key only moves it once the pointer has travelled a little (in the graph,
        // up and down too: that changes values).
        if (m_moveOffset == 0.0
            && (m_graph ? (at - m_pressAt).manhattanLength() : std::abs(at.x() - m_pressAt.x())) < 3)
            return;
        m_moveOffset = snapped((at.x() - m_pressAt.x()) / m_pixelsPerSecond, free);
        if (m_moveOffset == 0.0)
            m_moveOffset = 1e-9; // dragging, though snapped back to where it was
        if (m_graph)
            m_valueOffset = valueAt(at.y()) - valueAt(m_pressAt.y());
        viewport()->update();
        return;
    case Drag::None:
        break;
    }
    viewport()->setCursor(std::abs(at.x() - m_listWidth) <= 3 ? Qt::SplitHCursor : Qt::ArrowCursor);
}

void DopeSheet::mouseReleaseEvent(QMouseEvent* event)
{
    if (m_grabbing)
        return;
    switch (m_drag) {
    case Drag::Box: {
        const QRect box = QRect(m_pressAt, event->position().toPoint()).normalized();
        if (box.width() < 3 && box.height() < 3) {
            if (!m_pressAdds) {
                m_selection.clear();
                m_points.clear();
            }
        } else if (m_graph) {
            selectPointsIn(box, m_pressAdds);
        } else {
            selectBox(box, m_pressAdds);
        }
        m_drag = Drag::None;
        viewport()->update();
        break;
    }
    case Drag::Move:
        if (m_graph)
            finishGraphMove(true);
        else
            finishMove(true);
        break;
    case Drag::Handle:
        finishHandle(true);
        break;
    default:
        m_drag = Drag::None;
    }
}

void DopeSheet::mouseDoubleClickEvent(QMouseEvent* event)
{
    const int index = rowAt(event->position().toPoint().y());
    if (index >= 0 && event->position().x() < m_listWidth && m_rows[index].kind == QLatin1String("target")) {
        const QString key = m_rows[index].table + QString::number(m_rows[index].row);
        if (!m_collapsed.remove(key))
            m_collapsed.insert(key);
        layoutRows();
        return;
    }
    mousePressEvent(event);
}

void DopeSheet::wheelEvent(QWheelEvent* event)
{
    const QPoint pixels = event->pixelDelta();
    const QPoint angle = event->angleDelta();
    const double x = event->position().x();
    const bool overGraph = m_graph && x > m_listWidth;
    if (overGraph && commandHeld(event->modifiers()) && (event->modifiers() & Qt::AltModifier)) {
        // Command-Option-wheel zooms the graph's values around the pointer.
        const double steps = (pixels.isNull() ? angle.y() / 120.0 : pixels.y() / 50.0);
        const double factor = std::pow(1.15, -steps);
        const double value = valueAt(event->position().y());
        m_valueBottom = value + (m_valueBottom - value) * factor;
        m_valueTop = value + (m_valueTop - value) * factor;
        viewport()->update();
        return;
    }
    if (commandHeld(event->modifiers())) {
        const double steps = (pixels.isNull() ? angle.y() / 120.0 : pixels.y() / 50.0);
        zoom(std::pow(1.15, steps), std::max<double>(x, m_listWidth));
        return;
    }
    if (overGraph && !(event->modifiers() & Qt::AltModifier)) {
        // Over the graph, scrolling moves the values up and down, and sideways through time.
        const double dy = pixels.isNull() ? angle.y() / 120.0 * 40 : pixels.y();
        const double per = (m_valueTop - m_valueBottom) / std::max(1, keyArea().height());
        m_valueBottom += dy * per;
        m_valueTop += dy * per;
        const double dx = pixels.isNull() ? angle.x() / 120.0 * 40 : pixels.x();
        m_origin -= dx / m_pixelsPerSecond;
        viewport()->update();
        return;
    }
    // Horizontal scrolling (or Option with the wheel) pans time.
    const bool option = event->modifiers() & Qt::AltModifier;
    const int horizontal = option ? (pixels.isNull() ? angle.y() : pixels.y()) : (pixels.isNull() ? angle.x() : pixels.x());
    if (horizontal != 0) {
        const double pixelsMoved = pixels.isNull() || option ? horizontal / 120.0 * 40 : horizontal;
        m_origin -= pixelsMoved / m_pixelsPerSecond;
        viewport()->update();
    }
    if (!option) {
        const int vertical = pixels.isNull() ? angle.y() / 120 * RowHeight * 2 : pixels.y();
        verticalScrollBar()->setValue(verticalScrollBar()->value() - vertical);
    }
    event->accept();
}

bool DopeSheet::event(QEvent* event)
{
    // The sheet's keys win over the window's shortcuts (G moves the gizmo, Delete the node) while
    // it has focus. Space still plays.
    if (event->type() == QEvent::ShortcutOverride) {
        auto* key = static_cast<QKeyEvent*>(event);
        switch (key->key()) {
        case Qt::Key_A:
        case Qt::Key_G:
        case Qt::Key_T:
        case Qt::Key_X:
        case Qt::Key_Delete:
        case Qt::Key_Backspace:
        case Qt::Key_Escape:
        case Qt::Key_Home:
        case Qt::Key_Return:
        case Qt::Key_Enter:
        case Qt::Key_K:
        case Qt::Key_BracketLeft:
        case Qt::Key_BracketRight:
            event->accept();
            return true;
        case Qt::Key_S:
            if (key->modifiers() & Qt::ShiftModifier) {
                event->accept();
                return true;
            }
            break;
        case Qt::Key_Tab:
            if (key->modifiers() & (Qt::MetaModifier | Qt::ControlModifier)) {
                event->accept();
                return true;
            }
            break;
        case Qt::Key_C:
        case Qt::Key_V:
            if (commandHeld(key->modifiers())) {
                event->accept();
                return true;
            }
            break;
        default:
            break;
        }
    }
    return QAbstractScrollArea::event(event);
}

bool DopeSheet::viewportEvent(QEvent* event)
{
    if (event->type() == QEvent::NativeGesture) {
        auto* gesture = static_cast<QNativeGestureEvent*>(event);
        if (gesture->gestureType() == Qt::ZoomNativeGesture) {
            zoom(1.0 + gesture->value(), std::max<double>(gesture->position().x(), m_listWidth));
            return true;
        }
    }
    if (event->type() == QEvent::ToolTip) {
        auto* help = static_cast<QHelpEvent*>(event);
        const QString text = tooltipAt(help->pos());
        if (text.isEmpty())
            QToolTip::hideText();
        else
            QToolTip::showText(help->globalPos(), text, viewport());
        return true;
    }
    return QAbstractScrollArea::viewportEvent(event);
}

QString DopeSheet::tooltipAt(const QPoint& at) const
{
    const int index = rowAt(at.y());
    if (index < 0)
        return {};
    const Row& row = m_rows[index];
    if (at.x() >= m_listWidth) {
        int r = -1;
        double time = 0;
        if (diamondAt(at, &r, &time))
            return tr("Frame %1 (%2 s)").arg(time * m_frameRate, 0, 'f', time * m_frameRate == std::round(time * m_frameRate) ? 0 : 2).arg(time, 0, 'f', 3);
        return {};
    }
    if (row.kind != QLatin1String("channel"))
        return row.kind == QLatin1String("target") ? tr("Click to choose its keys; Command-click adds, Shift-click the rows between.\nIts context menu adds tracks.") : QString();
    if (!row.shared.isEmpty() && at.x() >= m_listWidth - 44 && at.x() < m_listWidth - 26)
        return tr("Shares its keys with %1.\nEditing them gives this channel its own copy; its context menu shares them again.")
            .arg(row.shared.join(QStringLiteral(", ")));
    if (at.x() >= m_listWidth - 26) {
        const QString name = row.interpolation == QLatin1String("step") ? tr("Constant")
            : row.interpolation == QLatin1String("cubic")                ? tr("Bézier")
                                                                          : tr("Linear");
        return tr("%1 interpolation (T, or the context menu, to change)").arg(name);
    }
    return {};
}

void DopeSheet::keyPressEvent(QKeyEvent* event)
{
    const bool command = commandHeld(event->modifiers());
    switch (event->key()) {
    case Qt::Key_Tab:
        // Ctrl+Tab switches between the dope sheet and the graph, as in Blender.
        if (event->modifiers() & (Qt::MetaModifier | Qt::ControlModifier)) {
            setGraph(!m_graph);
            return;
        }
        break;
    case Qt::Key_A:
        if (m_graph) {
            if (event->modifiers() & Qt::AltModifier) {
                m_points.clear();
            } else {
                for (const int index : std::as_const(m_visible))
                    for (qsizetype k = 0; k < m_rows[index].keys.size(); ++k)
                        for (int c = 0; c < m_rows[index].width; ++c)
                            m_points.insert({{m_rows[index].channel, micros(m_rows[index].keys[k])}, c});
            }
            viewport()->update();
            return;
        }
        if (event->modifiers() & Qt::AltModifier) {
            m_selection.clear();
        } else {
            for (const int index : std::as_const(m_visible))
                if (m_rows[index].kind == QLatin1String("channel"))
                    for (const double key : m_rows[index].keys)
                        m_selection.insert({m_rows[index].channel, micros(key)});
        }
        viewport()->update();
        return;
    case Qt::Key_Escape:
        if (m_drag == Drag::Handle) {
            finishHandle(false);
            return;
        }
        if (m_grabbing || m_drag == Drag::Move) {
            if (m_graph)
                finishGraphMove(false);
            else
                finishMove(false);
        } else {
            m_selection.clear();
            m_points.clear();
        }
        viewport()->update();
        return;
    case Qt::Key_Return:
    case Qt::Key_Enter:
        if (m_grabbing) {
            if (m_graph)
                finishGraphMove(true);
            else
                finishMove(true);
        }
        return;
    case Qt::Key_G:
        if (m_graph ? !m_points.isEmpty() : !m_selection.isEmpty()) {
            m_grabbing = true;
            m_pressAt = viewport()->mapFromGlobal(QCursor::pos());
            m_moveOffset = 0.0;
            m_valueOffset = 0.0;
        }
        return;
    case Qt::Key_X:
    case Qt::Key_Delete:
    case Qt::Key_Backspace:
        deleteSelected();
        return;
    case Qt::Key_Home:
        fit();
        return;
    case Qt::Key_K: {
        const QList<Key> selected = m_selection.values();
        for (const Key& key : selected)
            selectColumn(key.second / 1e6);
        viewport()->update();
        return;
    }
    case Qt::Key_BracketLeft:
    case Qt::Key_BracketRight: {
        const bool before = event->key() == Qt::Key_BracketLeft;
        if (!(event->modifiers() & Qt::ShiftModifier))
            m_selection.clear();
        for (const Row& row : std::as_const(m_rows))
            if (row.kind == QLatin1String("channel"))
                for (const double key : row.keys)
                    if (before ? key < m_time - SameKey : key > m_time + SameKey)
                        m_selection.insert({row.channel, micros(key)});
        viewport()->update();
        return;
    }
    case Qt::Key_S:
        if (event->modifiers() & Qt::ShiftModifier) {
            snapMenu(QCursor::pos());
            return;
        }
        break;
    case Qt::Key_T:
        interpolationMenu(QCursor::pos(), selectedChannels());
        return;
    case Qt::Key_C:
        if (command) {
            m_clipboard = (m_graph ? keysOfPoints() : m_selection).values();
            return;
        }
        break;
    case Qt::Key_V:
        if (command && !m_clipboard.isEmpty()) {
            QJsonArray keys;
            for (const Key& key : std::as_const(m_clipboard))
                keys.append(QJsonObject{{"channel", QString::number(key.first)}, {"time", key.second / 1e6}});
            m_controller.run(QStringLiteral("anim.paste_keys"), {{"keys", keys}, {"at", m_time}});
            return;
        }
        break;
    default:
        break;
    }
    QAbstractScrollArea::keyPressEvent(event);
}

QList<DopeSheet::Key> DopeSheet::rowKeys(int index) const
{
    QList<Key> keys;
    for (const double key : m_rows[index].keys)
        keys << keysOf(index, key);
    return keys;
}

bool DopeSheet::rowSelected(int index) const
{
    const QList<Key> keys = rowKeys(index);
    return !keys.isEmpty() && std::all_of(keys.cbegin(), keys.cend(), [this](const Key& k) { return m_selection.contains(k); });
}

void DopeSheet::selectColumn(double time)
{
    for (int i = 0; i < m_rows.size(); ++i)
        if (m_rows[i].kind == QLatin1String("summary"))
            for (const Key& k : keysOf(i, time))
                m_selection.insert(k);
}

QRect DopeSheet::trackButton() const
{
    const int width = fontMetrics().horizontalAdvance(tr("Track")) + 30;
    return QRect(6, 3, width, RulerHeight - 6);
}

void DopeSheet::snapMenu(const QPoint& global)
{
    QMenu menu(this);
    menu.addSection(tr("Snap"));
    QAction* toPlayhead = menu.addAction(tr("Selection to Playhead"), this, [this] {
        // The earliest selected key lands on the playhead; the rest keep their spacing.
        double earliest = std::numeric_limits<double>::infinity();
        for (const Key& key : std::as_const(m_selection))
            earliest = std::min(earliest, key.second / 1e6);
        m_moveOffset = m_time - earliest;
        finishMove(true);
    });
    QAction* toFrames = menu.addAction(tr("Selection to Nearest Frames"), this, [this] {
        const QJsonArray keys = keysArgument();
        QSet<Key> snapped;
        for (const Key& key : std::as_const(m_selection))
            snapped.insert({key.first, micros(std::round(key.second / 1e6 * m_frameRate) / m_frameRate)});
        m_selection = snapped;
        m_controller.run(QStringLiteral("anim.snap_keys"), {{"keys", keys}});
    });
    QAction* playhead = menu.addAction(tr("Playhead to Selection"), this, [this] {
        double earliest = std::numeric_limits<double>::infinity();
        for (const Key& key : std::as_const(m_selection))
            earliest = std::min(earliest, key.second / 1e6);
        m_controller.run(QStringLiteral("playback.set_time"), {{QStringLiteral("time"), earliest}});
    });
    for (QAction* action : {toPlayhead, toFrames, playhead})
        action->setEnabled(!m_selection.isEmpty());
    menu.exec(global);
}

void DopeSheet::addTrackMenu(QMenu* menu, const QString& table, quint64 row)
{
    const QString json = mishmesh::toQString(mishmesh::timeline_tracks(
        m_controller.document(), rust::Str(table.toStdString()), row));
    const QJsonArray objects = QJsonDocument::fromJson(json.toUtf8()).array();
    if (objects.isEmpty()) {
        menu->addAction(tr("Select a node to add tracks to it"))->setEnabled(false);
        return;
    }
    for (const QJsonValue& object : objects) {
        const QString objectTable = object[QStringLiteral("table")].toString();
        const QString objectRow = QString::number(object[QStringLiteral("row")].toInteger());
        // One object lists its tracks right there; several, each in its own submenu.
        QMenu* into = objects.size() == 1 ? menu : menu->addMenu(inspectorstyle::objectIcon(objectTable),
                                                                 object[QStringLiteral("label")].toString());
        if (objects.size() == 1)
            into->addSection(object[QStringLiteral("label")].toString());
        for (const QJsonValue& track : object[QStringLiteral("tracks")].toArray()) {
            const QString property = track[QStringLiteral("property")].toString();
            const bool animated = track[QStringLiteral("animated")].toBool();
            QAction* action = into->addAction(track[QStringLiteral("label")].toString(), this, [this, objectTable, objectRow, property] {
                m_controller.run(QStringLiteral("anim.add_track"),
                                 {{"table", objectTable}, {"row", objectRow}, {"property", property}});
            });
            // Animated already: choosing it keys the current frame.
            action->setCheckable(true);
            action->setChecked(animated);
            if (animated)
                action->setToolTip(tr("Has a track: adds a key at the playhead"));
        }
        if (into->isEmpty())
            into->addAction(tr("Nothing to animate"))->setEnabled(false);
    }
}

void DopeSheet::contextMenuEvent(QContextMenuEvent* event)
{
    if (m_grabbing) {
        finishMove(false);
        return;
    }
    const QPoint at = viewport()->mapFrom(this, event->pos());
    const int index = rowAt(at.y());
    QMenu menu(this);
    if (index >= 0 && m_rows[index].kind == QLatin1String("target") && at.x() < m_listWidth) {
        const Row row = m_rows[index];
        addTrackMenu(menu.addMenu(tr("Add Track")), row.table, row.row);
        if (row.table == QLatin1String("Node"))
            menu.addAction(tr("Select Node in Scene"), this, [this, row] {
                m_controller.select({row.row}, DocumentController::Replace);
            });
        menu.addSeparator();
    }
    if (index >= 0 && m_rows[index].kind == QLatin1String("channel") && at.x() < m_listWidth) {
        const Row row = m_rows[index];
        auto* interpolation = menu.addMenu(tr("Interpolation"));
        for (const auto& [kind, text] : {std::pair{QStringLiteral("step"), tr("Constant")},
                                         std::pair{QStringLiteral("linear"), tr("Linear")},
                                         std::pair{QStringLiteral("cubic"), tr("Bézier")}}) {
            QAction* action = interpolation->addAction(text, this, [this, row, kind] {
                m_controller.run(QStringLiteral("anim.set_interpolation"),
                                 {{"channels", QJsonArray{QString::number(row.channel)}}, {"interpolation", kind}});
            });
            action->setCheckable(true);
            action->setChecked(row.interpolation == kind);
        }
        // Channels of the same kind whose keys this one could share (one entry per sampler).
        auto* share = menu.addMenu(tr("Share Keys With"));
        QList<quint64> samplers;
        for (const Row& other : std::as_const(m_rows)) {
            if (other.kind != QLatin1String("channel") || other.kindOf != row.kindOf || other.sampler == row.sampler
                || samplers.contains(other.sampler))
                continue;
            samplers << other.sampler;
            const QString name = other.parent >= 0 ? m_rows[other.parent].label + QStringLiteral(" · ") + other.label : other.label;
            share->addAction(name, this, [this, row, other] {
                m_controller.run(QStringLiteral("anim.assign_sampler"),
                                 {{"channel", QString::number(row.channel)}, {"sampler", QString::number(other.sampler)}});
            });
        }
        share->setEnabled(!share->isEmpty());
        if (share->isEmpty())
            share->setTitle(tr("Share Keys With (no listed channel of the same kind)"));
        QAction* own = menu.addAction(tr("Give Its Own Keys"), this, [this, row] {
            m_controller.run(QStringLiteral("anim.unshare"), {{"channel", QString::number(row.channel)}});
        });
        own->setEnabled(!row.shared.isEmpty());
        menu.addAction(tr("Clean Keys"), this, [this, row] {
            m_controller.run(QStringLiteral("anim.clean_keys"), {{"channels", QJsonArray{QString::number(row.channel)}}});
        });
        menu.addSeparator();
    }
    if (!m_selection.isEmpty()) {
        menu.addAction(tr("Snap…"), this, [this] { snapMenu(QCursor::pos()); });
        menu.addAction(tr("Interpolation…"), this, [this] { interpolationMenu(QCursor::pos(), selectedChannels()); });
        // Blender's Clean Keyframes, on the channels the selected keys belong to.
        menu.addAction(tr("Clean Keys"), this, [this] {
            QJsonArray channels;
            for (quint64 channel : selectedChannels())
                channels.append(QString::number(channel));
            m_controller.run(QStringLiteral("anim.clean_keys"), {{"channels", channels}});
        });
        menu.addAction(tr("Copy Keys"), this, [this] { m_clipboard = m_selection.values(); });
        menu.addAction(tr("Delete Keys"), this, &DopeSheet::deleteSelected);
    }
    if (!m_clipboard.isEmpty())
        menu.addAction(tr("Paste Keys at the Playhead"), this, [this] {
            QJsonArray keys;
            for (const Key& key : std::as_const(m_clipboard))
                keys.append(QJsonObject{{"channel", QString::number(key.first)}, {"time", key.second / 1e6}});
            m_controller.run(QStringLiteral("anim.paste_keys"), {{"keys", keys}, {"at", m_time}});
        });
    menu.addAction(tr("Frame All"), this, &DopeSheet::fit);
    menu.exec(event->globalPos());
}

// ---- The graph ----

namespace {

// A component's colour: X, Y, Z, W as red, green, blue, yellow (Blender's); one value plain;
// many (morph weights) around the colour wheel.
QColor componentColor(int component, int width, const QPalette& palette)
{
    if (width == 1)
        return palette.color(QPalette::Text);
    if (width <= 4) {
        static const QColor colors[] = {QColor(230, 80, 80), QColor(110, 190, 80), QColor(80, 140, 230),
                                        QColor(220, 190, 60)};
        return colors[component];
    }
    return QColor::fromHsvF(std::fmod(component * 0.61803, 1.0), 0.6, 0.9);
}

} // namespace

double DopeSheet::yAt(double value) const
{
    const QRect area = keyArea();
    const double span = m_valueTop - m_valueBottom;
    return area.bottom() - (value - m_valueBottom) / (span != 0 ? span : 1.0) * area.height();
}

double DopeSheet::valueAt(double y) const
{
    const QRect area = keyArea();
    return m_valueBottom + (area.bottom() - y) / std::max(1, area.height()) * (m_valueTop - m_valueBottom);
}

double DopeSheet::valueOf(const Row& row, int key, int component) const
{
    const qsizetype at = qsizetype(key) * row.width + component;
    return at < row.values.size() ? row.values[at] : 0.0;
}

void DopeSheet::fitValues()
{
    double low = std::numeric_limits<double>::infinity(), high = -low;
    for (const int index : std::as_const(m_visible)) {
        for (const double v : m_rows[index].values) {
            low = std::min(low, v);
            high = std::max(high, v);
        }
    }
    if (!std::isfinite(low)) {
        low = -1.0;
        high = 1.0;
    }
    const double margin = std::max((high - low) * 0.1, 0.05);
    m_valueBottom = low - margin;
    m_valueTop = high + margin;
    m_valuesFitted = true;
}

QPolygonF DopeSheet::curve(const Row& row, int component) const
{
    QPolygonF points;
    const qsizetype keys = row.keys.size();
    if (keys == 0 || row.width == 0)
        return points;
    const QRect area = keyArea();
    // Before the first key and after the last, the value holds.
    points << QPointF(area.left(), yAt(valueOf(row, 0, component)));
    for (qsizetype k = 0; k < keys; ++k) {
        const double t0 = row.keys[k];
        const double v0 = valueOf(row, int(k), component);
        points << QPointF(xAt(t0), yAt(v0));
        if (k + 1 == keys)
            break;
        const double t1 = row.keys[k + 1];
        const double v1 = valueOf(row, int(k + 1), component);
        if (row.interpolation == QLatin1String("step")) {
            points << QPointF(xAt(t1), yAt(v0));
            continue;
        }
        if (row.interpolation == QLatin1String("linear") && !row.rotation)
            continue;
        // Curved between keys: a rotation's angles as the core sampled them (its spherical
        // interpolation), or a cubic spline's Hermite curve.
        const double dt = t1 - t0;
        for (int i = 1; i < CurveSteps; ++i) {
            const double s = double(i) / CurveSteps;
            double value;
            if (row.rotation) {
                const qsizetype at = (k * (CurveSteps - 1) + (i - 1)) * row.width + component;
                value = at < row.curve.size() ? row.curve[at] : v0;
            } else {
                const double m0 = tangentOf(row, int(k), component, true);
                const double m1 = tangentOf(row, int(k + 1), component, false);
                const double s2 = s * s, s3 = s2 * s;
                value = (2 * s3 - 3 * s2 + 1) * v0 + (s3 - 2 * s2 + s) * dt * m0 + (-2 * s3 + 3 * s2) * v1
                    + (s3 - s2) * dt * m1;
            }
            points << QPointF(xAt(t0 + s * dt), yAt(value));
        }
    }
    points << QPointF(area.right(), yAt(valueOf(row, int(keys - 1), component)));
    return points;
}

void DopeSheet::paintGraph(QPainter& painter)
{
    const QPalette& pal = palette();
    const QRect area = keyArea();
    painter.save();
    painter.setClipRect(area);
    // Value lines with their numbers, a step leaving ~40 pixels between them.
    const double span = m_valueTop - m_valueBottom;
    const double raw = span / std::max(1.0, area.height() / 40.0);
    const double magnitude = std::pow(10.0, std::floor(std::log10(std::max(raw, 1e-9))));
    double step = magnitude;
    for (const double factor : {1.0, 2.0, 5.0, 10.0})
        if (magnitude * factor >= raw) {
            step = magnitude * factor;
            break;
        }
    QColor grid = pal.color(QPalette::Text);
    grid.setAlphaF(0.07);
    QFont small = font();
    small.setPointSizeF(small.pointSizeF() - theme::points(1));
    painter.setFont(small);
    for (double v = std::ceil(m_valueBottom / step) * step; v <= m_valueTop; v += step) {
        const double y = yAt(v);
        painter.setPen(std::abs(v) < step * 1e-6 ? pal.color(QPalette::Mid) : grid);
        painter.drawLine(QPointF(area.left(), y), QPointF(area.right(), y));
        painter.setPen(pal.color(QPalette::PlaceholderText));
        painter.drawText(QRectF(area.left() + 4, y - 14, 80, 13), Qt::AlignLeft | Qt::AlignBottom,
                         QString::number(v, 'g', 4));
    }
    // Curves, then their keys.
    const bool moving = m_drag == Drag::Move || m_grabbing;
    for (const int index : std::as_const(m_visible)) {
        const Row& row = m_rows[index];
        if (row.kind != QLatin1String("channel"))
            continue;
        for (int c = 0; c < row.width; ++c) {
            QColor color = componentColor(c, row.width, pal);
            painter.setPen(QPen(color, 1.5));
            painter.setBrush(Qt::NoBrush);
            painter.drawPolyline(curve(row, c));
            // Selected keys of Bézier curves show their handles.
            if (!moving) {
                QColor line = pal.color(QPalette::Text);
                line.setAlphaF(0.45);
                for (qsizetype k = 0; k < row.keys.size(); ++k) {
                    if (!m_points.contains({{row.channel, micros(row.keys[k])}, c}))
                        continue;
                    const QPointF key(xAt(row.keys[k]), yAt(valueOf(row, int(k), c)));
                    for (const bool out : {false, true}) {
                        QPointF handle;
                        if (!handlePoint(row, int(k), c, out, &handle))
                            continue;
                        painter.setPen(QPen(line, 1));
                        painter.drawLine(key, handle);
                        painter.setPen(QPen(pal.color(QPalette::Base), 1));
                        painter.setBrush(color.lighter(130));
                        painter.drawEllipse(handle, 3.5, 3.5);
                    }
                }
                painter.setBrush(Qt::NoBrush);
            }
            for (qsizetype k = 0; k < row.keys.size(); ++k) {
                const Point point{{row.channel, micros(row.keys[k])}, c};
                const bool selected = m_points.contains(point);
                double time = row.keys[k], value = valueOf(row, int(k), c);
                if (selected && moving) {
                    time += m_moveOffset;
                    value += m_valueOffset;
                }
                const QPointF at(xAt(time), yAt(value));
                painter.setPen(QPen(pal.color(QPalette::Base), 1));
                painter.setBrush(selected ? QColor(255, 166, 0) : color);
                painter.drawRect(QRectF(at.x() - 3.5, at.y() - 3.5, 7, 7));
            }
        }
    }
    painter.restore();
}

bool DopeSheet::pointAt(const QPoint& at, Point* point) const
{
    double best = 6.0;
    bool found = false;
    for (const int index : std::as_const(m_visible)) {
        const Row& row = m_rows[index];
        if (row.kind != QLatin1String("channel"))
            continue;
        for (qsizetype k = 0; k < row.keys.size(); ++k)
            for (int c = 0; c < row.width; ++c) {
                const double d = QLineF(at, QPointF(xAt(row.keys[k]), yAt(valueOf(row, int(k), c)))).length();
                if (d <= best) {
                    best = d;
                    *point = {{row.channel, micros(row.keys[k])}, c};
                    found = true;
                }
            }
    }
    return found;
}

void DopeSheet::selectPointsIn(const QRect& box, bool add)
{
    if (!add)
        m_points.clear();
    for (const int index : std::as_const(m_visible)) {
        const Row& row = m_rows[index];
        if (row.kind != QLatin1String("channel"))
            continue;
        for (qsizetype k = 0; k < row.keys.size(); ++k)
            for (int c = 0; c < row.width; ++c)
                if (box.contains(QPointF(xAt(row.keys[k]), yAt(valueOf(row, int(k), c))).toPoint()))
                    m_points.insert({{row.channel, micros(row.keys[k])}, c});
    }
}

QSet<DopeSheet::Key> DopeSheet::keysOfPoints() const
{
    QSet<Key> keys;
    for (const Point& point : m_points)
        keys.insert(point.first);
    return keys;
}

void DopeSheet::pointsFromKeys()
{
    m_points.clear();
    for (const Row& row : std::as_const(m_rows))
        if (row.kind == QLatin1String("channel"))
            for (const double key : row.keys)
                if (m_selection.contains({row.channel, micros(key)}))
                    for (int c = 0; c < row.width; ++c)
                        m_points.insert({{row.channel, micros(key)}, c});
}

void DopeSheet::finishGraphMove(bool apply)
{
    const double offset = m_moveOffset, change = m_valueOffset;
    m_drag = Drag::None;
    m_grabbing = false;
    m_moveOffset = 0.0;
    m_valueOffset = 0.0;
    if (!apply || m_points.isEmpty() || (std::abs(offset) <= SameKey && change == 0.0)) {
        viewport()->update();
        return;
    }
    // One undo step: the keys move in time, then the chosen values change.
    m_controller.beginInteraction(tr("Move Keys"));
    if (std::abs(offset) > SameKey) {
        QJsonArray keys;
        for (const Key& key : keysOfPoints())
            keys.append(QJsonObject{{"channel", QString::number(key.first)}, {"time", key.second / 1e6}});
        m_controller.run(QStringLiteral("anim.move_keys"), {{"keys", keys}, {"offset", offset}});
    }
    QJsonArray values;
    QSet<Point> moved;
    for (const Point& point : std::as_const(m_points)) {
        const Row* row = nullptr;
        for (const Row& r : std::as_const(m_rows))
            if (r.channel == point.first.first)
                row = &r;
        double value = 0;
        if (row)
            for (qsizetype k = 0; k < row->keys.size(); ++k)
                if (micros(row->keys[k]) == point.first.second)
                    value = valueOf(*row, int(k), point.second);
        const double time = std::max(0.0, point.first.second / 1e6 + offset);
        QJsonObject key{{"channel", QString::number(point.first.first)},
                        {"time", time},
                        {"component", point.second},
                        {"value", value + change}};
        if (row && row->rotation)
            key[QStringLiteral("part")] = QStringLiteral("euler");
        values.append(key);
        moved.insert({{point.first.first, micros(time)}, point.second});
    }
    if (change != 0.0)
        m_controller.run(QStringLiteral("anim.set_values"), {{"keys", values}});
    m_controller.endInteraction();
    m_points = moved;
    viewport()->update();
}

double DopeSheet::tangentOf(const Row& row, int key, int component, bool out) const
{
    if (m_drag == Drag::Handle && row.channel == m_handle.channel && component == m_handle.component
        && key < row.keys.size() && micros(row.keys[key]) == m_handle.key
        && (out == m_handle.out || m_handleAligned))
        return m_handleTangent;
    const QList<double>& tangents = out ? row.outTangents : row.inTangents;
    const qsizetype at = qsizetype(key) * row.width + component;
    return at < tangents.size() ? tangents[at] : 0.0;
}

bool DopeSheet::handlePoint(const Row& row, int key, int component, bool out, QPointF* at) const
{
    if (row.rotation || row.interpolation != QLatin1String("cubic"))
        return false;
    const int neighbour = out ? key + 1 : key - 1;
    if (neighbour < 0 || neighbour >= row.keys.size())
        return false;
    const double third = std::abs(row.keys[neighbour] - row.keys[key]) / 3.0;
    const double sign = out ? 1.0 : -1.0;
    *at = QPointF(xAt(row.keys[key] + sign * third),
                  yAt(valueOf(row, key, component) + sign * third * tangentOf(row, key, component, out)));
    return true;
}

bool DopeSheet::handleAt(const QPoint& at, Handle* handle) const
{
    double best = 6.0;
    bool found = false;
    for (const int index : std::as_const(m_visible)) {
        const Row& row = m_rows[index];
        if (row.kind != QLatin1String("channel"))
            continue;
        for (qsizetype k = 0; k < row.keys.size(); ++k)
            for (int c = 0; c < row.width; ++c) {
                if (!m_points.contains({{row.channel, micros(row.keys[k])}, c}))
                    continue;
                for (const bool out : {false, true}) {
                    QPointF point;
                    if (!handlePoint(row, int(k), c, out, &point))
                        continue;
                    const double d = QLineF(at, point).length();
                    if (d <= best) {
                        best = d;
                        *handle = {row.channel, micros(row.keys[k]), c, out};
                        found = true;
                    }
                }
            }
    }
    return found;
}

void DopeSheet::dragHandle(const QPoint& at, bool broken)
{
    m_handleAligned = !broken;
    m_handleMoved = true;
    for (const Row& row : std::as_const(m_rows)) {
        if (row.channel != m_handle.channel)
            continue;
        for (qsizetype k = 0; k < row.keys.size(); ++k) {
            if (micros(row.keys[k]) != m_handle.key)
                continue;
            // The slope from the key to the pointer, which stays on the handle's side.
            const double time = row.keys[k], value = valueOf(row, int(k), m_handle.component);
            const double run = std::max(m_handle.out ? timeAt(at.x()) - time : time - timeAt(at.x()), 1e-4);
            const double rise = m_handle.out ? valueAt(at.y()) - value : value - valueAt(at.y());
            m_handleTangent = rise / run;
        }
    }
    viewport()->update();
}

void DopeSheet::finishHandle(bool apply)
{
    const Handle handle = m_handle;
    const bool aligned = m_handleAligned;
    const double tangent = m_handleTangent;
    m_drag = Drag::None;
    viewport()->update();
    if (!apply || !m_handleMoved)
        return;
    QJsonArray keys;
    for (const bool out : {false, true}) {
        if (out != handle.out && !aligned)
            continue;
        keys.append(QJsonObject{{"channel", QString::number(handle.channel)},
                                {"time", handle.key / 1e6},
                                {"component", handle.component},
                                {"value", tangent},
                                {"part", out ? QStringLiteral("out") : QStringLiteral("in")}});
    }
    m_controller.run(QStringLiteral("anim.set_values"), {{"keys", keys}});
}
