#import <AppKit/AppKit.h>
#include <stdbool.h>
#include <stdint.h>

// A per-process item. It has no autosave name, preferences or login service.
// Only a fixed numeric selector crosses into Rust, never a menu title.
typedef void (*AUMSelect)(int32_t);
static NSString *const AUMName = @"Agent Usage Monitor";

// P3 at menu-bar scale. Each cell occupies one whole point (2 × 2 Retina
// pixels), leaving a one-point inset. AppKit supplies the template tint.
static NSImage *usageMeter(void) {
    static const char pixels[16][17] = {
        ".....######.....",
        "...########..##.",
        "..####......####",
        ".###........####",
        ".##..........##.",
        "###....##.......",
        "##.....##.....##",
        "##.....##.##..##",
        "##..##.##.##..##",
        "##..##.##.##..##",
        "###.##.##.##.###",
        ".##..........##.",
        ".###........###.",
        "..####....####..",
        "...##########...",
        ".....######.....",
    };
    NSImage *image = [NSImage imageWithSize:NSMakeSize(18, 18) flipped:YES
        drawingHandler:^BOOL(NSRect bounds) {
            [NSColor.blackColor set];
            for (int y = 0; y < 16; ++y) {
                for (int x = 0; x < 16; ++x) {
                    if (pixels[y][x] == '#') NSRectFill(NSMakeRect(x + 1, y + 1, 1, 1));
                }
            }
            return YES;
        }];
    image.template = YES;
    image.accessibilityDescription = AUMName;
    return image;
}

@interface AUMUsageMenu : NSObject
@property(nonatomic, assign) AUMSelect selectAction;
@property(nonatomic, strong) NSStatusItem *item;
@property(nonatomic, strong) NSMenuItem *summary;
@property(nonatomic, strong) NSMenuItem *detail;
@property(nonatomic, strong) NSMenuItem *estimate;
@property(nonatomic, strong) NSMenuItem *overview;
@property(nonatomic, strong) NSMenuItem *refresh;
@property(nonatomic, strong) NSMenuItem *settings;
@property(nonatomic, strong) NSMenuItem *cancel;
@end

@implementation AUMUsageMenu
- (void)choose:(NSMenuItem *)sender {
    if (self.selectAction && sender.enabled) {
        if (sender.tag == 1 || sender.tag == 2 || sender.tag == 3) {
            [NSApp activateIgnoringOtherApps:YES];
        }
        self.selectAction((int32_t)sender.tag);
    }
}

- (NSMenuItem *)add:(NSMenu *)menu title:(NSString *)title tag:(NSInteger)tag {
    NSMenuItem *entry = [menu addItemWithTitle:title action:@selector(choose:) keyEquivalent:@""];
    entry.target = self;
    entry.tag = tag;
    return entry;
}

- (BOOL)start {
    self.item = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
    NSStatusBarButton *button = self.item.button;
    if (!button) return NO;
    NSImage *image = usageMeter();
    if (image) {
        button.image = image;
        button.imagePosition = NSImageOnly;
    } else {
        self.item.length = NSVariableStatusItemLength;
        button.title = @"AUM";
    }
    button.font = [NSFont monospacedDigitSystemFontOfSize:NSFont.smallSystemFontSize
                                                  weight:NSFontWeightMedium];
    button.toolTip = AUMName;
    button.accessibilityLabel = AUMName;
    NSMenu *menu = [[NSMenu alloc] initWithTitle:AUMName];
    menu.autoenablesItems = NO;
    self.summary = [menu addItemWithTitle:@"尚无今日用量统计" action:nil keyEquivalent:@""];
    self.summary.enabled = NO;
    self.detail = [menu addItemWithTitle:@"" action:nil keyEquivalent:@""];
    self.detail.enabled = NO;
    self.detail.hidden = YES;
    self.estimate = [menu addItemWithTitle:@"" action:nil keyEquivalent:@""];
    self.estimate.enabled = NO;
    self.estimate.hidden = YES;
    [menu addItem:NSMenuItem.separatorItem];
    [self add:menu title:@"显示主窗口" tag:1];
    self.overview = [self add:menu title:@"查看用量概览" tag:2];
    self.refresh = [self add:menu title:@"刷新今日用量" tag:6];
    self.settings = [self add:menu title:@"统计设置…" tag:3];
    self.cancel = [self add:menu title:@"取消当前读取" tag:4];
    self.cancel.enabled = NO;
    [menu addItem:NSMenuItem.separatorItem];
    [self add:menu title:@"退出 AUM" tag:5];
    self.item.menu = menu;
    return YES;
}
@end

static AUMUsageMenu *current;

