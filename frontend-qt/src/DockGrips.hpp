#pragma once

#include <QObject>
#include <QPoint>
#include <QPointer>
#include <QVector>

class QDockWidget;
class QMainWindow;

// Wider grips on the side panels' edges. The line between a panel and the views is a 1-pixel
// separator, which Qt lets you grab only on that pixel: here anything within a few points of it
// grabs it (the cursor shows so) and drags the panel's size. Installed on the application, since
// the views are native windows of their own that get the pointer's events beside the line.
class DockGrips final : public QObject
{
    Q_OBJECT

public:
    explicit DockGrips(QMainWindow* window);

    // The panel's edge facing the views is grabbed: a right panel's left edge, a left panel's
    // right edge, a bottom panel's top edge.
    void add(QDockWidget* dock, Qt::DockWidgetArea area);

protected:
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    struct Grip
    {
        QPointer<QDockWidget> dock;
        Qt::DockWidgetArea area;
    };
    // The grip within reach of a point on screen, or -1.
    int gripAt(const QPoint& global) const;
    void setCursorShown(int grip);

    QMainWindow* m_window;
    QVector<Grip> m_grips;
    int m_hovered = -1;
    int m_dragged = -1;
    QPoint m_start;
    int m_startSize = 0;
};
