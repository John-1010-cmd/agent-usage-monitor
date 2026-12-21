#import <AppKit/AppKit.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

// Read only the public resources of known bundles, without opening the app,
// following symlinks, or consulting a user's Finder icon or Launch Services.
static NSData *resource(NSString *path, off_t limit) {
    int fd = open(path.fileSystemRepresentation, O_RDONLY | O_NOFOLLOW_ANY | O_CLOEXEC | O_NONBLOCK);
    if (fd < 0) return nil;
    struct stat st;
    NSData *data = nil;
    if (fstat(fd, &st) == 0 && S_ISREG(st.st_mode) && st.st_size > 0 && st.st_size <= limit) {
        NSMutableData *bytes = [NSMutableData dataWithLength:(NSUInteger)st.st_size];
        if (read(fd, bytes.mutableBytes, bytes.length) == st.st_size) data = bytes;
    }
    close(fd);
    return data;
}

static NSData *bundleIcon(NSString *name, NSString *identifier) {
    NSString *contents = [NSString stringWithFormat:@"/Applications/%@.app/Contents", name];
    NSData *plist = resource([contents stringByAppendingPathComponent:@"Info.plist"], 1024 * 1024);
    if (!plist) return nil;
    NSDictionary *info = [NSPropertyListSerialization propertyListWithData:plist
        options:NSPropertyListImmutable format:NULL error:NULL];
    if (![info isKindOfClass:NSDictionary.class] ||
        ![identifier isEqual:info[@"CFBundleIdentifier"]]) return nil;

    NSString *file = info[@"CFBundleIconFile"];
    if (![file isKindOfClass:NSString.class]) return nil;
    if (!file.pathExtension.length) file = [file stringByAppendingPathExtension:@"icns"];
    if (![@[@"icon.icns", @"electron.icns", @"AppIcon.icns"] containsObject:file]) return nil;
    NSString *resources = [contents stringByAppendingPathComponent:@"Resources"];
    NSData *icns = resource([resources stringByAppendingPathComponent:file], 8 * 1024 * 1024);
    if (icns.length < 8 || memcmp(icns.bytes, "icns", 4) != 0) return nil;

    // Use a private bitmap context on this worker. Rasterizing also strips
    // source metadata and avoids forwarding the bundle's file to the WebView.
    NSImage *image = [[NSImage alloc] initWithData:icns];
    if (!image.isValid) return nil;
    NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL
        pixelsWide:64 pixelsHigh:64 bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES
        isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
    if (!bitmap) return nil;
    NSGraphicsContext *context = [NSGraphicsContext graphicsContextWithBitmapImageRep:bitmap];
    if (!context) return nil;
    [NSGraphicsContext saveGraphicsState];
    @try {
        NSGraphicsContext.currentContext = context;
        context.imageInterpolation = NSImageInterpolationHigh;
        [image drawInRect:NSMakeRect(0, 0, 64, 64) fromRect:NSZeroRect
                operation:NSCompositingOperationCopy fraction:1];
    } @finally {
        [NSGraphicsContext restoreGraphicsState];
    }
    return [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
}

size_t aum_source_icon(size_t index, uint8_t *output, size_t capacity) {
    @autoreleasepool {
        @try {
            NSData *png;
            switch (index) {
                case 0: png = bundleIcon(@"Kimi Code", @"com.kimi.code.desktop"); break;
                // Prefer the ChatGPT host's standard icon for the Codex source.
                case 1: png = bundleIcon(@"ChatGPT", @"com.openai.codex")
                           ?: bundleIcon(@"Codex", @"com.openai.codex"); break;
                case 2: png = bundleIcon(@"Antigravity", @"com.google.antigravity"); break;
                default: return 0;
            }
            NSData *encoded = [png base64EncodedDataWithOptions:0];
            if (!encoded.length || encoded.length > capacity) return 0;
            [encoded getBytes:output length:encoded.length];
            return encoded.length;
        } @catch (NSException *exception) {
            return 0;
        }
    }
}
