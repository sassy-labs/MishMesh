#pragma once

#include "FloatingPalette.hpp"

#include <QPointer>

class QLabel;
class QStackedWidget;

// The tool in use's settings (a brush's radius and strength, proportional editing's falloff and
// radius), in a small palette to the right of the tool shelf, titled with the tool. Hidden while
// the tool in use has none.
class ToolOptions final : public FloatingPalette
{
    Q_OBJECT

public:
    ToolOptions(QWidget* window, QWidget* shelf);

    // A page of settings it can show.
    void addPage(QWidget* page);
    // Shows `page`, titled; a null page hides the palette.
    void showPage(QWidget* page, const QString& title);
    // Gives the keyboard back to the main window, after a setting is changed.
    void giveBackKeyboard();

protected:
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    void follow();
    void place();

    QPointer<QWidget> m_shelf;
    QLabel* m_title;
    QStackedWidget* m_pages;
    QWidget* m_page = nullptr;
};