void aum_status_remove(void) {
    if (!NSThread.isMainThread || !current) return;
    current.selectAction = NULL;
    current.item.menu = nil;
    if (current.item) [NSStatusBar.systemStatusBar removeStatusItem:current.item];
    current = nil;
}

bool aum_status_install(AUMSelect selected) {
    if (!NSThread.isMainThread || current || !selected) return false;
    current = [AUMUsageMenu new];
    current.selectAction = selected;
    if ([current start]) return true;
    aum_status_remove();
    return false;
}

void aum_status_update(bool busy, const char *summary, const char *detail,
                       const char *amount, const char *exact, const char *estimate) {
    if (!NSThread.isMainThread || !current || !summary || !amount || !exact) return;
    NSStatusBarButton *button = current.item.button;
    BOOL visible = *amount && *exact;
    NSString *value = visible ? [NSString stringWithUTF8String:amount] : @"";
    NSString *hint = visible ? [NSString stringWithUTF8String:exact] : nil;
    // Remove the previous exact value from both hover and VoiceOver on hide.
    current.item.length = (visible || !button.image) ? NSVariableStatusItemLength : NSSquareStatusItemLength;
    if (button.image) {
        button.imagePosition = visible ? NSImageLeading : NSImageOnly;
        button.title = value;
    } else {
        button.title = visible ? value : @"AUM";
    }
    button.toolTip = hint ? [NSString stringWithFormat:@"%@ · %@", AUMName, hint] : AUMName;
    button.accessibilityLabel = hint ? [NSString stringWithFormat:@"%@，%@", AUMName, hint] : AUMName;
    current.summary.title = [NSString stringWithUTF8String:summary];
    current.summary.toolTip = hint;
    current.detail.title = visible && detail ? [NSString stringWithUTF8String:detail] : @"";
    current.detail.hidden = !visible || detail == NULL;
    current.estimate.title = visible && estimate ? [NSString stringWithUTF8String:estimate] : @"";
    current.estimate.hidden = !visible || estimate == NULL;
    current.estimate.toolTip = current.estimate.hidden ? nil :
        @"按已匹配的 Codex 请求估算，包含推理 Token 和首个输出前的等待时间。";
    current.cancel.enabled = busy;
    current.overview.enabled = !busy;
    current.refresh.enabled = !busy;
    current.settings.enabled = !busy;
}

#if AUM_DEBUG_STATUS
bool aum_status_refresh(void) {
    if (!NSThread.isMainThread || !current || !current.refresh.enabled) return false;
    [current choose:current.refresh];
    return true;
}

bool aum_status_matches(const char *expected, bool has_detail) {
    if (!NSThread.isMainThread || !current || !expected) return false;
    NSStatusBarButton *button = current.item.button;
    if (!button || !button.image.isTemplate || !NSEqualSizes(button.image.size, NSMakeSize(18, 18))) return false;
    if (![button.image.accessibilityDescription isEqualToString:AUMName] ||
        ![[current.item.menu itemWithTag:5].title isEqualToString:@"退出 AUM"]) return false;
    // The final HH:mm depends on the time of the scan.
    if (has_detail) {
        NSString *exact = @"今日用量 20,320 Token";
        if (![button.title isEqualToString:@"2.03万"] ||
            ![current.summary.title containsString:@"2.03万 Token"] ||
            ![current.summary.toolTip isEqualToString:exact] ||
            ![button.toolTip isEqualToString:@"Agent Usage Monitor · 今日用量 20,320 Token"] ||
            ![button.accessibilityLabel isEqualToString:@"Agent Usage Monitor，今日用量 20,320 Token"]) return false;
        if (current.detail.hidden ||
            ![current.detail.title hasPrefix:@"参考费用 $0.02（4/5） · 平均生成 100.0 tok/s（1/5） · "] ||
            ![current.detail.title containsString:@"Codex 正文 60.0 tok/s（1/3）"] ||
            ![current.detail.title hasSuffix:@" UTC+8"]) return false;
    } else if (!current.estimate.hidden || current.estimate.title.length != 0 ||
               current.estimate.toolTip.length != 0 ||
               !current.detail.hidden || current.detail.title.length != 0 ||
               current.summary.toolTip.length != 0 ||
               ![button.title isEqualToString:(button.image ? @"" : @"AUM")] ||
               ![button.toolTip isEqualToString:AUMName] ||
               ![button.accessibilityLabel isEqualToString:AUMName]) return false;
    return current.item.menu && current.overview.enabled && current.settings.enabled && current.refresh.enabled
        && !current.cancel.enabled && [current.summary.title isEqualToString:[NSString stringWithUTF8String:expected]];
}
#endif
