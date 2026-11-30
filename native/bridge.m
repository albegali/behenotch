// Small Objective-C layer for the macOS services Notch Desk needs:
// window placement over the notch, EventKit, the Speech framework, the pasteboard
// and app names/icons. Everything is exposed as plain C functions for Rust.

#import <Cocoa/Cocoa.h>
#import <EventKit/EventKit.h>
#import <AVFoundation/AVFoundation.h>
#include <stdlib.h>
#include <string.h>

static char *nd_strdup(NSString *s) {
    if (!s) return NULL;
    const char *u = [s UTF8String];
    if (!u) return NULL;
    return strdup(u);
}

void nd_free(void *p) { free(p); }

// ------------------------------------------------------------------ screen & window

static NSScreen *nd_notch_screen(void) {
    for (NSScreen *s in [NSScreen screens]) {
        if (@available(macOS 12.0, *)) {
            if (s.safeAreaInsets.top > 0) return s;
        }
    }
    NSScreen *m = [NSScreen mainScreen];
    if (m) return m;
    return [NSScreen screens].firstObject;
}

// out: [screen_x, screen_y, screen_w, screen_h, notch_w, notch_h, has_notch]
void nd_notch_geometry(double *out) {
    out[0] = 0; out[1] = 0; out[2] = 1440; out[3] = 900;
    out[4] = 185; out[5] = 32; out[6] = 0;
    if (![NSThread isMainThread]) return;
    NSScreen *s = nd_notch_screen();
    if (!s) return;
    NSRect f = s.frame;
    out[0] = f.origin.x; out[1] = f.origin.y; out[2] = f.size.width; out[3] = f.size.height;
    if (@available(macOS 12.0, *)) {
        double top = s.safeAreaInsets.top;
        if (top > 10) {
            NSRect l = s.auxiliaryTopLeftArea;
            NSRect r = s.auxiliaryTopRightArea;
            double w = f.size.width - (l.size.width + r.size.width);
            if (w > 50) { out[4] = w; out[5] = top; out[6] = 1; }
        }
    }
}

int nd_attach_window(void *nsview, double win_w, double win_h, int screenshot) {
    if (!nsview) return 0;
    NSView *view = (__bridge NSView *)nsview;
    NSWindow *w = view.window;
    if (!w) return 0;
    w.opaque = NO;
    w.backgroundColor = [NSColor clearColor];
    w.hasShadow = NO;
    if (!screenshot) {
        w.level = 27;
        w.collectionBehavior = 0x151;
        NSScreen *s = nd_notch_screen();
        if (s) {
            NSRect f = s.frame;
            NSRect r = NSMakeRect(f.origin.x + (f.size.width - win_w) * 0.5,
                                  f.origin.y + f.size.height - win_h, win_w, win_h);
            [w setFrame:r display:YES];
        }
    }
    return 1;
}

void nd_set_ignores_mouse(void *nsview, int ignore) {
    if (!nsview) return;
    NSView *view = (__bridge NSView *)nsview;
    NSWindow *w = view.window;
    if (w && w.ignoresMouseEvents != (BOOL)ignore) w.ignoresMouseEvents = ignore ? YES : NO;
}

void nd_mouse_location(double *x, double *y) {
    NSPoint p = [NSEvent mouseLocation];
    *x = p.x; *y = p.y;
}

void nd_activate_self(void) {
    [NSApp activateIgnoringOtherApps:YES];
}

// ------------------------------------------------------------------ apps

char *nd_app_name(const char *bundle_id) {
    @autoreleasepool {
        NSString *b = [NSString stringWithUTF8String:bundle_id];
        NSURL *u = [[NSWorkspace sharedWorkspace] URLForApplicationWithBundleIdentifier:b];
        if (!u) return NULL;
        NSString *n = [[NSFileManager defaultManager] displayNameAtPath:u.path];
        if ([n hasSuffix:@".app"]) n = [n substringToIndex:n.length - 4];
        return nd_strdup(n);
    }
}

