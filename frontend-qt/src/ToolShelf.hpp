#pragma once

#include <QPointer>
#include <QWidget>

class QToolBar;

// The tool shelf (ADR-0031): a translucent palette floating over the views' left edge, below the
// view label. It's a window of its own, as only a window can be drawn over the views' native
// surfaces: on macOS a child window on a blurred material, elsewhere a translucent panel.
class ToolShelf final : public QWidget
{
    Q_OBJECT

public:
    // `window` is the main window it belongs to, `anchor` the area whose left edge it sits on.
    ToolShelf(QWidget* window, QWidget* anchor);

    QToolBar* toolBar() const { return m_toolBar; }
    // Sizes it to the tools shown and puts it in place again.
    void fit();

protected:
    bool eventFilter(QObject* watched, QEvent* event) override;
    void paintEvent(QPaintEvent* event) override;
    void showEvent(QShowEvent* event) override;

private:
    void reposition();
    void follow();

    QWidget* m_window;
    QPointer<QWidget> m_anchor;
    QToolBar* m_toolBar;
};
