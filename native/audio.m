// Audio capture and meeting detection for live transcription.
//
// Two separate sources, never mixed here (like Granola's "microphone" and "system" buffers):
// - Microphone (source 0): AVAudioEngine input, optionally a chosen device, with Apple's
//   voice processing (echo cancellation + noise suppression) so the call playing on the
//   speakers isn't picked up again.
// - System audio (source 1, the other participants): a Core Audio process tap on a private
//   aggregate device (macOS 14.2+), clocked by the *current default output* (AirPods,
//   speakers…). Rebuilt when the output or input device changes (AirPods switching to
//   headset mode when a call takes the mic), when the tap format changes, or when it stops
//   delivering audio (watchdog driven from Rust).
// Both are converted to 16 kHz mono float and handed to Rust through one callback.
// Also: the list of input devices, which processes use a microphone, sleep/lock, shortcut.

#import <Cocoa/Cocoa.h>
#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <CoreAudio/CoreAudio.h>
#import <CoreAudio/AudioHardwareTapping.h>
#import <CoreAudio/CATapDescription.h>
#import <Carbon/Carbon.h>
#include <mach/mach_time.h>
#include <stdlib.h>
#include <string.h>

typedef void (*nd_audio_cb)(int source, const float *samples, int count);

static nd_audio_cb gAudioCb;
static AVAudioFormat *gOut16k;   // 16 kHz mono float32
static volatile int gAudioErr;   // bit 1 mic failed, bit 2 system failed, bit 4 macOS too old, bit 8 echo cancellation unavailable

static AVAudioFormat *nd_out_format(void) {
    if (!gOut16k) gOut16k = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32 sampleRate:16000 channels:1 interleaved:NO];
    return gOut16k;
}

static double nd_now_ms(void) {
    static mach_timebase_info_data_t tb;
    if (tb.denom == 0) mach_timebase_info(&tb);
    return (double)mach_absolute_time() * tb.numer / tb.denom / 1e6;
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

static AudioObjectID nd_device_for_uid(NSString *uid) {
    if (uid.length == 0) return kAudioObjectUnknown;
    AudioObjectPropertyAddress a = { kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    CFStringRef u = (__bridge CFStringRef)uid;
    AudioObjectID dev = kAudioObjectUnknown; UInt32 sz = sizeof(dev);
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &a, sizeof(u), &u, &sz, &dev) != noErr) return kAudioObjectUnknown;
    return dev;
}

