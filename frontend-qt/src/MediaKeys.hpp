#pragma once

#include <QString>

#include <functional>

// The keyboard's media keys (play/pause, next, previous) and Control Center's Now Playing controls
// driving animation playback. On macOS they reach the app through the system's Now Playing
// session, which the app holds while it's frontmost and has an animation, so the keys go back to
// the music player when another app is in front. Elsewhere Qt delivers them as key presses, which
// the timeline takes as shortcuts.
namespace mediakeys {

struct Handlers
{
    std::function<void()> toggle;
    std::function<void()> play;
    std::function<void()> pause;
    std::function<void()> next;
    std::function<void()> previous;
    // Seconds into the animation, from Control Center's scrubber.
    std::function<void(double)> seek;
};

// Whether the system routes media keys to the app itself (macOS), rather than as key presses.
bool systemSession();

// Starts listening. Call once.
void install(Handlers handlers);

// What's playing, for Control Center and for whether the app holds the session: `active` is
// false without an animation, or while another app is in front.
void update(bool active, const QString& title, double duration, double elapsed, bool playing);

} // namespace mediakeys
