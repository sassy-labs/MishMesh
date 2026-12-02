#pragma once

#include <QElapsedTimer>
#include <QTimer>
#include <QWidget>

class DocumentController;
class DopeSheet;
class QComboBox;
class QLabel;
class QLineEdit;
class QSpinBox;
class QToolButton;
class SegmentedControl;

// The timeline (ADR-0016, ADR-0025): its controls go in the bottom panel's header (which
// animation plays, New Animation, first frame, previous key, play/pause, next key, last frame,
// the frame and time, Only Selected and a name filter) and its body is the dope sheet of the
// active animation's channels. Scrubbing and playing change editor state only, never the
// document; while playing, a timer moves the time along in real time and loops at the end.
class TimelinePanel final : public QWidget
{
    Q_OBJECT

public:
    explicit TimelinePanel(DocumentController& controller, QWidget* parent = nullptr);

    // The controls, for the panel's owner to place in its header.
    QWidget* controls() const { return m_controls; }
    // Shows the graph instead of the dope sheet, or back.
    void setGraph(bool graph);

private:
    // After a document is opened or replaced: lists its animations and shows the first.
    void populate();
    // Brings the animation list up to date.
    void listAnimations();
    // Shows the playback state; with `sheet`, the dope sheet's rows again too.
    void refresh(bool sheet);
    void tick();
    // The keyboard's media keys and Control Center (see MediaKeys).
    void installMediaKeys();
    // Tells the system's Now Playing what plays, when that changed (or with `force`).
    void updateNowPlaying(bool force);
    void setFrame(int frame);
    // The next (or previous) key's frame from the current one, if any.
    void stepKey(bool forward);
    // The active animation's length in seconds, 0 for the rest pose.
    float duration() const;

    DocumentController& m_controller;
    QWidget* m_controls;
    QComboBox* m_animation;
    QToolButton* m_play;
    QSpinBox* m_frame;
    QLabel* m_time;
    SegmentedControl* m_view;
    QToolButton* m_onlySelected;
    QLineEdit* m_filter;
    DopeSheet* m_sheet;
    quint64 m_shownAnimation = ~0ull;
    QTimer m_timer;
    // While playing: real time since the time was `m_startTime`.
    QElapsedTimer m_clock;
    // What Now Playing was last told.
    bool m_reportedActive = false;
    bool m_reportedPlaying = false;
    quint64 m_reportedAnimation = 0;
    float m_reportedTime = -1.0f;
    float m_startTime = 0.0f;
    bool m_playing = false;
};
