#pragma once

#include <QIcon>
#include <QList>
#include <QWidget>

// A row of mutually exclusive choices drawn as one rounded track, the chosen one a raised thumb: the
// toolbar's gizmo modes. Each segment shows an icon (or its text, where there's none) and a
// tooltip.
class SegmentedControl final : public QWidget
{
    Q_OBJECT

public:
    explicit SegmentedControl(QWidget* parent = nullptr);

    void addSegment(const QIcon& icon, const QString& text, const QString& toolTip);
    int currentIndex() const { return m_current; }
    void setCurrentIndex(int index);
    // A disabled segment is drawn faded and ignores clicks.
    void setSegmentEnabled(int index, bool enabled);

    QSize sizeHint() const override;

signals:
    // Only for clicks; setCurrentIndex doesn't emit it.
    void activated(int index);

protected:
    void paintEvent(QPaintEvent* event) override;
    void mousePressEvent(QMouseEvent* event) override;
    void mouseMoveEvent(QMouseEvent* event) override;
    void leaveEvent(QEvent* event) override;
    bool event(QEvent* event) override;

private:
    struct Segment
    {
        QIcon icon;
        QString text;
        QString toolTip;
        bool enabled = true;
    };
    QRect segmentRect(int index) const;
    int segmentAt(const QPoint& at) const;

    QList<Segment> m_segments;
    int m_current = -1;
    int m_hovered = -1;
};
