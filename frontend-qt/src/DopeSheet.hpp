#pragma once

#include <QAbstractScrollArea>
#include <QJsonArray>
#include <QJsonObject>
#include <QList>
#include <QPair>
#include <QSet>
#include <QStringList>

class DocumentController;
class QPainter;

// The timeline's dope sheet (ADR-0025): the active animation's channels down the left (a summary,
// each target, each animated property) and their keys as diamonds along a time ruler, with the
// playhead through every row. The core builds the rows (`timeline_sheet`); this draws them in one
// widget, so the list and the keys share rows and scrolling.
//
// Time: dragging in the ruler scrubs; the wheel scrolls rows, Command-wheel or a pinch zooms time
// around the pointer, horizontal scrolling or Option-wheel pans, Home fits the animation.
// Keys: clicking selects (Shift adds or removes; a summary or target diamond stands for the keys it
// gathers), Option-click selects the column (every listed key at that time), dragging empty space
// draws a box, dragging selected keys or G moves them snapped to frames (Shift: unsnapped),
// Delete, Command-Backspace or X deletes, T sets interpolation, A selects all, Option-A or Escape
// none, K the columns of the selected keys, [ and ] the keys before and after the playhead,
// Command-C and Command-V copy and paste at the playhead, and Shift-S snaps: the selection to the
// playhead (keeping its spacing, for lining animations of several nodes up), to the nearest
// frames, or the playhead to the selection.
// Rows select as Finder's do: a click chooses a row's keys, Command-click adds or removes one,
// Shift-click the rows between. "+ Track" above the list adds a track for the selected objects (a
// node's transform, or with KHR_animation_pointer a material, light or camera property); a
// target's context menu adds one for it. A channel's context menu sets its interpolation and
// shares its keys with another channel, or gives it its own; shared channels carry a warning whose
// tooltip says editing copies them.
class DopeSheet final : public QAbstractScrollArea
{
    Q_OBJECT

signals:
    void graphChanged(bool graph);

public:
    explicit DopeSheet(DocumentController& controller, QWidget* parent = nullptr);

    // The core's sheet (see `mishmesh_runtime::sheet::sheet`), the time in seconds and frames per
    // second.
    void setSheet(const QJsonObject& sheet, float time, float frameRate);
    // Moves the playhead only.
    void setTime(float time);
    void setFilter(const QString& text);
    // Fits the animation's length into the key area (Home), and in the graph its values too.
    void fit();
    // The graph: each listed property's components as curves of value over time, instead of
    // diamonds (Blender's Graph Editor; Ctrl+Tab switches, as in Blender).
    void setGraph(bool graph);
    bool isGraph() const { return m_graph; }
    // The times of the listed keys, sorted, for stepping between them.
    QList<double> keyTimes() const;

protected:
    void paintEvent(QPaintEvent* event) override;
    void resizeEvent(QResizeEvent* event) override;
    void mousePressEvent(QMouseEvent* event) override;
    void mouseMoveEvent(QMouseEvent* event) override;
    void mouseReleaseEvent(QMouseEvent* event) override;
    void mouseDoubleClickEvent(QMouseEvent* event) override;
    void wheelEvent(QWheelEvent* event) override;
    void keyPressEvent(QKeyEvent* event) override;
    void contextMenuEvent(QContextMenuEvent* event) override;
    bool viewportEvent(QEvent* event) override;
    bool event(QEvent* event) override;

private:
    struct Row {
        QString kind; // summary, target, channel
        int depth = 0;
        QString label;
        QList<double> keys;
        QString table;
        quint64 row = 0;
        quint64 channel = 0;
        quint64 sampler = 0;
        QString interpolation;
        QString kindOf;
        QStringList shared;
        // For the graph: values per key (`width` each), and a cubic spline's tangents. Rotations
        // come as XYZ Euler degrees, with `curve` holding the samples between keys.
        int width = 0;
        bool rotation = false;
        QList<double> values;
        QList<double> inTangents;
        QList<double> outTangents;
        QList<double> curve;
        // The target a channel belongs to (its index in m_rows), or -1.
        int parent = -1;
    };
    // A key: its channel and its time in microseconds (so equal times compare equal).
    using Key = QPair<quint64, qint64>;
    // A point of the graph: a key and which of its values.
    using Point = QPair<Key, int>;
    // A Bézier handle: a key's component, and which side.
    struct Handle {
        quint64 channel = 0;
        qint64 key = 0;
        int component = 0;
        bool out = true;
    };
    enum class Drag { None, Scrub, Box, Move, Divider, Handle };