// PNG of the app's icon at size x size pixels; returns length, 0 if unknown.
size_t nd_app_icon_png(const char *bundle_id, int size, unsigned char **out) {
    @autoreleasepool {
        *out = NULL;
        NSString *b = [NSString stringWithUTF8String:bundle_id];
        NSURL *u = [[NSWorkspace sharedWorkspace] URLForApplicationWithBundleIdentifier:b];
        if (!u) return 0;
        NSImage *img = [[NSWorkspace sharedWorkspace] iconForFile:u.path];
        if (!img) return 0;
        NSBitmapImageRep *rep = [[NSBitmapImageRep alloc]
            initWithBitmapDataPlanes:NULL pixelsWide:size pixelsHigh:size bitsPerSample:8
            samplesPerPixel:4 hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace
            bytesPerRow:0 bitsPerPixel:0];
        [NSGraphicsContext saveGraphicsState];
        [NSGraphicsContext setCurrentContext:[NSGraphicsContext graphicsContextWithBitmapImageRep:rep]];
        [img drawInRect:NSMakeRect(0, 0, size, size) fromRect:NSZeroRect
              operation:NSCompositingOperationCopy fraction:1.0];
        [NSGraphicsContext restoreGraphicsState];
        NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        if (!png.length) return 0;
        *out = malloc(png.length);
        memcpy(*out, png.bytes, png.length);
        return png.length;
    }
}

char *nd_frontmost_app(void) {
    @autoreleasepool {
        NSRunningApplication *a = [[NSWorkspace sharedWorkspace] frontmostApplication];
        return nd_strdup(a.localizedName);
    }
}

// ------------------------------------------------------------------ pasteboard

long nd_pb_change_count(void) {
    return [[NSPasteboard generalPasteboard] changeCount];
}

// 0 = nothing usable, 1 = text, 2 = image, 3 = concealed/transient (skip)
int nd_pb_read(char **text_out, unsigned char **png_out, size_t *png_len) {
    @autoreleasepool {
        *text_out = NULL; *png_out = NULL; *png_len = 0;
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        NSArray<NSPasteboardType> *types = pb.types;
        if (!types) return 0;
        for (NSString *t in types) {
            if ([t isEqualToString:@"org.nspasteboard.ConcealedType"] ||
                [t isEqualToString:@"org.nspasteboard.TransientType"] ||
                [t isEqualToString:@"org.nspasteboard.AutoGeneratedType"]) return 3;
        }
        NSString *s = [pb stringForType:NSPasteboardTypeString];
        BOOL hasFile = [types containsObject:NSPasteboardTypeFileURL];
        NSData *png = [pb dataForType:NSPasteboardTypePNG];
        NSData *tiff = png ? nil : [pb dataForType:NSPasteboardTypeTIFF];
        if (s.length > 0 && (hasFile || (!png && !tiff) || ![types containsObject:NSPasteboardTypeTIFF])) {
            if (hasFile) {
                NSURL *u = [NSURL URLFromPasteboard:pb];
                if (u.isFileURL) s = u.path;
            }
            *text_out = nd_strdup(s);
            return 1;
        }
        if (!png && tiff) {
            NSBitmapImageRep *rep = [NSBitmapImageRep imageRepWithData:tiff];
            png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        }
        if (png.length) {
            *png_out = malloc(png.length);
            memcpy(*png_out, png.bytes, png.length);
            *png_len = png.length;
            return 2;
        }
        if (s.length > 0) { *text_out = nd_strdup(s); return 1; }
        return 0;
    }
}

void nd_pb_write_text(const char *text) {
    @autoreleasepool {
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        [pb clearContents];
        [pb setString:[NSString stringWithUTF8String:text] forType:NSPasteboardTypeString];
    }
}

void nd_pb_write_png(const unsigned char *bytes, size_t len) {
    @autoreleasepool {
        NSData *png = [NSData dataWithBytes:bytes length:len];
        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        [pb clearContents];
        NSBitmapImageRep *rep = [NSBitmapImageRep imageRepWithData:png];
        NSData *tiff = [rep TIFFRepresentation];
        [pb declareTypes:@[NSPasteboardTypePNG, NSPasteboardTypeTIFF] owner:nil];
        [pb setData:png forType:NSPasteboardTypePNG];
        if (tiff) [pb setData:tiff forType:NSPasteboardTypeTIFF];
    }
}

// ------------------------------------------------------------------ calendar

static EKEventStore *gStore;
static EKEventStore *nd_store(void) {
    if (!gStore) gStore = [[EKEventStore alloc] init];
    return gStore;
}

// 0 not determined, 1 restricted, 2 denied, 3 full access, 4 write only
int nd_cal_status(void) {
    return (int)[EKEventStore authorizationStatusForEntityType:EKEntityTypeEvent];
}

