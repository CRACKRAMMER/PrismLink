/*
 * PrismLink macOS Zero-Copy ScreenCaptureKit -> VideoToolbox (VTCompressionSession)
 * + ScreenCaptureKit Native System Audio Objective-C Bridge.
 *
 * Captures GPU-resident IOSurface/CVPixelBuffer frames on macOS 12.3+ and feeds them directly
 * to VideoToolbox in zero-latency real-time mode (no B-frame reordering, Annex-B start codes
 * with VPS/SPS/PPS prepended on every IDR keyframe).
 */

#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <VideoToolbox/VideoToolbox.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>

#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

typedef void (*PlMacVideoCallback)(
    void *userdata,
    const uint8_t *annexb_data,
    size_t len,
    uint64_t pts_us,
    int is_idr,
    uint32_t encode_us
);

typedef void (*PlMacAudioCallback)(
    void *userdata,
    const float *interleaved_pcm,
    uint32_t sample_count,
    uint32_t sample_rate,
    uint16_t channels
);

static void append_start_code(NSMutableData *dst) {
    static const uint8_t sc[4] = {0, 0, 0, 1};
    [dst appendBytes:sc length:4];
}

static void convert_sample_buffer_to_annexb(
    CMSampleBufferRef sampleBuffer,
    CMVideoCodecType codecType,
    BOOL isKeyFrame,
    NSMutableData *outData
) {
    [outData setLength:0];
    CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sampleBuffer);
    if (isKeyFrame && fmt) {
        if (codecType == kCMVideoCodecType_H264) {
            size_t count = 0;
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, 0, NULL, NULL, &count, NULL);
            for (size_t i = 0; i < count; i++) {
                const uint8_t *ps = NULL;
                size_t psLen = 0;
                if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, i, &ps, &psLen, NULL, NULL) == noErr && ps && psLen > 0) {
                    append_start_code(outData);
                    [outData appendBytes:ps length:psLen];
                }
            }
        } else if (codecType == kCMVideoCodecType_HEVC) {
            size_t count = 0;
            CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(fmt, 0, NULL, NULL, &count, NULL);
            for (size_t i = 0; i < count; i++) {
                const uint8_t *ps = NULL;
                size_t psLen = 0;
                if (CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(fmt, i, &ps, &psLen, NULL, NULL) == noErr && ps && psLen > 0) {
                    append_start_code(outData);
                    [outData appendBytes:ps length:psLen];
                }
            }
        }
    }

    CMBlockBufferRef blockBuf = CMSampleBufferGetDataBuffer(sampleBuffer);
    if (!blockBuf) return;
    size_t lengthAtOffset = 0;
    size_t totalLen = 0;
    char *dataPtr = NULL;
    if (CMBlockBufferGetDataPointer(blockBuf, 0, &lengthAtOffset, &totalLen, &dataPtr) != kCMBlockBufferNoErr
        || totalLen == 0) {
        return;
    }
    /* Guard against non-contiguous multi-segment CMBlockBuffers (common on large 2K/4K IDRs) so we
     * NEVER read out-of-bounds past `lengthAtOffset` (Audit #7). */
    NSMutableData *contiguousBuf = nil;
    const uint8_t *srcBytes = (const uint8_t *)dataPtr;
    if (!srcBytes || lengthAtOffset < totalLen || !CMBlockBufferIsRangeContiguous(blockBuf, 0, totalLen)) {
        contiguousBuf = [NSMutableData dataWithLength:totalLen];
        if (!contiguousBuf
            || CMBlockBufferCopyDataBytes(blockBuf, 0, totalLen, contiguousBuf.mutableBytes) != kCMBlockBufferNoErr) {
            return;
        }
        srcBytes = (const uint8_t *)contiguousBuf.bytes;
    }

    if (codecType == kCMVideoCodecType_AV1) {
        [outData appendBytes:srcBytes length:totalLen];
        return;
    }

    size_t offset = 0;
    while (offset + 4 <= totalLen) {
        uint32_t nalLen = 0;
        memcpy(&nalLen, srcBytes + offset, 4);
        nalLen = CFSwapInt32BigToHost(nalLen);
        offset += 4;
        if (nalLen == 0 || offset + nalLen > totalLen) break;
        append_start_code(outData);
        [outData appendBytes:(srcBytes + offset) length:nalLen];
        offset += nalLen;
    }
}

