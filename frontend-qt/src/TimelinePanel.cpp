#include "TimelinePanel.hpp"

#include "MediaKeys.hpp"

#include "DocumentController.hpp"
#include "DopeSheet.hpp"
#include "InspectorStyle.hpp"
#include "SegmentedControl.hpp"

#include <QComboBox>
#include <QGuiApplication>
#include <QHBoxLayout>
#include <QShortcut>
#include <QIcon>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLabel>
#include <QLineEdit>
#include <QSignalBlocker>
#include <QSpinBox>
#include <QToolButton>
#include <QVBoxLayout>

#include <cmath>
#include <optional>

TimelinePanel::TimelinePanel(DocumentController& controller, QWidget* parent)
    : QWidget(parent)
    , m_controller(controller)
    , m_controls(new QWidget(this))
    , m_animation(new QComboBox(m_controls))
    , m_play(new QToolButton(m_controls))
    , m_frame(new QSpinBox(m_controls))
    , m_time(new QLabel(m_controls))
    , m_view(new SegmentedControl(m_controls))
    , m_onlySelected(new QToolButton(m_controls))
    , m_filter(new QLineEdit(m_controls))
    , m_sheet(new DopeSheet(controller, this))
{
    const auto button = [this](const QString& icon, const QString& tip) {
        auto* b = new QToolButton(m_controls);
        inspectorstyle::flat(b);
        b->setIconSize(QSize(14, 14));
        b->setIcon(inspectorstyle::symbol(icon));
        b->setToolTip(tip);
        return b;
    };
    m_animation->setSizeAdjustPolicy(QComboBox::AdjustToContents);
    m_animation->setToolTip(tr("The animation the timeline shows and plays"));
    auto* add = button(QStringLiteral("plus"), tr("New Animation"));
    auto* first = button(QStringLiteral("backward.end.fill"), tr("First Frame"));
    auto* previous = button(QStringLiteral("arrowtriangle.left.fill"), tr("Previous Key"));
    inspectorstyle::flat(m_play);
    m_play->setIconSize(QSize(14, 14));
    m_play->setToolTip(tr("Play/Pause (Space)"));
    auto* next = button(QStringLiteral("arrowtriangle.right.fill"), tr("Next Key"));
    auto* last = button(QStringLiteral("forward.end.fill"), tr("Last Frame"));
    m_frame->setToolTip(tr("Frame"));
    m_frame->setButtonSymbols(QAbstractSpinBox::NoButtons);
    m_frame->setAlignment(Qt::AlignRight);
    m_frame->setRange(0, 1000000);
    m_frame->setMinimumWidth(m_frame->fontMetrics().horizontalAdvance(QStringLiteral("00000")) + 12);
    m_time->setMinimumWidth(m_time->fontMetrics().horizontalAdvance(QStringLiteral("00.00 s")));
    m_time->setForegroundRole(QPalette::PlaceholderText);
    // Only the selected nodes' channels (and their materials', lights' and cameras'), as Blender's
    // Only Show Selected; on by default.
    inspectorstyle::flat(m_onlySelected);
    m_onlySelected->setCheckable(true);
    m_onlySelected->setChecked(true);
    m_onlySelected->setIconSize(QSize(14, 14));
    m_onlySelected->setIcon(inspectorstyle::symbol(QStringLiteral("cursorarrow.rays")));
    m_onlySelected->setToolTip(tr("Only Selected: list only the selected nodes' channels"));
    m_filter->setPlaceholderText(tr("Filter"));
    m_filter->setClearButtonEnabled(true);
    inspectorstyle::search(m_filter);
    m_filter->addAction(inspectorstyle::symbol(QStringLiteral("line.3.horizontal.decrease")), QLineEdit::LeadingPosition);
    // Narrower when the panel is, before the panel squeezes the side panels.
    m_filter->setMinimumWidth(90);
    m_filter->setMaximumWidth(150);

    auto* controls = new QHBoxLayout(m_controls);
    controls->setContentsMargins(0, 0, 0, 0);
    controls->setSpacing(2);
    controls->addWidget(m_animation);
    controls->addWidget(add);
    controls->addSpacing(10);
    for (QWidget* widget : std::initializer_list<QWidget*>{first, previous, m_play, next, last})
        controls->addWidget(widget);
    controls->addSpacing(10);
    controls->addWidget(m_frame);
    controls->addWidget(m_time);
    controls->addSpacing(10);
    // The dope sheet's keys, or the graph's curves (Ctrl+Tab in the sheet, as in Blender).
    m_view->addSegment(QIcon(), tr("Dope Sheet"), tr("Keys as diamonds (Ctrl+Tab switches)"));
    m_view->addSegment(QIcon(), tr("Graph"), tr("Values as curves (Ctrl+Tab switches)"));
    m_view->setCurrentIndex(0);
    controls->addWidget(m_view);
    controls->addSpacing(10);
    controls->addWidget(m_onlySelected);
    controls->addWidget(m_filter);
    for (QWidget* child : m_controls->findChildren<QWidget*>())
        child->setAttribute(Qt::WA_MacSmallSize);

    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->addWidget(m_sheet);

    connect(m_animation, &QComboBox::activated, this, [this](int index) {
        const quint64 id = m_animation->itemData(index).toULongLong();
        // Handles go as decimal strings: a JSON double can't hold every 64-bit id.
        m_controller.run(QStringLiteral("playback.set_animation"),
                         {{QStringLiteral("animation"), id ? QJsonValue(QString::number(id)) : QJsonValue()}});
    });
    connect(add, &QToolButton::clicked, this, [this] { m_controller.run(QStringLiteral("anim.new")); });
    connect(m_play, &QToolButton::clicked, this, [this] { m_controller.run(QStringLiteral("playback.toggle")); });
    connect(first, &QToolButton::clicked, this, [this] { setFrame(0); });
    connect(last, &QToolButton::clicked, this, [this] {
        setFrame(int(std::lround(duration() * m_controller.document().playback().frame_rate)));
    });
    connect(previous, &QToolButton::clicked, this, [this] { stepKey(false); });
    connect(next, &QToolButton::clicked, this, [this] { stepKey(true); });
    connect(m_frame, &QSpinBox::valueChanged, this, &TimelinePanel::setFrame);
    connect(m_onlySelected, &QToolButton::toggled, this, [this] { refresh(true); });
    connect(m_filter, &QLineEdit::textChanged, m_sheet, &DopeSheet::setFilter);
    connect(m_view, &SegmentedControl::activated, this, [this](int index) { m_sheet->setGraph(index == 1); });
    connect(m_sheet, &DopeSheet::graphChanged, m_view, [this](bool graph) { m_view->setCurrentIndex(graph ? 1 : 0); });

    m_timer.setInterval(16);
    connect(&m_timer, &QTimer::timeout, this, &TimelinePanel::tick);
    connect(&m_controller, &DocumentController::changed, this,
            [this](bool document, bool outliner, bool selection, bool) { refresh(document || outliner || selection); });
    connect(&m_controller, &DocumentController::documentReplaced, this, &TimelinePanel::populate);
    installMediaKeys();
    populate();
}

