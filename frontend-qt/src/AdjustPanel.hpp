#pragma once

#include <QDoubleSpinBox>
#include <QFrame>
#include <QJsonObject>
#include <QPointer>

class DocumentController;
class QLabel;
class QToolButton;
class QVBoxLayout;

// A number field that reads and shows values as the core does (ADR-0049): lengths with units and
// arithmetic ("5cm", "0.1*2", "1m 20cm"), angles in degrees, factors as percentages, counts
// whole.
class ValueField final : public QDoubleSpinBox
{
    Q_OBJECT

public:
    // `kind`: length, count, factor, angle, scale (one of its three factors) or vector (one of
    // its three lengths).
    explicit ValueField(const QString& kind, QWidget* parent = nullptr);

    QString textFromValue(double value) const override;
    double valueFromText(const QString& text) const override;
    QValidator::State validate(QString& text, int& position) const override;
    void fixup(QString& text) const override;

private:
    std::string m_kind;
};

// Adjust Last Operation (ADR-0049), after Blender's F9 panel: the last operation's parameters,
// such as a bevel's width or a new cube's size, in a small panel at the bottom left of the
// active view. Changing one undoes the operation and runs it again, as one undo step. It shows
// whenever there is a last operation to adjust (any other change ends that), folds down to its
// title, and its × hides it until the next operation.
//
// Widgets can't sit over the viewport's native view, so it's a frameless tool window that keeps
// to the view's corner as the main window moves or resizes.
class AdjustPanel final : public QFrame
{
    Q_OBJECT

public:
    AdjustPanel(DocumentController& controller, QWidget* window);

    // The view whose corner it sits in.
    void setAnchor(QWidget* view);
    // Reads the last operation again: shows, updates or hides the panel.
    void refresh();
    // Edit → Adjust Last Operation (F9): shows the panel, even after its ×, and puts the cursor
    // in its first field.
    void focusFirstField();
    // A window over the anchor's left edge it moves right of, rather than cover (the tool shelf).
    void setObstacle(QWidget* obstacle);
    // Places it at the anchor's corner again.
    void reposition();

protected:
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    void rebuild(const QJsonObject& operation);
    void updateValues(const QJsonObject& args);
    void adjust(const QString& name, const QJsonValue& value);
    void setCollapsed(bool collapsed);
    bool shouldShow() const;

    DocumentController& m_controller;
    QWidget* m_window;
    QPointer<QWidget> m_anchor;
    QPointer<QWidget> m_obstacle;
    QToolButton* m_title;
    QWidget* m_fields;
    QVBoxLayout* m_fieldLayout;
    // The operation shown: its id and the params the fields were built for.
    QJsonObject m_operation;
    // The × was clicked for this operation (its id and arguments).
    QJsonObject m_dismissed;
    bool m_collapsed = false;
};