@interface PlSckStreamDelegate : NSObject <SCStreamOutput, SCStreamDelegate> {
@public
    _Atomic int _forceIdrFlag;
    _Atomic int _stopped;
    _Atomic int _streamError;
    CVPixelBufferRef _lastPixelBuf;
    uint64_t _lastSubmitNs;
    uint64_t _nextSlotNs;
    BOOL _hasNextSlot;
    BOOL _pendingRealFrame;
    CMTime _lastPts;
    BOOL _hasLastPts;
}
@property (nonatomic, assign) VTCompressionSessionRef vtSession;
@property (nonatomic, assign) CMVideoCodecType codecType;
@property (nonatomic, assign) PlMacVideoCallback videoCb;
@property (nonatomic, assign) void *videoUserdata;
@property (nonatomic, assign) PlMacAudioCallback audioCb;
@property (nonatomic, assign) void *audioUserdata;
@property (nonatomic, assign) int constantFps;
@property (nonatomic, assign) uint64_t frameIntervalNs;
@property (nonatomic, strong) dispatch_source_t cfrTimer;
@property (nonatomic, strong) NSMutableData *scratchAnnexB;
@property (nonatomic, strong) NSMutableData *scratchPcm;
@end

static void vt_output_callback(
    void *outputCallbackRefCon,
    void *sourceFrameRefCon,
    OSStatus status,
    VTEncodeInfoFlags infoFlags,
    CMSampleBufferRef sampleBuffer
) {
    (void)sourceFrameRefCon;
    (void)infoFlags;
    if (status != noErr || !sampleBuffer || !CMSampleBufferDataIsReady(sampleBuffer)) {
        return;
    }
    PlSckStreamDelegate *del = (__bridge PlSckStreamDelegate *)outputCallbackRefCon;
    if (!del || atomic_load_explicit(&del->_stopped, memory_order_acquire) || !del.videoCb) {
        return;
    }

    BOOL isKey = YES;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, false);
    if (attachments && CFArrayGetCount(attachments) > 0) {
        CFDictionaryRef dict = (CFDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
        if (dict) {
            CFBooleanRef notSync = (CFBooleanRef)CFDictionaryGetValue(dict, kCMSampleAttachmentKey_NotSync);
            if (notSync && CFBooleanGetValue(notSync)) {
                isKey = NO;
            }
        }
    }

    convert_sample_buffer_to_annexb(sampleBuffer, del.codecType, isKey, del.scratchAnnexB);
    if (del.scratchAnnexB.length == 0) return;

    CMTime pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
    double ptsSec = CMTIME_IS_VALID(pts) ? CMTimeGetSeconds(pts) : 0.0;
    if (!(ptsSec >= 0.0)) ptsSec = 0.0;
    uint64_t ptsUs = (uint64_t)(ptsSec * 1000000.0);
    del.videoCb(
        del.videoUserdata,
        (const uint8_t *)del.scratchAnnexB.bytes,
        del.scratchAnnexB.length,
        ptsUs,
        isKey ? 1 : 0,
        500
    );
}

@implementation PlSckStreamDelegate
- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    (void)stream;
    (void)error;
    if (!atomic_load_explicit(&_stopped, memory_order_acquire)) {
        atomic_store_explicit(&_streamError, 1, memory_order_release);
    }
}

- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer ofType:(SCStreamOutputType)type {
    (void)stream;
    if (atomic_load_explicit(&_stopped, memory_order_acquire)) return;
    if (!sampleBuffer || !CMSampleBufferIsValid(sampleBuffer)) return;

    if (type == SCStreamOutputTypeScreen && self.vtSession) {
        CVImageBufferRef imgBuf = CMSampleBufferGetImageBuffer(sampleBuffer);
        if (!imgBuf) return;
        /* Always retain the latest GPU CVPixelBuffer (zero-copy CF retain) in both CFR and VFR
         * modes so PLI/IDR requests on a completely static desktop can immediately re-encode a
         * keyframe without waiting indefinitely for compositor damage. */
        if (_lastPixelBuf) {
            CFRelease(_lastPixelBuf);
        }
        _lastPixelBuf = (CVPixelBufferRef)CFRetain(imgBuf);
        if (self.constantFps) {
            uint64_t intervalNs = self.frameIntervalNs;
            if (intervalNs > 0) {
                uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                uint64_t earlySlackNs = intervalNs / 6;
                if (earlySlackNs > 1500000ULL) earlySlackNs = 1500000ULL;
                uint64_t repeatGraceNs = intervalNs / 4;
                if (repeatGraceNs > 1500000ULL) repeatGraceNs = 1500000ULL;
                BOOL wantIdr = (atomic_load_explicit(&_forceIdrFlag, memory_order_acquire) != 0);

                if (_hasNextSlot && !wantIdr && (nowNs + earlySlackNs < _nextSlotNs)) {
                    /* Arrived ahead of the strict CFR slot (e.g. shortly after a repeat or from a
                     * higher-refresh display). Hold the latest frame in `_lastPixelBuf` and arm
                     * the timer to encode cleanly right on `_nextSlotNs` with zero double-fire. */
                    _pendingRealFrame = YES;
                    if (self.cfrTimer && !atomic_load_explicit(&_stopped, memory_order_acquire)) {
                        uint64_t waitNs = (_nextSlotNs > nowNs) ? (_nextSlotNs - nowNs) : 0ULL;
                        dispatch_source_set_timer(
                            self.cfrTimer,
                            dispatch_time(DISPATCH_TIME_NOW, (int64_t)waitNs),
                            DISPATCH_TIME_FOREVER,
                            intervalNs / 40
                        );
                    }
                    return;
                }

                if (!_hasNextSlot || wantIdr || (_nextSlotNs + intervalNs <= nowNs)) {
                    _nextSlotNs = nowNs + intervalNs;
                } else {
                    _nextSlotNs += intervalNs;
                }
                _hasNextSlot = YES;
                _pendingRealFrame = NO;
                if (self.cfrTimer && !atomic_load_explicit(&_stopped, memory_order_acquire)) {
                    uint64_t nextRepeatAt = _nextSlotNs + repeatGraceNs;
                    uint64_t waitNs = (nextRepeatAt > nowNs) ? (nextRepeatAt - nowNs) : intervalNs;
                    dispatch_source_set_timer(
                        self.cfrTimer,
                        dispatch_time(DISPATCH_TIME_NOW, (int64_t)waitNs),
                        DISPATCH_TIME_FOREVER,
                        intervalNs / 20
                    );
                }
            }
        }
        _lastSubmitNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        CMTime pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer);
        if (!CMTIME_IS_VALID(pts)) {
            pts = CMClockGetTime(CMClockGetHostTimeClock());
        }
        if (_hasLastPts && CMTimeCompare(pts, _lastPts) <= 0) {
            pts = CMTimeAdd(_lastPts, CMTimeMake(1, 1000));
        }
        _lastPts = pts;
        _hasLastPts = YES;
        NSDictionary *frameProps = nil;
        if (atomic_exchange_explicit(&_forceIdrFlag, 0, memory_order_acq_rel)) {
            frameProps = @{ (__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES };
        }
        VTCompressionSessionEncodeFrame(
            self.vtSession,
            imgBuf,
            pts,
            kCMTimeInvalid,
            (__bridge CFDictionaryRef)frameProps,
            NULL,
            NULL
        );
    } else if (type == SCStreamOutputTypeAudio && self.audioCb) {
        CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sampleBuffer);
        const AudioStreamBasicDescription *asbd = fmt ? CMAudioFormatDescriptionGetStreamBasicDescription(fmt) : NULL;
        if (!asbd || !(asbd->mFormatFlags & kAudioFormatFlagIsFloat)) return;

        size_t ablSize = 0;
        if (CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
                sampleBuffer, &ablSize, NULL, 0, NULL, NULL, 0, NULL) != noErr || ablSize == 0) {
            return;
        }
        _Alignas(AudioBufferList) uint8_t stackBuf[512];
        AudioBufferList *abl = (ablSize <= sizeof(stackBuf))
            ? (AudioBufferList *)(void *)stackBuf
            : (AudioBufferList *)malloc(ablSize);
        if (!abl) return;

        CMBlockBufferRef retainedBlock = NULL;
        OSStatus ablErr = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer,
            NULL,
            abl,
            ablSize,
            NULL,
            NULL,
            kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            &retainedBlock
        );
        if (ablErr == noErr && abl->mNumberBuffers > 0) {
            uint32_t sr = (uint32_t)asbd->mSampleRate;
            uint16_t ch = (uint16_t)asbd->mChannelsPerFrame;
            if (ch == 0) ch = (uint16_t)abl->mNumberBuffers;
            if (ch == 0) ch = 2;

            BOOL isPlanar = ((asbd->mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0) && (abl->mNumberBuffers >= ch);
            if (isPlanar) {
                uint32_t frames = (uint32_t)(abl->mBuffers[0].mDataByteSize / sizeof(float));
                for (UInt32 b = 1; b < ch; b++) {
                    uint32_t bFrames = (uint32_t)(abl->mBuffers[b].mDataByteSize / sizeof(float));
                    if (bFrames < frames) frames = bFrames;
                }
                uint32_t totalSamples = frames * (uint32_t)ch;
                if (frames > 0) {
                    if (!self.scratchPcm) {
                        self.scratchPcm = [NSMutableData dataWithLength:(NSUInteger)totalSamples * sizeof(float)];
                    } else {
                        [self.scratchPcm setLength:(NSUInteger)totalSamples * sizeof(float)];
                    }
                    float *dst = (float *)self.scratchPcm.mutableBytes;
                    if (dst) {
                        for (uint16_t c = 0; c < ch; c++) {
                            const float *plane = (const float *)abl->mBuffers[c].mData;
                            if (!plane) continue;
                            for (uint32_t f = 0; f < frames; f++) {
                                dst[f * ch + c] = plane[f];
                            }
                        }
                        self.audioCb(self.audioUserdata, dst, totalSamples, sr, ch);
                    }
                }
            } else if (abl->mBuffers[0].mData && abl->mBuffers[0].mDataByteSize >= sizeof(float)) {
                uint32_t sampleCount = (uint32_t)(abl->mBuffers[0].mDataByteSize / sizeof(float));
                self.audioCb(self.audioUserdata, (const float *)abl->mBuffers[0].mData, sampleCount, sr, ch);
            }
        }
        if (retainedBlock) {
            CFRelease(retainedBlock);
        }
        if ((void *)abl != (void *)stackBuf) {
            free(abl);
        }
    }
}
@end