void TimelinePanel::installMediaKeys()
{
    const auto playing = [this] { return m_controller.document().playback().playing; };
    mediakeys::Handlers handlers;
    handlers.toggle = [this] { m_controller.run(QStringLiteral("playback.toggle")); };
    handlers.play = [this, playing] {
        if (!playing())
            m_controller.run(QStringLiteral("playback.toggle"));
    };
    handlers.pause = [this, playing] {
        if (playing())
            m_controller.run(QStringLiteral("playback.toggle"));
    };
    // Next and previous step between keys, as the timeline's buttons do.
    handlers.next = [this] { stepKey(true); };
    handlers.previous = [this] { stepKey(false); };
    handlers.seek = [this](double seconds) {
        m_controller.run(QStringLiteral("playback.set_time"), {{QStringLiteral("time"), seconds}});
        if (m_playing) {
            m_startTime = float(seconds);
            m_clock.restart();
        }
    };
    if (!mediakeys::systemSession()) {
        // Qt delivers them as keys here.
        const auto bind = [this](Qt::Key key, std::function<void()> handler) {
            auto* shortcut = new QShortcut(QKeySequence(key), this);
            shortcut->setContext(Qt::ApplicationShortcut);
            connect(shortcut, &QShortcut::activated, this, std::move(handler));
        };
        bind(Qt::Key_MediaTogglePlayPause, handlers.toggle);
        bind(Qt::Key_MediaPlay, handlers.play);
        bind(Qt::Key_MediaPause, handlers.pause);
        bind(Qt::Key_MediaStop, handlers.pause);
        bind(Qt::Key_MediaNext, handlers.next);
        bind(Qt::Key_MediaPrevious, handlers.previous);
    }
    mediakeys::install(std::move(handlers));
    // The session is held only while the app is in front, so the keys reach the music player
    // otherwise.
    connect(qApp, &QGuiApplication::applicationStateChanged, this, [this] { updateNowPlaying(true); });
}

void TimelinePanel::updateNowPlaying(bool force)
{
    const mishmesh::PlaybackInfo playback = m_controller.document().playback();
    const bool active = playback.animation != 0 && QGuiApplication::applicationState() == Qt::ApplicationActive;
    // Playing, the system counts the time on; it's told again on a loop, a pause or a jump.
    const bool looped = playback.playing && playback.time + 1e-3f < m_reportedTime;
    const bool moved = !playback.playing && std::abs(playback.time - m_reportedTime) > 1e-4f;
    if (!force && active == m_reportedActive && playback.playing == m_reportedPlaying
        && playback.animation == m_reportedAnimation && !looped && !moved) {
        if (playback.playing)
            m_reportedTime = playback.time;
        return;
    }
    m_reportedActive = active;
    m_reportedPlaying = playback.playing;
    m_reportedAnimation = playback.animation;
    m_reportedTime = playback.time;
    mediakeys::update(active, m_animation->currentText(), duration(), playback.time, playback.playing);
}

