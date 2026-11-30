// Audio capture and meeting detection for live transcription.
//
// - Microphone: AVAudioEngine input tap, converted to 16 kHz mono float.
// - System audio (other meeting participants): Core Audio process tap on a private
//   aggregate device (macOS 14.2+), converted the same way. Needs only the
//   "System Audio Recording" permission, not Screen Recording.
// - Meeting detection: which processes are using a microphone right now
//   (kAudioHardwarePropertyProcessObjectList + kAudioProcessPropertyIsRunningInput).
// - Sleep / screen lock events and an optional global shortcut.
//
// Samples are handed to Rust through one callback; nothing is written to disk here.

#import <Cocoa/Cocoa.h>
#import <AVFoundation/AVFoundation.h>
#import <CoreAudio/CoreAudio.h>
#import <CoreAudio/AudioHardwareTapping.h>
#import <CoreAudio/CATapDescription.h>
#import <Carbon/Carbon.h>
#include <stdlib.h>
#include <string.h>

typedef void (*nd_audio_cb)(int source, const float *samples, int count);

static nd_audio_cb gAudioCb;
static AVAudioFormat *gOut16k;   // 16 kHz mono float32
static volatile int gAudioErr;   // last error (bit 1 mic, bit 2 system)

static AVAudioFormat *nd_out_format(void) {
    if (!gOut16k) gOut16k = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32 sampleRate:16000 channels:1 interleaved:NO];
    return gOut16k;
}

// Convert any PCM buffer to 16 kHz mono and pass it on.
static void nd_convert_and_send(AVAudioConverter *conv, AVAudioPCMBuffer *inBuf, int source) {
    if (!conv || !inBuf || inBuf.frameLength == 0 || !gAudioCb) return;
    double ratio = 16000.0 / inBuf.format.sampleRate;
    AVAudioFrameCount cap = (AVAudioFrameCount)(inBuf.frameLength * ratio) + 64;
    AVAudioPCMBuffer *out = [[AVAudioPCMBuffer alloc] initWithPCMFormat:nd_out_format() frameCapacity:cap];
    __block BOOL given = NO;
    NSError *err = nil;
    [conv convertToBuffer:out error:&err withInputFromBlock:^AVAudioBuffer *(AVAudioPacketCount n, AVAudioConverterInputStatus *status) {
        (void)n;
        if (given) { *status = AVAudioConverterInputStatus_NoDataNow; return nil; }
        given = YES;
        *status = AVAudioConverterInputStatus_HaveData;
        return inBuf;
    }];
    if (out.frameLength > 0 && out.floatChannelData) gAudioCb(source, out.floatChannelData[0], (int)out.frameLength);
}

// ------------------------------------------------------------------ microphone

static AVAudioEngine *gMic;
static AVAudioConverter *gMicConv;
static id gMicObserver;
static volatile int gMicRunning;

static int nd_mic_build(void) {
    gMic = [[AVAudioEngine alloc] init];
    AVAudioInputNode *input = gMic.inputNode;
    AVAudioFormat *fmt = [input outputFormatForBus:0];
    if (fmt.sampleRate <= 0 || fmt.channelCount == 0) { gAudioErr |= 1; return -1; }
    gMicConv = [[AVAudioConverter alloc] initFromFormat:fmt toFormat:nd_out_format()];
    gMicConv.downmix = YES;
    AVAudioConverter *conv = gMicConv;
    [input installTapOnBus:0 bufferSize:1024 format:fmt block:^(AVAudioPCMBuffer *buf, AVAudioTime *when) {
        (void)when;
        nd_convert_and_send(conv, buf, 0);
    }];
    [gMic prepare];
    NSError *err = nil;
    if (![gMic startAndReturnError:&err]) { gAudioErr |= 1; [input removeTapOnBus:0]; return -2; }
    // Device changes (AirPods in/out, new default input): rebuild, keep the session going.
    gMicObserver = [[NSNotificationCenter defaultCenter] addObserverForName:AVAudioEngineConfigurationChangeNotification
                                                                     object:gMic queue:[NSOperationQueue mainQueue]
                                                                 usingBlock:^(NSNotification *n) {
        (void)n;
        if (!gMicRunning) return;
        [[NSNotificationCenter defaultCenter] removeObserver:gMicObserver];
        gMicObserver = nil;
        [gMic.inputNode removeTapOnBus:0];
        [gMic stop];
        gMic = nil;
        nd_mic_build();
    }];
    return 0;
}

