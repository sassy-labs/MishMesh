#pragma once

#include "FloatingPalette.hpp"

#include <QPointer>

class QToolBar;

// The tool shelf (ADR-0031): a translucent palette floating over the views' left edge, below the
// view label.
class ToolShelf final : public FloatingPalette
{
    Q_OBJECT

public:
    // `window` is the main window it belongs to, `anchor` the area whose left edge it sits on.
    ToolShelf(QWidget* window, QWidget* anchor);

    QToolBar* toolBar() const { return m_toolBar; }
    // Sizes it to the tools shown and puts it in place again.
    void fit();
    // After the mode's tools change: shown if it has any, sized to them.
    void refresh();

protected:
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    void reposition();
    void follow();
    bool hasTools() const;

    QPointer<QWidget> m_anchor;
    QToolBar* m_toolBar;
    // The main window has been shown once.
    bool m_ready = false;
};
