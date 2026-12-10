#include "MacWindow.hpp"

#include <QColor>
#include <QMetaObject>
#include <QObject>
#include <QPointer>
#include <QWidget>
#include <QWindow>

#include <cmath>

#import <AppKit/AppKit.h>

namespace {

NSWindow* nativeWindow(QWidget* window)
{
    // The created window's id where there is one: QWidget::winId() makes the widget native for
    // good, which for a tool window leaves the main window's viewport blank.
    const QWindow* handle = window->windowHandle();
    auto* view = reinterpret_cast<NSView*>(handle ? handle->winId() : window->winId());
    return view.window;
}

} // namespace

namespace macwindow {

TitleBar unifyTitleBar(QWidget* window)
{
    window->setWindowFlag(Qt::ExpandedClientAreaHint);
    window->setWindowFlag(Qt::NoTitleBarBackgroundHint);
    NSWindow* ns = nativeWindow(window);
    if (!ns)
        return {};
    ns.titleVisibility = NSWindowTitleHidden;
    ns.titlebarAppearsTransparent = YES;
    // An empty toolbar makes the title bar a unified toolbar's height; Qt's toolbar draws in it.
    NSToolbar* toolbar = [[NSToolbar alloc] initWithIdentifier:@"MishMeshTitleBar"];
    ns.toolbar = toolbar;
    ns.toolbarStyle = NSWindowToolbarStyleUnified;
    [toolbar release];
    // The row the traffic lights are centred in, and the room they take from its leading edge.
    NSButton* zoom = [ns standardWindowButton:NSWindowZoomButton];
    if (!zoom)
        return {};
    const NSRect lights = [zoom convertRect:zoom.bounds toView:nil];
    const CGFloat top = NSHeight(ns.contentView.frame) - NSMidY(lights);
    return {int(std::lround(top * 2)), int(std::lround(NSMaxX(lights) + 12))};
}

void startWindowDrag(QWidget* window)
{
    NSWindow* ns = nativeWindow(window);
    if (!ns)
        return;
    // AppKit drags from a mouse-down event. Qt may hand the press over after AppKit has moved on
    // to another event, so where the current one isn't a press, a press is made where the
    // pointer is now; the drag then follows the pointer anywhere on screen, with snapping.
    NSEvent* event = NSApp.currentEvent;
    if (event.type != NSEventTypeLeftMouseDown || event.window != ns) {
        event = [NSEvent mouseEventWithType:NSEventTypeLeftMouseDown
                                   location:ns.mouseLocationOutsideOfEventStream
                              modifierFlags:NSEvent.modifierFlags
                                  timestamp:NSProcessInfo.processInfo.systemUptime
                               windowNumber:ns.windowNumber
                                    context:nil
                                eventNumber:0
                                 clickCount:1
                                   pressure:1.0];
    }
    [ns performWindowDragWithEvent:event];
}

void panelChrome(QWidget* window)
{
    window->setWindowFlag(Qt::ExpandedClientAreaHint);
    window->setWindowFlag(Qt::NoTitleBarBackgroundHint);
    NSWindow* ns = nativeWindow(window);
    if (!ns)
        return;
    ns.styleMask |= NSWindowStyleMaskFullSizeContentView;
    ns.titleVisibility = NSWindowTitleHidden;
    ns.titlebarAppearsTransparent = YES;
    for (NSWindowButton button : {NSWindowCloseButton, NSWindowMiniaturizeButton, NSWindowZoomButton})
        [ns standardWindowButton:button].hidden = YES;
    ns.opaque = NO;
    ns.backgroundColor = NSColor.clearColor;
    // The material behind Qt's view, filling the window and following its size.
    NSView* content = ns.contentView;
    NSView* frame = content.superview;
    if (!frame)
        return;
    for (NSView* view in frame.subviews)
        if ([view isKindOfClass:NSVisualEffectView.class])
            return;
    NSVisualEffectView* material = [[NSVisualEffectView alloc] initWithFrame:frame.bounds];
    material.material = NSVisualEffectMaterialFullScreenUI;
    material.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    material.state = NSVisualEffectStateActive;
    material.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [frame addSubview:material positioned:NSWindowBelow relativeTo:content];
    [material release];
}

void paletteChrome(QWidget* window, int radius)
{
    NSWindow* ns = nativeWindow(window);
    if (!ns)
        return;
    ns.opaque = NO;
    ns.backgroundColor = NSColor.clearColor;
    ns.hasShadow = YES;
    ns.level = NSNormalWindowLevel;
    if ([ns isKindOfClass:NSPanel.class])
        static_cast<NSPanel*>(ns).hidesOnDeactivate = NO;
    NSView* content = ns.contentView;
    NSView* frame = content.superview;
    if (!frame)
        return;
    for (NSView* view in frame.subviews)
        if ([view isKindOfClass:NSVisualEffectView.class])
            return;
    NSVisualEffectView* material = [[NSVisualEffectView alloc] initWithFrame:frame.bounds];
    material.material = NSVisualEffectMaterialPopover;
    // Half see-through: what's behind shows through the blur too.
    material.alphaValue = 0.72;
    material.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    material.state = NSVisualEffectStateActive;
    material.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    // Rounded by a stretchable mask, which the window's shadow follows too.
    const CGFloat r = radius;
    NSImage* mask = [NSImage imageWithSize:NSMakeSize(2 * r + 1, 2 * r + 1)
                                   flipped:NO
                            drawingHandler:^BOOL(NSRect rect) {
                                [NSColor.blackColor setFill];
                                [[NSBezierPath bezierPathWithRoundedRect:rect xRadius:r yRadius:r] fill];
                                return YES;
                            }];
    mask.capInsets = NSEdgeInsetsMake(r, r, r, r);
    mask.resizingMode = NSImageResizingModeStretch;
    material.maskImage = mask;
    [frame addSubview:material positioned:NSWindowBelow relativeTo:content];
    [material release];
    [ns invalidateShadow];
}

void attachChild(QWidget* child, QWidget* parent)
{
    NSWindow* ns = nativeWindow(child);
    NSWindow* owner = nativeWindow(parent);
    if (!ns || !owner || ns.parentWindow == owner)
        return;
    [owner addChildWindow:ns ordered:NSWindowAbove];
}

void titleBarDoubleClicked(QWidget* window)
{
    NSWindow* ns = nativeWindow(window);
    if (!ns)
        return;
    NSString* action = [NSUserDefaults.standardUserDefaults stringForKey:@"AppleActionOnDoubleClick"];
    if ([action isEqualToString:@"Minimize"])
        [ns performMiniaturize:nil];
    else if (![action isEqualToString:@"None"])
        [ns performZoom:nil];
}

QColor systemAccent()
{
    NSColor* accent = [NSColor.controlAccentColor colorUsingColorSpace:NSColorSpace.sRGBColorSpace];
    if (!accent)
        return {};
    return QColor::fromRgbF(float(accent.redComponent), float(accent.greenComponent), float(accent.blueComponent));
}

void onSystemColorsChanged(QObject* context, std::function<void()> changed)
{
    QPointer<QObject> guard(context);
    [NSNotificationCenter.defaultCenter addObserverForName:NSSystemColorsDidChangeNotification
                                                    object:nil
                                                     queue:NSOperationQueue.mainQueue
                                                usingBlock:^(NSNotification*) {
                                                    if (guard)
                                                        QMetaObject::invokeMethod(guard, changed, Qt::QueuedConnection);
                                                }];
}

} // namespace macwindow
