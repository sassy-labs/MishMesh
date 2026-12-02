#include "MediaKeys.hpp"

#import <Foundation/Foundation.h>
#import <MediaPlayer/MediaPlayer.h>

#include <memory>

namespace {

mediakeys::Handlers& handlers()
{
    static mediakeys::Handlers instance;
    return instance;
}

MPRemoteCommandHandlerStatus call(const std::function<void()>& handler)
{
    if (!handler)
        return MPRemoteCommandHandlerStatusCommandFailed;
    // Already on the main thread: the command center calls on the main queue.
    handler();
    return MPRemoteCommandHandlerStatusSuccess;
}

} // namespace

namespace mediakeys {

bool systemSession()
{
    return true;
}

void install(Handlers given)
{
    handlers() = std::move(given);
    MPRemoteCommandCenter* center = [MPRemoteCommandCenter sharedCommandCenter];
    [center.togglePlayPauseCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent*) {
        return call(handlers().toggle);
    }];
    [center.playCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent*) {
        return call(handlers().play);
    }];
    [center.pauseCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent*) {
        return call(handlers().pause);
    }];
    [center.nextTrackCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent*) {
        return call(handlers().next);
    }];
    [center.previousTrackCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent*) {
        return call(handlers().previous);
    }];
    [center.changePlaybackPositionCommand addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent* event) {
        if (!handlers().seek)
            return MPRemoteCommandHandlerStatusCommandFailed;
        handlers().seek(static_cast<MPChangePlaybackPositionCommandEvent*>(event).positionTime);
        return MPRemoteCommandHandlerStatusSuccess;
    }];
    update(false, QString(), 0, 0, false);
}

void update(bool active, const QString& title, double duration, double elapsed, bool playing)
{
    MPNowPlayingInfoCenter* info = [MPNowPlayingInfoCenter defaultCenter];
    MPRemoteCommandCenter* center = [MPRemoteCommandCenter sharedCommandCenter];
    for (MPRemoteCommand* command : std::initializer_list<MPRemoteCommand*>{(MPRemoteCommand*)center.togglePlayPauseCommand, center.playCommand, center.pauseCommand,
                                     center.nextTrackCommand, center.previousTrackCommand,
                                     (MPRemoteCommand*)center.changePlaybackPositionCommand})
        command.enabled = active;
    if (!active) {
        info.nowPlayingInfo = nil;
        info.playbackState = MPNowPlayingPlaybackStateStopped;
        return;
    }
    info.nowPlayingInfo = @{
        MPMediaItemPropertyTitle : title.toNSString(),
        MPMediaItemPropertyArtist : @"MishMesh",
        MPMediaItemPropertyPlaybackDuration : @(duration),
        MPNowPlayingInfoPropertyElapsedPlaybackTime : @(elapsed),
        MPNowPlayingInfoPropertyPlaybackRate : @(playing ? 1.0 : 0.0),
        MPNowPlayingInfoPropertyMediaType : @(MPNowPlayingInfoMediaTypeVideo),
    };
    info.playbackState = playing ? MPNowPlayingPlaybackStatePlaying : MPNowPlayingPlaybackStatePaused;
}

} // namespace mediakeys