void nd_cal_request(void) {
    EKEventStore *st = nd_store();
    if (@available(macOS 14.0, *)) {
        [st requestFullAccessToEventsWithCompletion:^(BOOL granted, NSError *err) { (void)granted; (void)err; }];
    } else {
        [st requestAccessToEntityType:EKEntityTypeEvent completion:^(BOOL granted, NSError *err) { (void)granted; (void)err; }];
    }
}

static NSString *nd_hex(NSColor *c) {
    NSColor *rgb = [c colorUsingColorSpace:[NSColorSpace sRGBColorSpace]];
    if (!rgb) return @"#0A84FF";
    return [NSString stringWithFormat:@"#%02X%02X%02X",
            (int)lround(rgb.redComponent * 255), (int)lround(rgb.greenComponent * 255),
            (int)lround(rgb.blueComponent * 255)];
}

// JSON array of events between two Unix times.
char *nd_cal_fetch_json(double start_unix, double end_unix) {
    @autoreleasepool {
        EKEventStore *st = nd_store();
        [st reset];
        NSDate *a = [NSDate dateWithTimeIntervalSince1970:start_unix];
        NSDate *b = [NSDate dateWithTimeIntervalSince1970:end_unix];
        NSPredicate *p = [st predicateForEventsWithStartDate:a endDate:b calendars:nil];
        NSArray<EKEvent *> *events = [st eventsMatchingPredicate:p];
        NSMutableArray *out = [NSMutableArray array];
        for (EKEvent *e in events) {
            NSString *notes = e.notes ?: @"";
            if (notes.length > 4000) notes = [notes substringToIndex:4000];
            [out addObject:@{
                @"id": e.eventIdentifier ?: @"",
                @"title": e.title ?: @"(No title)",
                @"start": @([e.startDate timeIntervalSince1970]),
                @"end": @([e.endDate timeIntervalSince1970]),
                @"all_day": @(e.allDay),
                @"calendar": e.calendar.title ?: @"",
                @"calendar_id": e.calendar.calendarIdentifier ?: @"",
                @"color": nd_hex(e.calendar.color ?: [NSColor systemBlueColor]),
                @"location": e.location ?: @"",
                @"url": e.URL.absoluteString ?: @"",
                @"notes": notes,
            }];
        }
        NSData *d = [NSJSONSerialization dataWithJSONObject:out options:0 error:nil];
        if (!d) return NULL;
        return nd_strdup([[NSString alloc] initWithData:d encoding:NSUTF8StringEncoding]);
    }
}

// ------------------------------------------------------------------ status menu (menu bar icon)

#import <ServiceManagement/ServiceManagement.h>

static volatile int gMenuAction; // 1 open, 2 settings, 3 update the Applications copy
static NSStatusItem *gStatusItem;

@interface NDMenuTarget : NSObject
@end
@implementation NDMenuTarget
- (void)openNotch:(id)sender { (void)sender; gMenuAction = 1; }
- (void)openSettings:(id)sender { (void)sender; gMenuAction = 2; }
- (void)promote:(id)sender { (void)sender; gMenuAction = 3; }
- (void)quitApp:(id)sender { (void)sender; [NSApp terminate:nil]; }
@end
static NDMenuTarget *gMenuTarget;

void nd_status_item_install(const unsigned char *png, size_t len, const char *app_name, int dev) {
    if (gStatusItem) return;
    NSString *name = [NSString stringWithUTF8String:app_name];
    gMenuTarget = [NDMenuTarget new];
    gStatusItem = [[NSStatusBar systemStatusBar] statusItemWithLength:NSVariableStatusItemLength];
    NSImage *img = nil;
    if (png && len) {
        img = [[NSImage alloc] initWithData:[NSData dataWithBytes:png length:len]];
        img.size = NSMakeSize(18, 18);
    }
    if (img) gStatusItem.button.image = img;
    if (dev) {
        gStatusItem.button.title = @"DEV";
        gStatusItem.button.imagePosition = NSImageLeft;
        gStatusItem.button.font = [NSFont systemFontOfSize:10 weight:NSFontWeightSemibold];
    } else if (!img) {
        gStatusItem.button.title = @"BN";
    }
    gStatusItem.button.toolTip = name;
    NSMenu *m = [[NSMenu alloc] initWithTitle:name];
    NSMenuItem *open = [[NSMenuItem alloc] initWithTitle:[NSString stringWithFormat:@"Open %@", name] action:@selector(openNotch:) keyEquivalent:@""];
    open.target = gMenuTarget;
    [m addItem:open];
    NSMenuItem *set = [[NSMenuItem alloc] initWithTitle:@"Settings…" action:@selector(openSettings:) keyEquivalent:@","];
    set.target = gMenuTarget;
    [m addItem:set];
    if (dev) {
        [m addItem:[NSMenuItem separatorItem]];
        NSMenuItem *pr = [[NSMenuItem alloc] initWithTitle:@"Update BeheNotch in Applications with this version" action:@selector(promote:) keyEquivalent:@""];
        pr.target = gMenuTarget;
        [m addItem:pr];
    }
    [m addItem:[NSMenuItem separatorItem]];
    NSMenuItem *quit = [[NSMenuItem alloc] initWithTitle:[NSString stringWithFormat:@"Quit %@", name] action:@selector(quitApp:) keyEquivalent:@"q"];
    quit.target = gMenuTarget;
    [m addItem:quit];
    gStatusItem.menu = m;
}