static void nd_mic_stop(void) {
    gMicRunning = 0;
    if (gMicObserver) { [[NSNotificationCenter defaultCenter] removeObserver:gMicObserver]; gMicObserver = nil; }
    if (gMic) { [gMic.inputNode removeTapOnBus:0]; [gMic stop]; gMic = nil; }
    gMicConv = nil;
}

// ------------------------------------------------------------------ system audio (process tap)

static AudioObjectID gTapID = kAudioObjectUnknown;
static AudioObjectID gAggID = kAudioObjectUnknown;
static AudioDeviceIOProcID gProcID;
static AVAudioConverter *gSysConv;
static AVAudioFormat *gTapFmt;
static volatile int gSysRunning;
static dispatch_queue_t gSysQueue;

static NSString *nd_default_output_uid(void) {
    AudioObjectPropertyAddress a = { kAudioHardwarePropertyDefaultSystemOutputDevice, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    AudioObjectID dev = 0; UInt32 sz = sizeof(dev);
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &a, 0, NULL, &sz, &dev) != noErr) return nil;
    AudioObjectPropertyAddress u = { kAudioDevicePropertyDeviceUID, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    CFStringRef uid = NULL; sz = sizeof(uid);
    if (AudioObjectGetPropertyData(dev, &u, 0, NULL, &sz, &uid) != noErr || !uid) return nil;
    return (__bridge_transfer NSString *)uid;
}

static void nd_sys_teardown(void) {
    if (gAggID != kAudioObjectUnknown) {
        AudioDeviceStop(gAggID, gProcID);
        if (gProcID) AudioDeviceDestroyIOProcID(gAggID, gProcID);
        AudioHardwareDestroyAggregateDevice(gAggID);
    }
    if (@available(macOS 14.2, *)) {
        if (gTapID != kAudioObjectUnknown) AudioHardwareDestroyProcessTap(gTapID);
    }
    gAggID = kAudioObjectUnknown; gTapID = kAudioObjectUnknown; gProcID = NULL;
    gSysConv = nil; gTapFmt = nil;
}

static int nd_sys_build(void) API_AVAILABLE(macos(14.2)) {
    // Everything the Mac plays, except BeheNotch itself.
    CATapDescription *desc = [[CATapDescription alloc] initStereoGlobalTapButExcludeProcesses:@[]];
    desc.name = @"BeheNotch meeting audio";
    desc.privateTap = YES;
    desc.muteBehavior = CATapUnmuted;
    if (AudioHardwareCreateProcessTap(desc, &gTapID) != noErr) { gAudioErr |= 2; return -1; }
    AudioObjectPropertyAddress fa = { kAudioTapPropertyFormat, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    AudioStreamBasicDescription asbd; UInt32 sz = sizeof(asbd);
    if (AudioObjectGetPropertyData(gTapID, &fa, 0, NULL, &sz, &asbd) != noErr) { nd_sys_teardown(); gAudioErr |= 2; return -2; }
    gTapFmt = [[AVAudioFormat alloc] initWithStreamDescription:&asbd];
    gSysConv = [[AVAudioConverter alloc] initFromFormat:gTapFmt toFormat:nd_out_format()];
    gSysConv.downmix = YES;
    NSString *out = nd_default_output_uid() ?: @"";
    NSDictionary *agg = @{
        @kAudioAggregateDeviceNameKey: @"BeheNotch Tap",
        @kAudioAggregateDeviceUIDKey: [[NSUUID UUID] UUIDString],
        @kAudioAggregateDeviceMainSubDeviceKey: out,
        @kAudioAggregateDeviceIsPrivateKey: @YES,
        @kAudioAggregateDeviceIsStackedKey: @NO,
        @kAudioAggregateDeviceTapAutoStartKey: @YES,
        @kAudioAggregateDeviceSubDeviceListKey: @[ @{ @kAudioSubDeviceUIDKey: out } ],
        @kAudioAggregateDeviceTapListKey: @[ @{ @kAudioSubTapDriftCompensationKey: @YES, @kAudioSubTapUIDKey: desc.UUID.UUIDString } ],
    };
    if (AudioHardwareCreateAggregateDevice((__bridge CFDictionaryRef)agg, &gAggID) != noErr) { nd_sys_teardown(); gAudioErr |= 2; return -3; }
    if (!gSysQueue) gSysQueue = dispatch_queue_create("behenotch.systemaudio", DISPATCH_QUEUE_SERIAL);
    AVAudioFormat *fmt = gTapFmt;
    AVAudioConverter *conv = gSysConv;
    OSStatus st = AudioDeviceCreateIOProcIDWithBlock(&gProcID, gAggID, gSysQueue,
        ^(const AudioTimeStamp *now, const AudioBufferList *inData, const AudioTimeStamp *inTime, AudioBufferList *outData, const AudioTimeStamp *outTime) {
            (void)now; (void)inTime; (void)outData; (void)outTime;
            if (!gSysRunning || !inData) return;
            AVAudioPCMBuffer *buf = [[AVAudioPCMBuffer alloc] initWithPCMFormat:fmt bufferListNoCopy:inData deallocator:nil];
            nd_convert_and_send(conv, buf, 1);
        });
    if (st != noErr) { nd_sys_teardown(); gAudioErr |= 2; return -4; }
    if (AudioDeviceStart(gAggID, gProcID) != noErr) { nd_sys_teardown(); gAudioErr |= 2; return -5; }
    return 0;
}

// Default output changed (AirPods, display speakers…): rebuild the tap.
static OSStatus nd_output_changed(AudioObjectID obj, UInt32 n, const AudioObjectPropertyAddress *a, void *ctx) {
    (void)obj; (void)n; (void)a; (void)ctx;
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!gSysRunning) return;
        nd_sys_teardown();
        if (@available(macOS 14.2, *)) nd_sys_build();
    });
    return noErr;
}

