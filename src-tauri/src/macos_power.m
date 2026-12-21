#import <AppKit/AppKit.h>
#include <stdbool.h>

static id willSleep;
static id didWake;

void aum_power_start(void (*receive)(bool)) {
    NSNotificationCenter *center = NSWorkspace.sharedWorkspace.notificationCenter;
    NSOperationQueue *queue = NSOperationQueue.mainQueue;
    willSleep = [center addObserverForName:NSWorkspaceWillSleepNotification object:nil
        queue:queue usingBlock:^(NSNotification *note) { receive(true); }];
    didWake = [center addObserverForName:NSWorkspaceDidWakeNotification object:nil
        queue:queue usingBlock:^(NSNotification *note) { receive(false); }];
}

void aum_power_stop(void) {
    NSNotificationCenter *center = NSWorkspace.sharedWorkspace.notificationCenter;
    if (willSleep) [center removeObserver:willSleep];
    if (didWake) [center removeObserver:didWake];
    willSleep = nil;
    didWake = nil;
}