    void layoutRows();
    void updateScrollBar();
    int rowAt(int y) const;
    double timeAt(double x) const;
    double xAt(double time) const;
    QRect keyArea() const;
    // The keys a row's diamond at `time` stands for.
    QList<Key> keysOf(int row, double time) const;
    // The diamond under the point: its row and time.
    bool diamondAt(const QPoint& at, int* row, double* time) const;
    void scrubTo(double x);
    void zoom(double factor, double x);
    void selectBox(const QRect& box, bool add);
    // The selected keys as the commands take them, moved by `offset` seconds.
    QJsonArray keysArgument() const;
    double snapped(double offset, bool free) const;
    void finishMove(bool apply);
    void deleteSelected();
    void interpolationMenu(const QPoint& global, QList<quint64> channels);
    QList<quint64> selectedChannels() const;
    // Tooltips for the warning and interpolation symbols on channel rows.
    QString tooltipAt(const QPoint& at) const;
    // All of a row's keys, and whether they're all selected.
    QList<Key> rowKeys(int row) const;
    bool rowSelected(int row) const;
    // Selects every listed key at `time` (a column).
    void selectColumn(double time);
    // Shift-S: snapping the selection or the playhead.
    void snapMenu(const QPoint& global);
    // Tracks to add, for the selected objects or the one `table` row `row`.
    void addTrackMenu(QMenu* menu, const QString& table = {}, quint64 row = 0);
    QRect trackButton() const;

    // The graph.
    void paintGraph(QPainter& painter);
    double yAt(double value) const;
    double valueAt(double y) const;
    void fitValues();
    // The value of `row`'s key `key`, component `component`.
    double valueOf(const Row& row, int key, int component) const;
    // The row's curve of a component, sampled between keys, in the graph's pixels.
    QPolygonF curve(const Row& row, int component) const;
    bool pointAt(const QPoint& at, Point* point) const;
    void selectPointsIn(const QRect& box, bool add);
    void finishGraphMove(bool apply);
    // A cubic spline key's tangent on one side (value per second), as the handle being dragged
    // sets it.
    double tangentOf(const Row& row, int key, int component, bool out) const;
    // Where a handle is drawn: a third of the way to the neighbouring key, along the tangent.
    bool handlePoint(const Row& row, int key, int component, bool out, QPointF* at) const;
    bool handleAt(const QPoint& at, Handle* handle) const;
    void dragHandle(const QPoint& at, bool broken);
    void finishHandle(bool apply);
    // Points as keys, and keys as all their points.
    QSet<Key> keysOfPoints() const;
    void pointsFromKeys();

    DocumentController& m_controller;
    QList<Row> m_rows;
    // Indexes into m_rows of the rows shown (expanded and matching the filter).
    QList<int> m_visible;
    QSet<QString> m_collapsed;
    QString m_filter;
    quint64 m_animation = 0;
    double m_duration = 0.0;
    double m_time = 0.0;
    double m_frameRate = 30.0;
    // The key area's left edge in seconds, and how many pixels a second spans.
    double m_origin = -0.1;
    double m_pixelsPerSecond = 120.0;
    int m_listWidth = 220;
    // Fitting waits until the sheet has its width.
    bool m_fitPending = true;
    QSet<Key> m_selection;
    QList<Key> m_clipboard;

    Drag m_drag = Drag::None;
    bool m_grabbing = false; // G: moving follows the pointer until a click
    QPoint m_pressAt;
    QPoint m_dragAt;
    double m_moveOffset = 0.0;
    bool m_pressAdds = false;
    // The row a Shift-click selects from.
    int m_anchorRow = -1;

    bool m_graph = false;
    // The values at the key area's bottom and top.
    double m_valueBottom = -1.0;
    double m_valueTop = 1.0;
    bool m_valuesFitted = false;
    QSet<Point> m_points;
    double m_valueOffset = 0.0;
    // The handle being dragged, the tangent it sets, and whether the other side follows
    // (aligned, as Blender's handles; Option breaks them).
    Handle m_handle;
    double m_handleTangent = 0.0;
    bool m_handleAligned = true;
    bool m_handleMoved = false;
};