typedef struct {
    void *streamPtr;       /* CFBridgingRetain(SCStream *) */
    void *delegatePtr;     /* CFBridgingRetain(PlSckStreamDelegate *) */
    void *captureQueuePtr; /* CFBridgingRetain(dispatch_queue_t) */
    void *cfrTimerPtr;     /* CFBridgingRetain(dispatch_source_t) */
    VTCompressionSessionRef vtSession;
} PlMacSckSession;

/* codec_id: 1=H264, 2=HEVC, 3=AV1 */
void *pl_sck_vt_create(
    uint32_t display_id,
    uint32_t width,
    uint32_t height,
    uint32_t fps,
    uint32_t bitrate_kbps,
    uint32_t codec_id,
    int hdr10,
    int constant_fps,
    PlMacVideoCallback video_cb,
    void *video_userdata,
    PlMacAudioCallback audio_cb,
    void *audio_userdata
) {
    if (@available(macOS 12.3, *)) {
        __block SCDisplay *targetDisplay = nil;
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        [SCShareableContent getShareableContentWithCompletionHandler:^(SCShareableContent *content, NSError *error) {
            if (!error && content.displays.count > 0) {
                for (SCDisplay *d in content.displays) {
                    if (d.displayID == display_id) {
                        targetDisplay = d;
                        break;
                    }
                }
                if (!targetDisplay) {
                    targetDisplay = content.displays.firstObject;
                }
            }
            dispatch_semaphore_signal(sem);
        }];
        dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC));
        if (!targetDisplay) {
            return NULL;
        }

        CMVideoCodecType vtCodec = kCMVideoCodecType_HEVC;
        if (codec_id == 1) vtCodec = kCMVideoCodecType_H264;
        else if (codec_id == 3) vtCodec = kCMVideoCodecType_AV1;

        PlSckStreamDelegate *del = [[PlSckStreamDelegate alloc] init];
        del.codecType = vtCodec;
        del.videoCb = video_cb;
        del.videoUserdata = video_userdata;
        del.audioCb = audio_cb;
        del.audioUserdata = audio_userdata;
        del.constantFps = (constant_fps != 0 && video_cb != NULL) ? 1 : 0;
        uint32_t clampedFps = (fps >= 1 && fps <= 240) ? fps : 60;
        del.frameIntervalNs = (uint64_t)(NSEC_PER_SEC / clampedFps);
        del.scratchAnnexB = video_cb ? [NSMutableData dataWithCapacity:256 * 1024] : nil;

        VTCompressionSessionRef vt = NULL;
        if (video_cb) {
            OSStatus st = VTCompressionSessionCreate(
                NULL,
                (int32_t)width,
                (int32_t)height,
                vtCodec,
                NULL,
                NULL,
                NULL,
                vt_output_callback,
                (__bridge void *)del,
                &vt
            );
            if (st != noErr || !vt) {
                return NULL;
            }
            VTSessionSetProperty(vt, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
            VTSessionSetProperty(vt, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse);
            int32_t fpsVal = (int32_t)(fps > 0 ? fps : 60);
            CFNumberRef fpsNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &fpsVal);
            VTSessionSetProperty(vt, kVTCompressionPropertyKey_ExpectedFrameRate, fpsNum);
            CFRelease(fpsNum);
            int32_t bps = (int32_t)((bitrate_kbps > 0 ? bitrate_kbps : 20000) * 1000);
            CFNumberRef bpsNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &bps);
            VTSessionSetProperty(vt, kVTCompressionPropertyKey_AverageBitRate, bpsNum);
            CFRelease(bpsNum);
            if (hdr10 && vtCodec == kCMVideoCodecType_HEVC) {
                VTSessionSetProperty(vt, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_HEVC_Main10_AutoLevel);
            }
            VTCompressionSessionPrepareToEncodeFrames(vt);
            del.vtSession = vt;
        }

        SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:targetDisplay excludingWindows:@[]];
        SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
        cfg.width = width;
        cfg.height = height;
        cfg.minimumFrameInterval = CMTimeMake(1, (int32_t)(fps > 0 ? fps : 60));
        cfg.pixelFormat = hdr10 ? kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange : kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        cfg.showsCursor = YES;
        cfg.queueDepth = del.constantFps ? 4 : 3;
        if (@available(macOS 13.0, *)) {
            if (audio_cb) {
                cfg.capturesAudio = YES;
                cfg.sampleRate = 48000;
                cfg.channelCount = 2;
            }
        }

        SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:del];
        dispatch_queue_t q = dispatch_queue_create("com.crackrammer.prismlink.sck.capture", DISPATCH_QUEUE_SERIAL);
        NSError *addErr = nil;
        if (video_cb) {
            if (![stream addStreamOutput:del type:SCStreamOutputTypeScreen sampleHandlerQueue:q error:&addErr]) {
                atomic_store_explicit(&del->_stopped, 1, memory_order_release);
                del.vtSession = NULL;
                del.videoCb = NULL;
                del.audioCb = NULL;
                del.videoUserdata = NULL;
                del.audioUserdata = NULL;
                if (vt) {
                    VTCompressionSessionInvalidate(vt);
                    CFRelease(vt);
                }
                return NULL;
            }
        }
        if (@available(macOS 13.0, *)) {
            if (audio_cb) {
                if (![stream addStreamOutput:del type:SCStreamOutputTypeAudio sampleHandlerQueue:q error:&addErr]) {
                    atomic_store_explicit(&del->_stopped, 1, memory_order_release);
                    del.vtSession = NULL;
                    del.videoCb = NULL;
                    del.audioCb = NULL;
                    del.videoUserdata = NULL;
                    del.audioUserdata = NULL;
                    if (vt) {
                        VTCompressionSessionInvalidate(vt);
                        CFRelease(vt);
                    }
                    return NULL;
                }
            }
        }

        __block BOOL started = NO;
        dispatch_semaphore_t startSem = dispatch_semaphore_create(0);
        [stream startCaptureWithCompletionHandler:^(NSError *err) {
            started = (err == nil);
            dispatch_semaphore_signal(startSem);
        }];
        dispatch_semaphore_wait(startSem, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC));
        if (!started) {
            // Stop capture and drain the serial sample queue BEFORE releasing `vt` and returning
            // NULL so late frames after a 3s timeout can NEVER touch freed VT/Rust callbacks (P0-6).
            atomic_store_explicit(&del->_stopped, 1, memory_order_release);
            dispatch_semaphore_t stopSem = dispatch_semaphore_create(0);
            [stream stopCaptureWithCompletionHandler:^(NSError *err) {
                (void)err;
                dispatch_semaphore_signal(stopSem);
            }];
            dispatch_semaphore_wait(stopSem, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC));
            dispatch_sync(q, ^{
                del.vtSession = NULL;
                del.videoCb = NULL;
                del.audioCb = NULL;
                del.videoUserdata = NULL;
                del.audioUserdata = NULL;
            });
            if (vt) {
                VTCompressionSessionInvalidate(vt);
                CFRelease(vt);
            }
            return NULL;
        }

        PlMacSckSession *sess = (PlMacSckSession *)calloc(1, sizeof(PlMacSckSession));
        if (!sess) {
            dispatch_semaphore_t stopSem = dispatch_semaphore_create(0);
            [stream stopCaptureWithCompletionHandler:^(NSError *err) {
                (void)err;
                dispatch_semaphore_signal(stopSem);
            }];
            dispatch_semaphore_wait(stopSem, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC));
            if (vt) {
                VTCompressionSessionInvalidate(vt);
                CFRelease(vt);
            }
            return NULL;
        }
        dispatch_source_t cfrTimer = nil;
        if (del.constantFps && vt) {
            cfrTimer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, q);
            if (cfrTimer) {
                del.cfrTimer = cfrTimer;
                uint64_t intervalNs = del.frameIntervalNs;
                /* One-shot resettable timer: armed on each real SCStream frame and re-armed on
                 * each synthetic repeat so repeats only fire after a full idle frameIntervalNs. */
                dispatch_source_set_timer(
                    cfrTimer,
                    dispatch_time(DISPATCH_TIME_NOW, (int64_t)intervalNs),
                    DISPATCH_TIME_FOREVER,
                    intervalNs / 10
                );
                dispatch_source_set_event_handler(cfrTimer, ^{
                    if (atomic_load_explicit(&del->_stopped, memory_order_acquire)) return;
                    uint64_t repeatGraceNs = intervalNs / 4;
                    if (repeatGraceNs > 1500000ULL) repeatGraceNs = 1500000ULL;
                    if (!del.vtSession || !del->_lastPixelBuf) {
                        dispatch_source_set_timer(
                            cfrTimer,
                            dispatch_time(DISPATCH_TIME_NOW, (int64_t)intervalNs),
                            DISPATCH_TIME_FOREVER,
                            intervalNs / 20
                        );
                        return;
                    }
                    uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
                    uint64_t dueNs = del->_pendingRealFrame
                        ? del->_nextSlotNs
                        : (del->_nextSlotNs + repeatGraceNs);
                    if (del->_hasNextSlot && nowNs + 200000ULL < dueNs) {
                        dispatch_source_set_timer(
                            cfrTimer,
                            dispatch_time(DISPATCH_TIME_NOW, (int64_t)(dueNs - nowNs)),
                            DISPATCH_TIME_FOREVER,
                            intervalNs / 40
                        );
                        return;
                    }
                    del->_lastSubmitNs = nowNs;
                    del->_pendingRealFrame = NO;
                    if (del->_hasNextSlot && del->_nextSlotNs + intervalNs > nowNs) {
                        del->_nextSlotNs += intervalNs;
                    } else {
                        del->_nextSlotNs = nowNs + intervalNs;
                    }
                    del->_hasNextSlot = YES;
                    CMTime pts = CMClockGetTime(CMClockGetHostTimeClock());
                    if (del->_hasLastPts && CMTimeCompare(pts, del->_lastPts) <= 0) {
                        pts = CMTimeAdd(del->_lastPts, CMTimeMake(1, 1000));
                    }
                    del->_lastPts = pts;
                    del->_hasLastPts = YES;
                    NSDictionary *frameProps = nil;
                    if (atomic_exchange_explicit(&del->_forceIdrFlag, 0, memory_order_acq_rel)) {
                        frameProps = @{ (__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES };
                    }
                    VTCompressionSessionEncodeFrame(
                        del.vtSession,
                        del->_lastPixelBuf,
                        pts,
                        kCMTimeInvalid,
                        (__bridge CFDictionaryRef)frameProps,
                        NULL,
                        NULL
                    );
                    uint64_t nextRepeatAt = del->_nextSlotNs + repeatGraceNs;
                    uint64_t waitNs = (nextRepeatAt > nowNs) ? (nextRepeatAt - nowNs) : intervalNs;
                    dispatch_source_set_timer(
                        cfrTimer,
                        dispatch_time(DISPATCH_TIME_NOW, (int64_t)waitNs),
                        DISPATCH_TIME_FOREVER,
                        intervalNs / 20
                    );
                });
                dispatch_resume(cfrTimer);
            }
        }
        sess->streamPtr = (void *)CFBridgingRetain(stream);
        sess->delegatePtr = (void *)CFBridgingRetain(del);
        sess->captureQueuePtr = (void *)CFBridgingRetain(q);
        sess->cfrTimerPtr = cfrTimer ? (void *)CFBridgingRetain(cfrTimer) : NULL;
        sess->vtSession = vt;
        return sess;
    }
    return NULL;
}