int nd_option_down(void) {
    return ([NSEvent modifierFlags] & NSEventModifierFlagOption) ? 1 : 0;
}

int nd_menu_take_action(void) {
    int a = gMenuAction;
    gMenuAction = 0;
    return a;
}

// Open at login (macOS 13+, only for the installed app bundle).
// returns 1 enabled, 0 not enabled, -1 unavailable
int nd_login_item_status(void) {
    if (@available(macOS 13.0, *)) {
        SMAppServiceStatus s = [SMAppService mainAppService].status;
        if (s == SMAppServiceStatusEnabled) return 1;
        if (s == SMAppServiceStatusNotFound) return -1;
        return 0;
    }
    return -1;
}

int nd_login_item_set(int on) {
    if (@available(macOS 13.0, *)) {
        NSError *e = nil;
        BOOL ok = on ? [[SMAppService mainAppService] registerAndReturnError:&e]
                     : [[SMAppService mainAppService] unregisterAndReturnError:&e];
        return ok ? 1 : 0;
    }
    return 0;
}

// ------------------------------------------------------------------ keychain (API keys, sign-in tokens)

#import <Security/Security.h>

static NSDictionary *nd_kc_query(const char *account) {
    return @{ (__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
              (__bridge id)kSecAttrService: @"BeheNotch",
              (__bridge id)kSecAttrAccount: [NSString stringWithUTF8String:account] };
}

int nd_keychain_set(const char *account, const char *value) {
    @autoreleasepool {
        NSDictionary *q = nd_kc_query(account);
        SecItemDelete((__bridge CFDictionaryRef)q);
        if (!value || !value[0]) return 1;
        NSMutableDictionary *add = [q mutableCopy];
        add[(__bridge id)kSecValueData] = [[NSString stringWithUTF8String:value] dataUsingEncoding:NSUTF8StringEncoding];
        add[(__bridge id)kSecAttrAccessible] = (__bridge id)kSecAttrAccessibleAfterFirstUnlock;
        return SecItemAdd((__bridge CFDictionaryRef)add, NULL) == errSecSuccess;
    }
}

char *nd_keychain_get(const char *account) {
    @autoreleasepool {
        NSMutableDictionary *q = [nd_kc_query(account) mutableCopy];
        q[(__bridge id)kSecReturnData] = @YES;
        q[(__bridge id)kSecMatchLimit] = (__bridge id)kSecMatchLimitOne;
        CFTypeRef out = NULL;
        if (SecItemCopyMatching((__bridge CFDictionaryRef)q, &out) != errSecSuccess || !out) return NULL;
        NSData *d = (__bridge_transfer NSData *)out;
        return nd_strdup([[NSString alloc] initWithData:d encoding:NSUTF8StringEncoding]);
    }
}

// ------------------------------------------------------------------ own notifications (UNUserNotificationCenter)

#import <UserNotifications/UserNotifications.h>

@interface NDNotifDelegate : NSObject <UNUserNotificationCenterDelegate>
@end
@implementation NDNotifDelegate
- (void)userNotificationCenter:(UNUserNotificationCenter *)c willPresentNotification:(UNNotification *)n
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))done {
    (void)c; (void)n;
    done(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionSound | UNNotificationPresentationOptionList);
}
- (void)userNotificationCenter:(UNUserNotificationCenter *)c didReceiveNotificationResponse:(UNNotificationResponse *)r
         withCompletionHandler:(void (^)(void))done {
    (void)c;
    NSString *u = r.notification.request.content.userInfo[@"url"];
    if (u.length) [[NSWorkspace sharedWorkspace] openURL:[NSURL URLWithString:u]];
    done();
}
@end
static NDNotifDelegate *gNotifDelegate;
static volatile int gNotifAuth = -1;