static NSString *nd_string_prop(AudioObjectID obj, AudioObjectPropertySelector sel) {
    AudioObjectPropertyAddress a = { sel, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    CFStringRef s = NULL; UInt32 sz = sizeof(s);
    if (AudioObjectGetPropertyData(obj, &a, 0, NULL, &sz, &s) != noErr || !s) return nil;
    return (__bridge_transfer NSString *)s;
}

static AudioObjectID nd_default_device(AudioObjectPropertySelector sel) {
    AudioObjectPropertyAddress a = { sel, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    AudioObjectID dev = kAudioObjectUnknown; UInt32 sz = sizeof(dev);
    AudioObjectGetPropertyData(kAudioObjectSystemObject, &a, 0, NULL, &sz, &dev);
    return dev;
}

// ------------------------------------------------------------------ microphone

static AVAudioEngine *gMic;
static AVAudioConverter *gMicConv;
static id gMicObserver;
static volatile int gMicRunning;
static NSString *gMicUID;        // nil/empty = follow the system default
static int gMicAEC;               // voice processing wanted
static volatile int gMicAECActive;
static volatile double gMicLastMs;

static int nd_mic_build(void) {
    gMic = [[AVAudioEngine alloc] init];
    AVAudioInputNode *input = gMic.inputNode;
    gMicAECActive = 0;
    // A chosen microphone (otherwise the default input follows the system).
    AudioObjectID dev = nd_device_for_uid(gMicUID);
    if (dev != kAudioObjectUnknown && input.audioUnit) {
        AudioUnitSetProperty(input.audioUnit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0, &dev, sizeof(dev));
    }
    if (gMicAEC) {
        NSError *e = nil;
        if ([input setVoiceProcessingEnabled:YES error:&e]) {
            gMicAECActive = 1;
            // (Connecting the output side here makes voice processing fail to start; a
            // microphone that only gives silence is caught by the watchdog in Rust instead.)
            if (@available(macOS 14.0, *)) {
                AVAudioVoiceProcessingOtherAudioDuckingConfiguration d;
                d.enableAdvancedDucking = NO;
                d.duckingLevel = AVAudioVoiceProcessingOtherAudioDuckingLevelMin;
                input.voiceProcessingOtherAudioDuckingConfiguration = d;
            }
        } else {
            gAudioErr |= 8;
        }
    }
    AVAudioFormat *fmt = [input outputFormatForBus:0];
    if (fmt.sampleRate <= 0 || fmt.channelCount == 0) { gAudioErr |= 1; return -1; }
    gMicConv = [[AVAudioConverter alloc] initFromFormat:fmt toFormat:nd_out_format()];
    gMicConv.downmix = YES;
    AVAudioConverter *conv = gMicConv;
    [input installTapOnBus:0 bufferSize:1024 format:fmt block:^(AVAudioPCMBuffer *buf, AVAudioTime *when) {
        (void)when;
        gMicLastMs = nd_now_ms();
        nd_convert_and_send(conv, buf, 0);
    }];
    [gMic prepare];
    NSError *err = nil;
    if (![gMic startAndReturnError:&err]) {
        [input removeTapOnBus:0];
        // Voice processing can refuse some devices: try once more without it.
        if (gMicAECActive) {
            [input setVoiceProcessingEnabled:NO error:nil];
            gMic = nil;
            int keep = gMicAEC; gMicAEC = 0;
            gAudioErr |= 8;
            int r = nd_mic_build();
            gMicAEC = keep;
            return r;
        }
        gAudioErr |= 1;
        return -2;
    }
    gMicLastMs = nd_now_ms();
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
    if (gMic) {
        [gMic.inputNode removeTapOnBus:0];
        [gMic stop];
        if (gMicAECActive) [gMic.inputNode setVoiceProcessingEnabled:NO error:nil];
        gMic = nil;
    }
    gMicConv = nil;
    gMicAECActive = 0;
}

// ------------------------------------------------------------------ system audio (process tap)

static AudioObjectID gTapID = kAudioObjectUnknown;
static AudioObjectID gAggID = kAudioObjectUnknown;
static AudioDeviceIOProcID gProcID;
static AVAudioConverter *gSysConv;
static AVAudioFormat *gTapFmt;
static volatile int gSysRunning;
static volatile int gSysRebuildPending;
static volatile double gSysLastMs;
static dispatch_queue_t gSysQueue;
static int gSysListening;

OSStatus nd_sys_changed(AudioObjectID obj, UInt32 n, const AudioObjectPropertyAddress *a, void *ctx);

static void nd_sys_teardown(void) {
    if (gTapID != kAudioObjectUnknown) {
        AudioObjectPropertyAddress fa = { kAudioTapPropertyFormat, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
        AudioObjectRemovePropertyListener(gTapID, &fa, nd_sys_changed, NULL);
    }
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

static int nd_sys_build(void) API_AVAILABLE(macos(14.2));

// Rebuild on the main queue, at most once per burst of changes.
static void nd_sys_schedule_rebuild(void) {
    if (gSysRebuildPending) return;
    gSysRebuildPending = 1;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 400 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
        gSysRebuildPending = 0;
        if (!gSysRunning) return;
        nd_sys_teardown();
        if (@available(macOS 14.2, *)) {
            if (nd_sys_build() != 0) gAudioErr |= 2;
        }
    });
}

OSStatus nd_sys_changed(AudioObjectID obj, UInt32 n, const AudioObjectPropertyAddress *a, void *ctx) {
    (void)obj; (void)n; (void)a; (void)ctx;
    nd_sys_schedule_rebuild();
    return noErr;
}

static int nd_sys_build(void) API_AVAILABLE(macos(14.2)) {
    // Everything the Mac plays (Teams, Zoom, browsers…), whichever device it plays on.
    CATapDescription *desc = [[CATapDescription alloc] initStereoGlobalTapButExcludeProcesses:@[]];
    desc.name = @"BeheNotch meeting audio";
    desc.privateTap = YES;
    desc.muteBehavior = CATapUnmuted;
    if (AudioHardwareCreateProcessTap(desc, &gTapID) != noErr) { gTapID = kAudioObjectUnknown; return -1; }
    AudioObjectPropertyAddress fa = { kAudioTapPropertyFormat, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    AudioStreamBasicDescription asbd; UInt32 sz = sizeof(asbd);
    if (AudioObjectGetPropertyData(gTapID, &fa, 0, NULL, &sz, &asbd) != noErr || asbd.mSampleRate <= 0) { nd_sys_teardown(); return -2; }
    AudioObjectAddPropertyListener(gTapID, &fa, nd_sys_changed, NULL);
    gTapFmt = [[AVAudioFormat alloc] initWithStreamDescription:&asbd];
    gSysConv = [[AVAudioConverter alloc] initFromFormat:gTapFmt toFormat:nd_out_format()];
    gSysConv.downmix = YES;
    // Clock the aggregate with the device the sound actually goes to (AirPods, speakers…),
    // not the alert-sound device.
    AudioObjectID out = nd_default_device(kAudioHardwarePropertyDefaultOutputDevice);
    NSString *outUID = nd_string_prop(out, kAudioDevicePropertyDeviceUID) ?: @"";
    NSDictionary *agg = @{
        @kAudioAggregateDeviceNameKey: @"BeheNotch Tap",
        @kAudioAggregateDeviceUIDKey: [[NSUUID UUID] UUIDString],
        @kAudioAggregateDeviceMainSubDeviceKey: outUID,
        @kAudioAggregateDeviceIsPrivateKey: @YES,
        @kAudioAggregateDeviceIsStackedKey: @NO,
        @kAudioAggregateDeviceTapAutoStartKey: @YES,
        @kAudioAggregateDeviceSubDeviceListKey: @[ @{ @kAudioSubDeviceUIDKey: outUID } ],
        @kAudioAggregateDeviceTapListKey: @[ @{ @kAudioSubTapDriftCompensationKey: @YES, @kAudioSubTapUIDKey: desc.UUID.UUIDString } ],
    };
    if (AudioHardwareCreateAggregateDevice((__bridge CFDictionaryRef)agg, &gAggID) != noErr) { gAggID = kAudioObjectUnknown; nd_sys_teardown(); return -3; }
    if (!gSysQueue) gSysQueue = dispatch_queue_create("behenotch.systemaudio", DISPATCH_QUEUE_SERIAL);
    // The IOProc runs at the aggregate device's rate and hands over Float32 buffers whose
    // layout (interleaved or one buffer per channel) is whatever the device uses, which can
    // differ from the tap's own description: read the layout from each buffer list.
    Float64 rate = 0;
    AudioObjectPropertyAddress ra = { kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
    UInt32 rsz = sizeof(rate);
    if (AudioObjectGetPropertyData(gAggID, &ra, 0, NULL, &rsz, &rate) != noErr || rate <= 0) rate = asbd.mSampleRate;
    __block AVAudioFormat *curFmt = nil;
    __block AVAudioConverter *curConv = nil;
    __block UInt32 curCh = 0;
    __block BOOL curInter = NO;
    OSStatus st = AudioDeviceCreateIOProcIDWithBlock(&gProcID, gAggID, gSysQueue,
        ^(const AudioTimeStamp *now, const AudioBufferList *inData, const AudioTimeStamp *inTime, AudioBufferList *outData, const AudioTimeStamp *outTime) {
            (void)now; (void)inTime; (void)outData; (void)outTime;
            if (!gSysRunning || !inData || inData->mNumberBuffers == 0) return;
            gSysLastMs = nd_now_ms();
            BOOL inter = inData->mNumberBuffers == 1;
            UInt32 ch = inter ? inData->mBuffers[0].mNumberChannels : inData->mNumberBuffers;
            if (ch == 0 || inData->mBuffers[0].mDataByteSize == 0) return;
            if (!curFmt || ch != curCh || inter != curInter) {
                curFmt = [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32 sampleRate:rate channels:ch interleaved:inter];
                curConv = curFmt ? [[AVAudioConverter alloc] initFromFormat:curFmt toFormat:nd_out_format()] : nil;
                curConv.downmix = YES;
                curCh = ch; curInter = inter;
            }
            if (!curFmt) return;
            AVAudioPCMBuffer *buf = [[AVAudioPCMBuffer alloc] initWithPCMFormat:curFmt bufferListNoCopy:inData deallocator:nil];
            nd_convert_and_send(curConv, buf, 1);
        });
    if (st != noErr) { nd_sys_teardown(); return -4; }
    if (AudioDeviceStart(gAggID, gProcID) != noErr) { nd_sys_teardown(); return -5; }
    gSysLastMs = nd_now_ms();
    return 0;
}

static void nd_sys_listen(int on) {
    AudioObjectPropertySelector sels[] = { kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyDefaultSystemOutputDevice, kAudioHardwarePropertyDefaultInputDevice };
    for (int i = 0; i < 3; i++) {
        AudioObjectPropertyAddress a = { sels[i], kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
        if (on) AudioObjectAddPropertyListener(kAudioObjectSystemObject, &a, nd_sys_changed, NULL);
        else AudioObjectRemovePropertyListener(kAudioObjectSystemObject, &a, nd_sys_changed, NULL);
    }
    gSysListening = on;
}

static void nd_sys_stop(void) {
    if (!gSysRunning) return;
    gSysRunning = 0;
    if (gSysListening) nd_sys_listen(0);
    nd_sys_teardown();
}

// ------------------------------------------------------------------ public: capture

// mode: 0 mic + system, 1 mic only, 2 system only. mic_uid: "" = system default input.
// aec: 1 = echo cancellation / noise suppression on the microphone.
// returns 0 ok; negative when nothing could start. Partial failures are in nd_audio_errors().
int nd_audio_start(int mode, nd_audio_cb cb, const char *mic_uid, int aec) {
    gAudioCb = cb;
    gAudioErr = 0;
    gMicUID = mic_uid ? [NSString stringWithUTF8String:mic_uid] : @"";
    gMicAEC = aec;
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
                nd_sys_listen(1);
            } else {
                gSysRunning = 0;
                gAudioErr |= 2;
            }
        } else {
            gAudioErr |= 4;
        }
    }
    return started > 0 ? 0 : -1;
}

void nd_audio_stop(void) {
    nd_mic_stop();
    nd_sys_stop();
}

int nd_audio_errors(void) { return gAudioErr; }

// Milliseconds since each source last delivered audio (-1 when it isn't running).
double nd_audio_age_ms(int source) {
    if (source == 0) return gMicRunning ? nd_now_ms() - gMicLastMs : -1;
    return gSysRunning ? nd_now_ms() - gSysLastMs : -1;
}

// 1 when echo cancellation is active on the microphone.
int nd_audio_aec_active(void) { return gMicAECActive; }

// Restart one source (watchdog, or a new microphone choice).
void nd_audio_restart(int source, const char *mic_uid, int aec) {
    NSString *uid = mic_uid ? [NSString stringWithUTF8String:mic_uid] : @"";
    dispatch_async(dispatch_get_main_queue(), ^{
        if (source == 0) {
            if (!gMicRunning && !gMic) return;
            nd_mic_stop();
            gMicUID = uid; gMicAEC = aec;
            gMicRunning = 1;
            if (nd_mic_build() != 0) gMicRunning = 0;
        } else if (gSysRunning) {
            nd_sys_schedule_rebuild();
        }
    });
}

// ------------------------------------------------------------------ public: input devices

// JSON array of {"uid","name","transport","default"} for devices that can record.
char *nd_audio_inputs(void) {
    @autoreleasepool {
        NSMutableArray *out = [NSMutableArray array];
        AudioObjectPropertyAddress da = { kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
        UInt32 sz = 0;
        AudioObjectID def = nd_default_device(kAudioHardwarePropertyDefaultInputDevice);
        if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &da, 0, NULL, &sz) == noErr && sz > 0) {
            UInt32 n = sz / sizeof(AudioObjectID);
            AudioObjectID *ids = malloc(sz);
            if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &da, 0, NULL, &sz, ids) == noErr) {
                for (UInt32 i = 0; i < n; i++) {
                    AudioObjectPropertyAddress sa = { kAudioDevicePropertyStreams, kAudioObjectPropertyScopeInput, kAudioObjectPropertyElementMain };
                    UInt32 ss = 0;
                    if (AudioObjectGetPropertyDataSize(ids[i], &sa, 0, NULL, &ss) != noErr || ss == 0) continue;
                    NSString *uid = nd_string_prop(ids[i], kAudioDevicePropertyDeviceUID);
                    NSString *name = nd_string_prop(ids[i], kAudioObjectPropertyName);
                    if (!uid || !name || [name hasPrefix:@"BeheNotch"]) continue;
                    AudioObjectPropertyAddress ta = { kAudioDevicePropertyTransportType, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
                    UInt32 t = 0; UInt32 ts = sizeof(t);
                    AudioObjectGetPropertyData(ids[i], &ta, 0, NULL, &ts, &t);
                    if (t == kAudioDeviceTransportTypeAggregate) continue;
                    NSString *transport = @"other";
                    if (t == kAudioDeviceTransportTypeBuiltIn) transport = @"builtin";
                    else if (t == kAudioDeviceTransportTypeBluetooth || t == kAudioDeviceTransportTypeBluetoothLE) transport = @"bluetooth";
                    else if (t == kAudioDeviceTransportTypeUSB) transport = @"usb";
                    else if (t == kAudioDeviceTransportTypeVirtual) transport = @"virtual";
                    else if (t == kAudioDeviceTransportTypeContinuityCaptureWired || t == kAudioDeviceTransportTypeContinuityCaptureWireless) transport = @"iphone";
                    [out addObject:@{ @"uid": uid, @"name": name, @"transport": transport, @"default": (ids[i] == def) ? @YES : @NO }];
                }
            }
            free(ids);
        }
        NSData *j = [NSJSONSerialization dataWithJSONObject:out options:0 error:nil];
        NSString *s = j ? [[NSString alloc] initWithData:j encoding:NSUTF8StringEncoding] : @"[]";
        return strdup(s.UTF8String);
    }
}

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
                        NSString *bundle = nd_string_prop(ids[i], kAudioProcessPropertyBundleID) ?: @"";
                        AudioObjectPropertyAddress pa = { kAudioProcessPropertyPID, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
                        pid_t pid = 0; UInt32 ps = sizeof(pid);
                        AudioObjectGetPropertyData(ids[i], &pa, 0, NULL, &ps, &pid);
                        [out addObject:@{ @"pid": @(pid), @"bundle": bundle }];
                    }
                }
                free(ids);
            }
        } else {
            AudioObjectID dev = nd_default_device(kAudioHardwarePropertyDefaultInputDevice);
            AudioObjectPropertyAddress ra = { kAudioDevicePropertyDeviceIsRunningSomewhere, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain };
            UInt32 running = 0; UInt32 sz = sizeof(running);
            if (AudioObjectGetPropertyData(dev, &ra, 0, NULL, &sz, &running) == noErr && running) [out addObject:@{ @"pid": @0, @"bundle": @"" }];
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

void nd_run_loop_for(double secs) {
    [[NSRunLoop currentRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:secs]];
}