int pl_sck_vt_take_stream_error(void *opaque) {
    PlMacSckSession *sess = (PlMacSckSession *)opaque;
    if (!sess || !sess->delegatePtr) return 0;
    PlSckStreamDelegate *del = (__bridge PlSckStreamDelegate *)sess->delegatePtr;
    return atomic_exchange_explicit(&del->_streamError, 0, memory_order_acq_rel);
}

void pl_sck_vt_update_bitrate(void *opaque, uint32_t bitrate_kbps) {
    PlMacSckSession *sess = (PlMacSckSession *)opaque;
    if (!sess || !sess->vtSession) return;
    int32_t bps = (int32_t)((bitrate_kbps > 500 ? bitrate_kbps : 500) * 1000);
    CFNumberRef bpsNum = CFNumberCreate(NULL, kCFNumberSInt32Type, &bps);
    VTSessionSetProperty(sess->vtSession, kVTCompressionPropertyKey_AverageBitRate, bpsNum);
    CFRelease(bpsNum);
}

void pl_sck_vt_force_idr(void *opaque) {
    PlMacSckSession *sess = (PlMacSckSession *)opaque;
    if (!sess || !sess->delegatePtr) return;
    PlSckStreamDelegate *del = (__bridge PlSckStreamDelegate *)sess->delegatePtr;
    atomic_store_explicit(&del->_forceIdrFlag, 1, memory_order_release);
    /* In VFR mode on a completely static desktop, ScreenCaptureKit delivers no new frames;
     * dispatch onto captureQueue to immediately emit a forced IDR from `_lastPixelBuf`. */
    if (sess->captureQueuePtr) {
        dispatch_queue_t q = (__bridge dispatch_queue_t)sess->captureQueuePtr;
        dispatch_async(q, ^{
            if (atomic_load_explicit(&del->_stopped, memory_order_acquire)) return;
            if (del.constantFps || !del.vtSession || !del->_lastPixelBuf) return;
            uint64_t nowNs = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
            if (del->_lastSubmitNs > 0 && nowNs > del->_lastSubmitNs
                && (nowNs - del->_lastSubmitNs) < 16000000ULL) {
                return;
            }
            if (!atomic_exchange_explicit(&del->_forceIdrFlag, 0, memory_order_acq_rel)) return;
            del->_lastSubmitNs = nowNs;
            CMTime pts = CMClockGetTime(CMClockGetHostTimeClock());
            if (del->_hasLastPts && CMTimeCompare(pts, del->_lastPts) <= 0) {
                pts = CMTimeAdd(del->_lastPts, CMTimeMake(1, 1000));
            }
            del->_lastPts = pts;
            del->_hasLastPts = YES;
            NSDictionary *frameProps = @{ (__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES };
            VTCompressionSessionEncodeFrame(
                del.vtSession,
                del->_lastPixelBuf,
                pts,
                kCMTimeInvalid,
                (__bridge CFDictionaryRef)frameProps,
                NULL,
                NULL
            );
        });
    }
}

void pl_sck_vt_destroy(void *opaque) {
    PlMacSckSession *sess = (PlMacSckSession *)opaque;
    if (!sess) return;
    PlSckStreamDelegate *del = sess->delegatePtr
        ? (__bridge PlSckStreamDelegate *)sess->delegatePtr
        : nil;
    if (del) {
        atomic_store_explicit(&del->_stopped, 1, memory_order_release);
    }
    if (sess->streamPtr) {
        if (@available(macOS 12.3, *)) {
            SCStream *stream = (SCStream *)CFBridgingRelease(sess->streamPtr);
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);
            [stream stopCaptureWithCompletionHandler:^(NSError *err) {
                (void)err;
                dispatch_semaphore_signal(sem);
            }];
            dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC));
        }
    }
    if (sess->cfrTimerPtr) {
        dispatch_source_t timer = (dispatch_source_t)CFBridgingRelease(sess->cfrTimerPtr);
        sess->cfrTimerPtr = NULL;
        if (timer) {
            dispatch_source_cancel(timer);
        }
    }
    if (sess->captureQueuePtr) {
        dispatch_queue_t q = (dispatch_queue_t)CFBridgingRelease(sess->captureQueuePtr);
        if (q && del) {
            /* Drain all in-flight SCStream & CFR timer callbacks before releasing vtSession. */
            dispatch_sync(q, ^{
                del.cfrTimer = nil;
                del.vtSession = NULL;
                del.audioCb = NULL;
                if (del->_lastPixelBuf) {
                    CFRelease(del->_lastPixelBuf);
                    del->_lastPixelBuf = NULL;
                }
            });
        }
    } else if (del) {
        del.cfrTimer = nil;
        del.vtSession = NULL;
        del.audioCb = NULL;
        if (del->_lastPixelBuf) {
            CFRelease(del->_lastPixelBuf);
            del->_lastPixelBuf = NULL;
        }
    }
    if (sess->vtSession) {
        VTCompressionSessionCompleteFrames(sess->vtSession, kCMTimeInvalid);
        VTCompressionSessionInvalidate(sess->vtSession);
        CFRelease(sess->vtSession);
        sess->vtSession = NULL;
    }
    if (del) {
        del.videoCb = NULL;
        del.videoUserdata = NULL;
        del.audioUserdata = NULL;
    }
    if (sess->delegatePtr) {
        CFRelease(sess->delegatePtr);
        sess->delegatePtr = NULL;
    }
    free(sess);
}