// Only call from inside the app bundle (UNUserNotificationCenter needs one).
void nd_notify_setup(void) {
    if (gNotifDelegate) return;
    gNotifDelegate = [NDNotifDelegate new];
    UNUserNotificationCenter *c = [UNUserNotificationCenter currentNotificationCenter];
    c.delegate = gNotifDelegate;
    [c requestAuthorizationWithOptions:(UNAuthorizationOptionAlert | UNAuthorizationOptionSound)
                     completionHandler:^(BOOL granted, NSError *e) { (void)e; gNotifAuth = granted ? 1 : 0; }];
}

int nd_notify_allowed(void) { return gNotifAuth; }

void nd_notify_post(const char *ident, const char *title, const char *body, const char *url) {
    @autoreleasepool {
        if (!gNotifDelegate) return;
        UNMutableNotificationContent *ct = [UNMutableNotificationContent new];
        ct.title = [NSString stringWithUTF8String:title];
        ct.body = [NSString stringWithUTF8String:body];
        ct.sound = [UNNotificationSound defaultSound];
        if (url && url[0]) ct.userInfo = @{ @"url": [NSString stringWithUTF8String:url] };
        UNNotificationRequest *rq = [UNNotificationRequest requestWithIdentifier:[NSString stringWithUTF8String:ident]
                                                                         content:ct trigger:nil];
        [[UNUserNotificationCenter currentNotificationCenter] addNotificationRequest:rq withCompletionHandler:nil];
    }
}

// ------------------------------------------------------------------ text in pictures (Vision OCR)

#import <Vision/Vision.h>

char *nd_ocr_file(const char *path) {
    @autoreleasepool {
        NSURL *u = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path]];
        VNRecognizeTextRequest *rq = [[VNRecognizeTextRequest alloc] init];
        rq.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
        rq.usesLanguageCorrection = YES;
        rq.recognitionLanguages = @[@"it-IT", @"en-US"];
        VNImageRequestHandler *h = [[VNImageRequestHandler alloc] initWithURL:u options:@{}];
        NSError *e = nil;
        if (![h performRequests:@[rq] error:&e]) return NULL;
        NSMutableArray *lines = [NSMutableArray array];
        for (VNRecognizedTextObservation *o in rq.results) {
            VNRecognizedText *t = [[o topCandidates:1] firstObject];
            if (t.string.length) [lines addObject:t.string];
        }
        return nd_strdup([lines componentsJoinedByString:@"\n"]);
    }
}

// ------------------------------------------------------------------ screen capture (ScreenCaptureKit)

#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <ImageIO/ImageIO.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

static volatile int gCaptureState; // 0 idle, 1 working, 2 done, 3 failed
static NSString *gCaptureMsg;

// Full-screen picture of the notch's screen, without BeheNotch's own window, saved as PNG.
void nd_capture_screen(const char *out_path) {
    NSString *path = [NSString stringWithUTF8String:out_path];
    gCaptureState = 1;
    if (@available(macOS 14.0, *)) {
        [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent *content, NSError *err) {
            if (!content || err) { gCaptureMsg = err.localizedDescription ?: @"Screen Recording permission is needed."; gCaptureState = 3; return; }
            CGDirectDisplayID want = CGMainDisplayID();
            NSScreen *s = nd_notch_screen();
            NSNumber *num = s.deviceDescription[@"NSScreenNumber"];
            if (num) want = (CGDirectDisplayID)num.unsignedIntValue;
            SCDisplay *display = content.displays.firstObject;
            for (SCDisplay *d in content.displays) if (d.displayID == want) display = d;
            NSMutableArray *mine = [NSMutableArray array];
            pid_t me = [NSProcessInfo processInfo].processIdentifier;
            for (SCRunningApplication *a in content.applications) if (a.processID == me) [mine addObject:a];
            SCContentFilter *f = [[SCContentFilter alloc] initWithDisplay:display excludingApplications:mine exceptingWindows:@[]];
            SCStreamConfiguration *cfg = [SCStreamConfiguration new];
            CGFloat scale = s.backingScaleFactor > 0 ? s.backingScaleFactor : 2;
            cfg.width = (size_t)(display.width * scale);
            cfg.height = (size_t)(display.height * scale);
            cfg.showsCursor = NO;
            [SCScreenshotManager captureImageWithFilter:f configuration:cfg completionHandler:^(CGImageRef img, NSError *e2) {
                if (!img) { gCaptureMsg = e2.localizedDescription ?: @"Capture failed."; gCaptureState = 3; return; }
                CGImageDestinationRef dst = CGImageDestinationCreateWithURL((__bridge CFURLRef)[NSURL fileURLWithPath:path],
                                                                            (__bridge CFStringRef)UTTypePNG.identifier, 1, NULL);
                if (!dst) { gCaptureMsg = @"Couldn't save the picture."; gCaptureState = 3; return; }
                CGImageDestinationAddImage(dst, img, NULL);
                BOOL ok = CGImageDestinationFinalize(dst);
                CFRelease(dst);
                gCaptureMsg = ok ? @"" : @"Couldn't save the picture.";
                gCaptureState = ok ? 2 : 3;
            }];
        }];
    } else {
        gCaptureMsg = @"Needs macOS 14 or later.";
        gCaptureState = 3;
    }
}

