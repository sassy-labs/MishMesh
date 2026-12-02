#pragma once

#include <QDateTime>
#include <QString>
#include <QTimer>
#include <QWidget>

class DocumentController;
class QToolButton;

// The toolbar's activity view, after Xcode's: the document's name and what it holds on the left,
// on the right what's going on (Ready, a running task with its progress along the bottom edge
// and a button to stop it, or how the last task ended and when).
class StatusPanel final : public QWidget
{
    Q_OBJECT

public:
    explicit StatusPanel(DocumentController& controller, QWidget* parent = nullptr);

    QSize sizeHint() const override;
    QSize minimumSizeHint() const override;

protected:
    void paintEvent(QPaintEvent* event) override;
    void resizeEvent(QResizeEvent* event) override;
    bool event(QEvent* event) override;

private:
    void refreshName();
    void refreshStats();
    QString status() const;
    QString details() const;

    DocumentController& m_controller;
    QToolButton* m_cancel;
    QTimer m_statsTimer;
    QString m_name;
    // A short line ("2 meshes · 3,624 triangles · 1.2 MB") and the full counts for the tooltip.
    QString m_stats;
    QString m_allStats;
    // How the last task ended, and when; empty while none has.
    QString m_ended;
    QString m_failure;
    QDateTime m_endedAt;
};