static void nd_sys_stop(void) {
    if (!gSysRunning) return;
    gSysRunning = 0;
    AudioObjectPropertyAddress a = { kAudioHardwarePropertyDefaultSystemOutputDevice, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    AudioObjectRemovePropertyListener(kAudioObjectSystemObject, &a, nd_output_changed, NULL);
    nd_sys_teardown();
}

// ------------------------------------------------------------------ public: capture

// mode: 0 mic + system, 1 mic only, 2 system only.
// returns 0 ok; negative when nothing could start. Partial failures are in nd_audio_errors().
int nd_audio_start(int mode, nd_audio_cb cb) {
    gAudioCb = cb;
    gAudioErr = 0;
    int started = 0;
    if (mode == 0 || mode == 1) {
        gMicRunning = 1;
        if (nd_mic_build() == 0) started++; else gMicRunning = 0;
    }
    if (mode == 0 || mode == 2) {
        if (@available(macOS 14.2, *)) {
            gSysRunning = 1;
            if (nd_sys_build() == 0) {
                started++;
                AudioObjectPropertyAddress a = { kAudioHardwarePropertyDefaultSystemOutputDevice, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
                AudioObjectAddPropertyListener(kAudioObjectSystemObject, &a, nd_output_changed, NULL);
            } else {
                gSysRunning = 0;
            }
        } else {
            gAudioErr |= 4; // system audio needs macOS 14.2
        }
    }
    return started > 0 ? 0 : -1;
}

void nd_audio_stop(void) {
    nd_mic_stop();
    nd_sys_stop();
}

// bit 1: microphone failed, bit 2: system audio failed, bit 4: macOS too old for system audio
int nd_audio_errors(void) { return gAudioErr; }

// ------------------------------------------------------------------ public: who is using a microphone

// JSON array of {"pid":…, "bundle":"…"} for processes with running audio input.
char *nd_mic_users(void) {
    @autoreleasepool {
        NSMutableArray *out = [NSMutableArray array];
        if (@available(macOS 14.2, *)) {
            AudioObjectPropertyAddress la = { kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
            UInt32 sz = 0;
            if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &la, 0, NULL, &sz) == noErr && sz > 0) {
                UInt32 n = sz / sizeof(AudioObjectID);
                AudioObjectID *ids = malloc(sz);
                if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &la, 0, NULL, &sz, ids) == noErr) {
                    for (UInt32 i = 0; i < n; i++) {
                        AudioObjectPropertyAddress ra = { kAudioProcessPropertyIsRunningInput, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
                        UInt32 running = 0; UInt32 rs = sizeof(running);
                        if (AudioObjectGetPropertyData(ids[i], &ra, 0, NULL, &rs, &running) != noErr || !running) continue;
                        AudioObjectPropertyAddress ba = { kAudioProcessPropertyBundleID, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
                        CFStringRef bid = NULL; UInt32 bs = sizeof(bid);
                        NSString *bundle = @"";
                        if (AudioObjectGetPropertyData(ids[i], &ba, 0, NULL, &bs, &bid) == noErr && bid) bundle = (__bridge_transfer NSString *)bid;
                        AudioObjectPropertyAddress pa = { kAudioProcessPropertyPID, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
                        pid_t pid = 0; UInt32 ps = sizeof(pid);
                        AudioObjectGetPropertyData(ids[i], &pa, 0, NULL, &ps, &pid);
                        [out addObject:@{ @"pid": @(pid), @"bundle": bundle }];
                    }
                }
                free(ids);
            }
        } else {
            // Older macOS: only "some app is using the default microphone".
            AudioObjectPropertyAddress da = { kAudioHardwarePropertyDefaultInputDevice, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
            AudioObjectID dev = 0; UInt32 sz = sizeof(dev);
            if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &da, 0, NULL, &sz, &dev) == noErr) {
                AudioObjectPropertyAddress ra = { kAudioDevicePropertyDeviceIsRunningSomewhere, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
                UInt32 running = 0; sz = sizeof(running);
                if (AudioObjectGetPropertyData(dev, &ra, 0, NULL, &sz, &running) == noErr && running) [out addObject:@{ @"pid": @0, @"bundle": @"" }];
            }
        }
        NSData *j = [NSJSONSerialization dataWithJSONObject:out options:0 error:nil];
        NSString *s = j ? [[NSString alloc] initWithData:j encoding:NSUTF8StringEncoding] : @"[]";
        return strdup(s.UTF8String);
    }
}

// ------------------------------------------------------------------ sleep / lock, global shortcut

static volatile int gPowerEvents;
static volatile int gHotkeyPresses;
static id gSleepObs, gLockObs, gResignObs;

void nd_power_watch(void) {
    if (gSleepObs) return;
    NSNotificationCenter *wc = [[NSWorkspace sharedWorkspace] notificationCenter];
    gSleepObs = [wc addObserverForName:NSWorkspaceWillSleepNotification object:nil queue:nil usingBlock:^(NSNotification *n) { (void)n; gPowerEvents++; }];
    gResignObs = [wc addObserverForName:NSWorkspaceSessionDidResignActiveNotification object:nil queue:nil usingBlock:^(NSNotification *n) { (void)n; gPowerEvents++; }];
    gLockObs = [[NSDistributedNotificationCenter defaultCenter] addObserverForName:@"com.apple.screenIsLocked" object:nil queue:nil
                                                                        usingBlock:^(NSNotification *n) { (void)n; gPowerEvents++; }];
}

// Number of sleep/lock events since the last call.
int nd_power_take(void) { int n = gPowerEvents; gPowerEvents = 0; return n; }

static EventHotKeyRef gHotkey;
static EventHandlerRef gHotkeyHandler;

static OSStatus nd_hotkey_cb(EventHandlerCallRef h, EventRef e, void *ctx) {
    (void)h; (void)e; (void)ctx;
    gHotkeyPresses++;
    return noErr;
}

// 0 none, 1 ⌃⌥T, 2 ⌃⌥⌘T
void nd_hotkey_set(int choice) {
    if (gHotkey) { UnregisterEventHotKey(gHotkey); gHotkey = NULL; }
    if (choice == 0) return;
    if (!gHotkeyHandler) {
        EventTypeSpec spec = { kEventClassKeyboard, kEventHotKeyPressed };
        InstallApplicationEventHandler(&nd_hotkey_cb, 1, &spec, NULL, &gHotkeyHandler);
    }
    UInt32 mods = controlKey | optionKey;
    if (choice == 2) mods |= cmdKey;
    EventHotKeyID hid = { 'BNTR', 1 };
    RegisterEventHotKey(kVK_ANSI_T, mods, hid, GetApplicationEventTarget(), 0, &gHotkey);
}

int nd_hotkey_take(void) { int n = gHotkeyPresses; gHotkeyPresses = 0; return n; }

// ------------------------------------------------------------------ permissions, app style

// 0 not determined, 1 restricted, 2 denied, 3 authorized
int nd_mic_auth(void) { return (int)[AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio]; }

void nd_mic_request(void) {
    [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL g) { (void)g; }];
}

void nd_set_accessory(void) {
    [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
}