// 0 idle, 1 working, 2 done, 3 failed (message in *msg). Reading a final state resets it.
int nd_capture_poll(char **msg) {
    int s = gCaptureState;
    *msg = NULL;
    if (s >= 2) { *msg = nd_strdup(gCaptureMsg ?: @""); gCaptureState = 0; }
    return s;
}

// ------------------------------------------------------------------ now playing (MediaRemote, when macOS allows it)

#include <dlfcn.h>

typedef void (*MRGetInfoFn)(dispatch_queue_t, void (^)(CFDictionaryRef));
typedef Boolean (*MRSendFn)(int, CFDictionaryRef);
static MRGetInfoFn gMRGet;
static MRSendFn gMRSend;

static void nd_mr_load(void) {
    static int tried;
    if (tried) return;
    tried = 1;
    void *h = dlopen("/System/Library/PrivateFrameworks/MediaRemote.framework/MediaRemote", RTLD_LAZY);
    if (!h) return;
    gMRGet = (MRGetInfoFn)dlsym(h, "MRMediaRemoteGetNowPlayingInfo");
    gMRSend = (MRSendFn)dlsym(h, "MRMediaRemoteSendCommand");
}

// JSON {title, artist, album, duration, elapsed, playing} or NULL; artwork PNG/JPEG via *art.
char *nd_media_info(unsigned char **art, size_t *art_len) {
    *art = NULL; *art_len = 0;
    nd_mr_load();
    if (!gMRGet) return NULL;
    __block NSDictionary *info = nil;
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    gMRGet(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(CFDictionaryRef d) {
        if (d) info = [(__bridge NSDictionary *)d copy];
        dispatch_semaphore_signal(sem);
    });
    if (dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 800 * NSEC_PER_MSEC)) != 0) return NULL;
    NSString *title = info[@"kMRMediaRemoteNowPlayingInfoTitle"];
    if (!title.length) return NULL;
    double dur = [info[@"kMRMediaRemoteNowPlayingInfoDuration"] doubleValue];
    double el = [info[@"kMRMediaRemoteNowPlayingInfoElapsedTime"] doubleValue];
    double rate = [info[@"kMRMediaRemoteNowPlayingInfoPlaybackRate"] doubleValue];
    NSDate *ts = info[@"kMRMediaRemoteNowPlayingInfoTimestamp"];
    if (rate > 0 && [ts isKindOfClass:[NSDate class]]) el += -[ts timeIntervalSinceNow] * rate;
    NSData *a = info[@"kMRMediaRemoteNowPlayingInfoArtworkData"];
    if ([a isKindOfClass:[NSData class]] && a.length) {
        *art = malloc(a.length); memcpy(*art, a.bytes, a.length); *art_len = a.length;
    }
    NSDictionary *o = @{ @"title": title,
                         @"artist": info[@"kMRMediaRemoteNowPlayingInfoArtist"] ?: @"",
                         @"album": info[@"kMRMediaRemoteNowPlayingInfoAlbum"] ?: @"",
                         @"duration": @(dur), @"elapsed": @(el), @"playing": @(rate > 0) };
    NSData *j = [NSJSONSerialization dataWithJSONObject:o options:0 error:nil];
    return j ? nd_strdup([[NSString alloc] initWithData:j encoding:NSUTF8StringEncoding]) : NULL;
}

// 2 toggle play/pause, 4 next, 5 previous
int nd_media_command(int cmd) {
    nd_mr_load();
    if (!gMRSend) return 0;
    return gMRSend(cmd, NULL) ? 1 : 0;
}