void TimelinePanel::setGraph(bool graph)
{
    m_sheet->setGraph(graph);
}

void TimelinePanel::populate()
{
    listAnimations();
    // A file with animations opens showing the first.
    const auto animations = m_controller.document().animations();
    if (!animations.empty() && m_controller.document().playback().animation == 0) {
        m_controller.run(QStringLiteral("playback.set_animation"),
                         {{QStringLiteral("animation"), QString::number(animations.front().id)}});
    }
    refresh(true);
}

void TimelinePanel::listAnimations()
{
    const auto animations = m_controller.document().animations();
    QList<QPair<QString, quint64>> items{{tr("Rest Pose"), 0}};
    int number = 0;
    for (const mishmesh::AnimationInfo& animation : animations) {
        const QString name = mishmesh::toQString(animation.name);
        items.append({name.isEmpty() ? tr("Animation %1").arg(number) : name, animation.id});
        ++number;
    }
    // Only when they changed (keying can make the first animation), so the list doesn't flicker.
    bool same = items.size() == m_animation->count();
    for (int i = 0; same && i < items.size(); ++i)
        same = m_animation->itemText(i) == items[i].first
            && m_animation->itemData(i).toULongLong() == items[i].second;
    if (!same) {
        const QSignalBlocker blocker(m_animation);
        m_animation->clear();
        for (const auto& [text, id] : items)
            m_animation->addItem(text, QVariant::fromValue<quint64>(id));
    }
}

float TimelinePanel::duration() const
{
    const quint64 active = m_controller.document().playback().animation;
    for (const mishmesh::AnimationInfo& animation : m_controller.document().animations()) {
        if (animation.id == active)
            return animation.duration;
    }
    return 0.0f;
}

void TimelinePanel::setFrame(int frame)
{
    m_controller.run(QStringLiteral("playback.set_time"), {{QStringLiteral("frame"), std::max(0, frame)}});
}

void TimelinePanel::stepKey(bool forward)
{
    const mishmesh::PlaybackInfo playback = m_controller.document().playback();
    const int current = int(std::lround(playback.time * playback.frame_rate));
    const QList<double> keys = m_sheet->keyTimes();
    std::optional<int> target;
    for (const double key : keys) {
        const int frame = int(std::lround(key * playback.frame_rate));
        if (forward && frame > current && (!target || frame < *target))
            target = frame;
        if (!forward && frame < current && (!target || frame > *target))
            target = frame;
    }
    if (target)
        setFrame(*target);
}

void TimelinePanel::refresh(bool sheet)
{
    listAnimations();
    const mishmesh::PlaybackInfo playback = m_controller.document().playback();
    const int frame = static_cast<int>(std::lround(playback.time * playback.frame_rate));
    {
        const QSignalBlocker a(m_animation), c(m_frame);
        m_animation->setCurrentIndex(std::max(0, m_animation->findData(QVariant::fromValue<quint64>(playback.animation))));
        m_frame->setValue(frame);
    }
    m_time->setText(QStringLiteral("%1 s").arg(playback.time, 0, 'f', 2));
    m_play->setIcon(inspectorstyle::symbol(playback.playing ? QStringLiteral("pause.fill") : QStringLiteral("play.fill")));
    m_play->setText(playback.playing ? tr("Pause") : tr("Play"));
    const bool animated = playback.animation != 0;
    for (QWidget* widget : m_controls->findChildren<QToolButton*>())
        widget->setEnabled(animated || widget->toolTip() == tr("New Animation"));
    m_frame->setEnabled(animated);

    // The rows again after edits and selection changes, or another animation; otherwise (a new
    // frame while playing) only the playhead moves.
    if (sheet || playback.animation != m_shownAnimation) {
        m_shownAnimation = playback.animation;
        const QString json = mishmesh::toQString(mishmesh::timeline_sheet(m_controller.document(), m_onlySelected->isChecked()));
        m_sheet->setSheet(QJsonDocument::fromJson(json.toUtf8()).object(), playback.time, playback.frame_rate);
    } else {
        m_sheet->setTime(playback.time);
    }

    if (playback.playing && !m_playing) {
        // Starting: from the current time, or from the beginning if it's at the end.
        m_startTime = playback.time >= duration() ? 0.0f : playback.time;
        m_clock.restart();
        m_timer.start();
    } else if (!playback.playing && m_playing) {
        m_timer.stop();
    }
    m_playing = playback.playing;
    updateNowPlaying(false);
}

void TimelinePanel::tick()
{
    const float length = duration();
    float time = m_startTime + static_cast<float>(m_clock.elapsed()) / 1000.0f;
    if (length > 0.0f)
        time = std::fmod(time, length);
    m_controller.run(QStringLiteral("playback.set_time"), {{QStringLiteral("time"), time}});
}
