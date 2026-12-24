#import <WebKit/WebKit.h>
#include <unistd.h>
#include <stdbool.h>

// Only the private test window changes appearance. Never change defaults
// or request display capture permission.
void aum_alpha_appearance(void *raw, bool dark, bool narrow, bool wide) {
    WKWebView *view = (__bridge WKWebView *)raw;
    view.window.appearance = [NSAppearance appearanceNamed:dark ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
    [view.window setContentSize:wide ? NSMakeSize(1180, 780) : NSMakeSize(narrow ? 440 : 960, 640)];
}

// This is only for the synthetic Alpha smoke driver. Restore its own window
// after occlusion without making the app active or requesting keyboard focus.
void aum_alpha_present(void *raw) {
    WKWebView *view = (__bridge WKWebView *)raw;
    if (!view.window.miniaturized && !NSApp.hidden) {
        [view.window orderFrontRegardless];
    }
}

// Called on the main thread with the isolated app's own WKWebView and an exclusive file.
void aum_alpha_snapshot(void *raw, int fd) {
    WKWebView *view = (__bridge WKWebView *)raw;
    [view takeSnapshotWithConfiguration:nil completionHandler:^(NSImage *image, NSError *error) {
        NSData *png = nil;
        if (image && !error) {
            NSBitmapImageRep *bitmap = [NSBitmapImageRep imageRepWithData:image.TIFFRepresentation];
            png = [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        }
        BOOL ok = png.length > 0 && write(fd, png.bytes, png.length) == (ssize_t)png.length;
        close(fd);
        puts(ok ? "alpha:ok:capture" : "alpha:failed:capture");
        fflush(stdout);
    }];
}
