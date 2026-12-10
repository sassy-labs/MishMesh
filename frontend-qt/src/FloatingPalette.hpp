#pragma once

#include <QWidget>

// A small translucent palette floating over the views (the tool shelf, the tool options): a
// window of its own, as only a window can be drawn over the views' native surfaces. On macOS a
// child window of the main window on a blurred material, elsewhere a translucent rounded panel.
class FloatingPalette : public QWidget
{
    Q_OBJECT

public:
    // `takesFocus`: whether it has fields to type into; otherwise clicking it leaves the keyboard
    // with the main window.
    FloatingPalette(QWidget* window, bool takesFocus);

    static constexpr int Radius = 11;

protected:
    void paintEvent(QPaintEvent* event) override;
    void showEvent(QShowEvent* event) override;

    QWidget* m_window;
};
