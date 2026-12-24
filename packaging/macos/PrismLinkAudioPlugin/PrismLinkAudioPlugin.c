/* PrismLink User-Space CoreAudio AudioServerPlugIn (BlackHole-style zero-kext virtual mic).
 *
 * Build on macOS:
 *   clang -shared -fPIC -O2 -framework CoreFoundation -framework CoreAudio \
 *         PrismLinkAudioPlugin.c -o PrismLinkVirtualMic.driver/Contents/MacOS/PrismLinkVirtualMic
 * Install:
 *   cp -R PrismLinkVirtualMic.driver /Library/Audio/Plug-Ins/HAL/
 *   sudo launchctl kickstart -kp system/com.apple.audio.coreaudiod
 */

#include <stdint.h>
#include <stdatomic.h>
#include <string.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#if defined(__APPLE__)
#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>
#include <dispatch/dispatch.h>
#include <mach/mach_time.h>
#endif

/* Controlled directory outside world-writable /tmp (H-4) */
#define PL_VMIC_SHM_DIR "/Library/Application Support/PrismLink"
#define PL_VMIC_SHM_PATH "/Library/Application Support/PrismLink/vmic.shm"
#define PL_VMIC_RING_FRAMES 8192U
#define PL_VMIC_MAGIC 0x504C564DU

typedef struct PlVmicShmLayout {
    _Atomic uint32_t magic;
    _Atomic uint32_t sample_rate;
    _Atomic uint32_t write_idx;
    _Atomic uint32_t idle_idx; /* Last write cursor before idle, at the old read_idx offset. */
    _Atomic float samples[PL_VMIC_RING_FRAMES];
} PlVmicShmLayout;

static _Atomic(PlVmicShmLayout *) g_shm = NULL;
static _Atomic uint32_t g_local_read_idx = 0;
static _Atomic int g_primed = 0;
static _Atomic int g_reset_reader = 0;
static float g_last_sample = 0.0f;
static uint32_t g_wait_frames = 0;

_Static_assert(sizeof(PlVmicShmLayout) == 16U + PL_VMIC_RING_FRAMES * sizeof(float), "virtual mic shared ABI");
_Static_assert(__atomic_always_lock_free(sizeof(float), 0), "virtual mic samples must be lock-free");

#if defined(__clang__) || defined(__GNUC__)
__attribute__((unused))
#endif
static void pl_vmic_map_shm(void) {
    if (atomic_load_explicit(&g_shm, memory_order_acquire) != NULL) {
        return;
    }
    int dir_flags = O_RDONLY;
#ifdef O_DIRECTORY
    dir_flags |= O_DIRECTORY;
#endif
#ifdef O_NOFOLLOW
    dir_flags |= O_NOFOLLOW;
#endif
    int dir_fd = open(PL_VMIC_SHM_DIR, dir_flags);
    if (dir_fd < 0) {
        return;
    }
    struct stat dir_st;
    if (fstat(dir_fd, &dir_st) != 0 || !S_ISDIR(dir_st.st_mode) ||
        (dir_st.st_mode & (S_IWGRP | S_IWOTH)) != 0) {
        /* Refuse group/world-writable or missing SHM directory to prevent local audio injection. */
        close(dir_fd);
        return;
    }
    int flags = O_RDONLY;
#ifdef O_NOFOLLOW
    flags |= O_NOFOLLOW;
#endif
    int fd = openat(dir_fd, "vmic.shm", flags);
    close(dir_fd);
    if (fd < 0) {
        return;
    }
    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || st.st_nlink > 1U ||
        (st.st_mode & (S_IWGRP | S_IWOTH)) != 0 ||
        st.st_size < (off_t)sizeof(PlVmicShmLayout) ||
        (st.st_uid != dir_st.st_uid && st.st_uid != (uid_t)0)) {
        close(fd);
        return;
    }
    void *ptr = mmap(NULL, sizeof(PlVmicShmLayout), PROT_READ, MAP_SHARED, fd, 0);
    close(fd);
    if (ptr != MAP_FAILED) {
        PlVmicShmLayout *expected = NULL;
        if (!atomic_compare_exchange_strong_explicit(
                &g_shm, &expected, (PlVmicShmLayout *)ptr, memory_order_release, memory_order_relaxed)) {
            munmap(ptr, sizeof(PlVmicShmLayout));
        }
    }
}

/* 48 kHz mono. Count callback frames instead of reading the system clock on the IO thread.
 * A short utterance must drain even if it never fills the usual pre-roll buffer. */
void pl_vmic_read_io_frames(float *out_mono, uint32_t frame_count) {
    if (!out_mono || frame_count == 0U) {
        return;
    }
    if (atomic_load_explicit(&g_reset_reader, memory_order_acquire)) {
        atomic_store_explicit(&g_reset_reader, 0, memory_order_relaxed);
        g_last_sample = 0.0f;
        g_wait_frames = 0;
        atomic_store_explicit(&g_primed, 0, memory_order_relaxed);
    }
    PlVmicShmLayout *shm = atomic_load_explicit(&g_shm, memory_order_acquire);
    if (!shm || atomic_load_explicit(&shm->magic, memory_order_acquire) != PL_VMIC_MAGIC) {
        memset(out_mono, 0, (size_t)frame_count * sizeof(float));
        if (shm) {
            /* write_idx may already include the first packet of the next burst. */
            uint32_t end = atomic_load_explicit(&shm->idle_idx, memory_order_acquire);
            atomic_store_explicit(&g_local_read_idx, end, memory_order_relaxed);
        }
        g_last_sample = 0.0f;
        g_wait_frames = 0;
        atomic_store_explicit(&g_primed, 0, memory_order_relaxed);
        return;
    }
    const uint32_t w = atomic_load_explicit(&shm->write_idx, memory_order_acquire);
    uint32_t r = atomic_load_explicit(&g_local_read_idx, memory_order_relaxed);
    uint32_t avail = w - r;
    const uint32_t quantum = frame_count < 1920U ? frame_count : 1920U;
    const uint32_t target = quantum > 600U ? quantum * 2U : 1200U;
    const uint32_t high_water = quantum > 960U ? quantum * 4U : 3840U;
    const int starting = !atomic_load_explicit(&g_primed, memory_order_relaxed);
    if (starting && avail < target && (avail == 0U || g_wait_frames < 1200U)) {
        g_wait_frames = avail == 0U ? 0U : g_wait_frames + quantum;
        memset(out_mono, 0, (size_t)frame_count * sizeof(float));
        return;
    }
    g_wait_frames = 0;
    const uint32_t previous = r;
    const int trim = avail > high_water;
    const int can_crossfade = trim && !starting && avail <= PL_VMIC_RING_FRAMES;
    if (trim) {
        r = w - target;
        avail = target;
    }

    /* A large IO quantum can exceed the readable window. Never advance past w. */
    const uint32_t count = frame_count < avail ? frame_count : avail;
    const uint32_t fade_in = count < 96U ? count : 96U;
    const uint32_t xfade = count < 128U ? count : 128U;
    for (uint32_t i = 0; i < count; ++i) {
        float s = atomic_load_explicit(&shm->samples[(r + i) % PL_VMIC_RING_FRAMES], memory_order_relaxed);
        if ((starting || (trim && !can_crossfade)) && i < fade_in) {
            s *= (float)(i + 1U) / (float)fade_in;
        } else if (can_crossfade && i < xfade) {
            const float old = atomic_load_explicit(&shm->samples[(previous + i) % PL_VMIC_RING_FRAMES], memory_order_relaxed);
            const float t = (float)(i + 1U) / (float)xfade;
            s = old * (1.0f - t) + s * t;
        }
        out_mono[i] = s;
        g_last_sample = s;
    }
    for (uint32_t i = count; i < frame_count; ++i) {
        const uint32_t elapsed = i - count;
        const float gain = elapsed < 96U ? 1.0f - (float)(elapsed + 1U) / 96.0f : 0.0f;
        out_mono[i] = g_last_sample * gain;
    }
    if (count < frame_count) {
        g_last_sample = 0.0f;
    }
    atomic_store_explicit(&g_primed, count == frame_count, memory_order_relaxed);
    atomic_store_explicit(&g_local_read_idx, r + count, memory_order_release);
}

#if defined(__APPLE__)

enum {
    kPlObjectID_PlugIn = kAudioObjectPlugInObject,
    kPlObjectID_Device = 2,
    kPlObjectID_Stream_Input = 3
};

static const AudioServerPlugInHostInterface *g_host = NULL;
static _Atomic UInt32 g_ref_count = 0;
static _Atomic UInt32 g_io_clients = 0;
static _Atomic UInt32 g_io_running = 0;
static Float64 g_sample_rate = 48000.0;
static _Atomic UInt64 g_anchor_host_time = 0;
static Float64 g_host_ticks_per_frame = 0.0;

static HRESULT pl_query_interface(void *driver, REFIID uuid, LPVOID *out_iface) {
    CFUUIDRef req = CFUUIDCreateFromUUIDBytes(NULL, uuid);
    int match = CFEqual(req, IUnknownUUID) || CFEqual(req, kAudioServerPlugInDriverInterfaceUUID);
    CFRelease(req);
    if (!match) {
        *out_iface = NULL;
        return E_NOINTERFACE;
    }
    atomic_fetch_add_explicit(&g_ref_count, 1, memory_order_relaxed);
    *out_iface = driver;
    return S_OK;
}

static ULONG pl_add_ref(void *driver) {
    (void)driver;
    return (ULONG)(atomic_fetch_add_explicit(&g_ref_count, 1, memory_order_relaxed) + 1U);
}

static ULONG pl_release(void *driver) {
    (void)driver;
    UInt32 prev = atomic_load_explicit(&g_ref_count, memory_order_relaxed);
    while (prev > 0U) {
        if (atomic_compare_exchange_weak_explicit(
                &g_ref_count, &prev, prev - 1U, memory_order_relaxed, memory_order_relaxed)) {
            return (ULONG)(prev - 1U);
        }
    }
    return 0;
}

static OSStatus pl_initialize(AudioServerPlugInDriverRef driver, AudioServerPlugInHostRef host) {
    (void)driver;
    g_host = host;
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    Float64 ticks_per_sec = 1e9 * (Float64)tb.denom / (Float64)tb.numer;
    g_host_ticks_per_frame = ticks_per_sec / g_sample_rate;
    pl_vmic_map_shm();
    return 0;
}

static OSStatus pl_create_device(AudioServerPlugInDriverRef d, CFDictionaryRef desc, const AudioServerPlugInClientInfo *ci, AudioObjectID *out_id) {
    (void)d; (void)desc; (void)ci; (void)out_id;
    return kAudioHardwareUnsupportedOperationError;
}
static OSStatus pl_destroy_device(AudioServerPlugInDriverRef d, AudioObjectID id) {
    (void)d; (void)id;
    return kAudioHardwareUnsupportedOperationError;
}
static OSStatus pl_add_device_client(AudioServerPlugInDriverRef d, AudioObjectID id, const AudioServerPlugInClientInfo *ci) {
    (void)d; (void)id; (void)ci;
    return 0;
}
static OSStatus pl_remove_device_client(AudioServerPlugInDriverRef d, AudioObjectID id, const AudioServerPlugInClientInfo *ci) {
    (void)d; (void)id; (void)ci;
    return 0;
}
static OSStatus pl_perform_cfg_change(AudioServerPlugInDriverRef d, AudioObjectID id, UInt64 action, void *info) {
    (void)d; (void)id; (void)action; (void)info;
    return 0;
}
static OSStatus pl_abort_cfg_change(AudioServerPlugInDriverRef d, AudioObjectID id, UInt64 action, void *info) {
    (void)d; (void)id; (void)action; (void)info;
    return 0;
}

static Boolean pl_has_property(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress *addr) {
    (void)d; (void)pid;
    if (!addr) return false;
    switch (id) {
        case kPlObjectID_PlugIn:
            return addr->mSelector == kAudioObjectPropertyBaseClass
                || addr->mSelector == kAudioObjectPropertyClass
                || addr->mSelector == kAudioObjectPropertyOwnedObjects
                || addr->mSelector == kAudioPlugInPropertyDeviceList
                || addr->mSelector == kAudioPlugInPropertyResourceBundle;
        case kPlObjectID_Device:
            return addr->mSelector == kAudioObjectPropertyBaseClass
                || addr->mSelector == kAudioObjectPropertyClass
                || addr->mSelector == kAudioObjectPropertyName
                || addr->mSelector == kAudioObjectPropertyManufacturer
                || addr->mSelector == kAudioDevicePropertyDeviceUID
                || addr->mSelector == kAudioDevicePropertyModelUID
                || addr->mSelector == kAudioDevicePropertyTransportType
                || addr->mSelector == kAudioDevicePropertyDeviceIsAlive
                || addr->mSelector == kAudioDevicePropertyDeviceIsRunning
                || addr->mSelector == kAudioDevicePropertyStreams
                || addr->mSelector == kAudioDevicePropertyNominalSampleRate
                || addr->mSelector == kAudioDevicePropertyAvailableNominalSampleRates
                || addr->mSelector == kAudioDevicePropertyZeroTimeStampPeriod
                || addr->mSelector == kAudioDevicePropertyDeviceCanBeDefaultDevice;
        case kPlObjectID_Stream_Input:
            return addr->mSelector == kAudioObjectPropertyBaseClass
                || addr->mSelector == kAudioObjectPropertyClass
                || addr->mSelector == kAudioStreamPropertyIsActive
                || addr->mSelector == kAudioStreamPropertyDirection
                || addr->mSelector == kAudioStreamPropertyTerminalType
                || addr->mSelector == kAudioStreamPropertyStartingChannel
                || addr->mSelector == kAudioStreamPropertyVirtualFormat
                || addr->mSelector == kAudioStreamPropertyPhysicalFormat
                || addr->mSelector == kAudioStreamPropertyAvailableVirtualFormats
                || addr->mSelector == kAudioStreamPropertyAvailablePhysicalFormats;
        default:
            return false;
    }
}

static OSStatus pl_is_property_settable(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress *addr, Boolean *out_settable) {
    (void)d; (void)id; (void)pid; (void)addr;
    *out_settable = false;
    return 0;
}

static AudioStreamBasicDescription pl_mono_f32_asbd(void) {
    AudioStreamBasicDescription asbd;
    memset(&asbd, 0, sizeof(asbd));
    asbd.mSampleRate = g_sample_rate;
    asbd.mFormatID = kAudioFormatLinearPCM;
    asbd.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagsNativeEndian | kAudioFormatFlagIsPacked;
    asbd.mBytesPerPacket = sizeof(float);
    asbd.mFramesPerPacket = 1;
    asbd.mBytesPerFrame = sizeof(float);
    asbd.mChannelsPerFrame = 1;
    asbd.mBitsPerChannel = 32;
    return asbd;
}

static OSStatus pl_get_property_data_size(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress *addr, UInt32 qsize, const void *qdata, UInt32 *out_size) {
    (void)d; (void)pid; (void)qsize; (void)qdata;
    if (!addr || !out_size) return kAudioHardwareIllegalOperationError;
    if (id == kPlObjectID_Device && addr->mSelector == kAudioDevicePropertyStreams) {
        *out_size = (addr->mScope == kAudioObjectPropertyScopeInput) ? sizeof(AudioObjectID) : 0;
        return 0;
    }
    if (addr->mSelector == kAudioDevicePropertyNominalSampleRate) { *out_size = sizeof(Float64); return 0; }
    if (addr->mSelector == kAudioDevicePropertyAvailableNominalSampleRates) { *out_size = sizeof(AudioValueRange); return 0; }
    if (addr->mSelector == kAudioStreamPropertyVirtualFormat || addr->mSelector == kAudioStreamPropertyPhysicalFormat) {
        *out_size = sizeof(AudioStreamBasicDescription);
        return 0;
    }
    if (addr->mSelector == kAudioStreamPropertyAvailableVirtualFormats || addr->mSelector == kAudioStreamPropertyAvailablePhysicalFormats) {
        *out_size = sizeof(AudioStreamRangedDescription);
        return 0;
    }
    if (addr->mSelector == kAudioObjectPropertyName || addr->mSelector == kAudioObjectPropertyManufacturer
        || addr->mSelector == kAudioDevicePropertyDeviceUID || addr->mSelector == kAudioDevicePropertyModelUID
        || addr->mSelector == kAudioPlugInPropertyResourceBundle) {
        *out_size = sizeof(CFStringRef);
        return 0;
    }
    *out_size = sizeof(UInt32);
    return 0;
}

static OSStatus pl_get_property_data(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress *addr, UInt32 qsize, const void *qdata, UInt32 in_size, UInt32 *out_size, void *out_data) {
    (void)d; (void)pid; (void)qsize; (void)qdata;
    if (!addr || !out_size || !out_data) return kAudioHardwareIllegalOperationError;

    if (id == kPlObjectID_PlugIn) {
        if (addr->mSelector == kAudioObjectPropertyOwnedObjects || addr->mSelector == kAudioPlugInPropertyDeviceList) {
            if (in_size < sizeof(AudioObjectID)) return kAudioHardwareBadPropertySizeError;
            *((AudioObjectID *)out_data) = kPlObjectID_Device;
            *out_size = sizeof(AudioObjectID);
            return 0;
        }
        if (addr->mSelector == kAudioPlugInPropertyResourceBundle) {
            if (in_size < sizeof(CFStringRef)) return kAudioHardwareBadPropertySizeError;
            *((CFStringRef *)out_data) = CFSTR("");
            *out_size = sizeof(CFStringRef);
            return 0;
        }
        if (in_size < sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
        *((UInt32 *)out_data) = (addr->mSelector == kAudioObjectPropertyBaseClass) ? kAudioObjectClassID : kAudioPlugInClassID;
        *out_size = sizeof(UInt32);
        return 0;
    }

    if (id == kPlObjectID_Device) {
        switch (addr->mSelector) {
            case kAudioObjectPropertyName:
                if (in_size < sizeof(CFStringRef)) return kAudioHardwareBadPropertySizeError;
                *((CFStringRef *)out_data) = CFSTR("PrismLink Virtual Microphone");
                *out_size = sizeof(CFStringRef);
                return 0;
            case kAudioObjectPropertyManufacturer:
                if (in_size < sizeof(CFStringRef)) return kAudioHardwareBadPropertySizeError;
                *((CFStringRef *)out_data) = CFSTR("PrismLink");
                *out_size = sizeof(CFStringRef);
                return 0;
            case kAudioDevicePropertyDeviceUID:
                if (in_size < sizeof(CFStringRef)) return kAudioHardwareBadPropertySizeError;
                *((CFStringRef *)out_data) = CFSTR("com.crackrammer.prismlink.driver.VirtualMic.device");
                *out_size = sizeof(CFStringRef);
                return 0;
            case kAudioDevicePropertyModelUID:
                if (in_size < sizeof(CFStringRef)) return kAudioHardwareBadPropertySizeError;
                *((CFStringRef *)out_data) = CFSTR("PrismLinkVirtualMic-v1");
                *out_size = sizeof(CFStringRef);
                return 0;
            case kAudioDevicePropertyTransportType:
                if (in_size < sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
                *((UInt32 *)out_data) = kAudioDeviceTransportTypeVirtual;
                *out_size = sizeof(UInt32);
                return 0;
            case kAudioDevicePropertyDeviceIsAlive:
                if (in_size < sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
                *((UInt32 *)out_data) = 1;
                *out_size = sizeof(UInt32);
                return 0;
            case kAudioDevicePropertyDeviceCanBeDefaultDevice:
                if (in_size < sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
                *((UInt32 *)out_data) = (addr->mScope == kAudioObjectPropertyScopeInput) ? 1U : 0U;
                *out_size = sizeof(UInt32);
                return 0;
            case kAudioDevicePropertyDeviceIsRunning:
                if (in_size < sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
                *((UInt32 *)out_data) = atomic_load_explicit(&g_io_running, memory_order_acquire);
                *out_size = sizeof(UInt32);
                return 0;
            case kAudioDevicePropertyNominalSampleRate:
                if (in_size < sizeof(Float64)) return kAudioHardwareBadPropertySizeError;
                *((Float64 *)out_data) = g_sample_rate;
                *out_size = sizeof(Float64);
                return 0;
            case kAudioDevicePropertyAvailableNominalSampleRates: {
                if (in_size < sizeof(AudioValueRange)) return kAudioHardwareBadPropertySizeError;
                AudioValueRange *r = (AudioValueRange *)out_data;
                r->mMinimum = g_sample_rate;
                r->mMaximum = g_sample_rate;
                *out_size = sizeof(AudioValueRange);
                return 0;
            }
            case kAudioDevicePropertyZeroTimeStampPeriod:
                if (in_size < sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
                *((UInt32 *)out_data) = PL_VMIC_RING_FRAMES;
                *out_size = sizeof(UInt32);
                return 0;
            case kAudioDevicePropertyStreams:
                if (addr->mScope == kAudioObjectPropertyScopeInput) {
                    if (in_size < sizeof(AudioObjectID)) return kAudioHardwareBadPropertySizeError;
                    *((AudioObjectID *)out_data) = kPlObjectID_Stream_Input;
                    *out_size = sizeof(AudioObjectID);
                } else {
                    *out_size = 0;
                }
                return 0;
            default:
                if (in_size < sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
                *((UInt32 *)out_data) = kAudioDeviceClassID;
                *out_size = sizeof(UInt32);
                return 0;
        }
    }

    if (id == kPlObjectID_Stream_Input) {
        switch (addr->mSelector) {
            case kAudioStreamPropertyIsActive:
            case kAudioStreamPropertyDirection:
            case kAudioStreamPropertyStartingChannel:
                if (in_size < sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
                *((UInt32 *)out_data) = 1;
                *out_size = sizeof(UInt32);
                return 0;
            case kAudioStreamPropertyTerminalType:
                if (in_size < sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
                *((UInt32 *)out_data) = kAudioStreamTerminalTypeMicrophone;
                *out_size = sizeof(UInt32);
                return 0;
            case kAudioStreamPropertyVirtualFormat:
            case kAudioStreamPropertyPhysicalFormat:
                if (in_size < sizeof(AudioStreamBasicDescription)) return kAudioHardwareBadPropertySizeError;
                *((AudioStreamBasicDescription *)out_data) = pl_mono_f32_asbd();
                *out_size = sizeof(AudioStreamBasicDescription);
                return 0;
            case kAudioStreamPropertyAvailableVirtualFormats:
            case kAudioStreamPropertyAvailablePhysicalFormats: {
                if (in_size < sizeof(AudioStreamRangedDescription)) return kAudioHardwareBadPropertySizeError;
                AudioStreamRangedDescription *rd = (AudioStreamRangedDescription *)out_data;
                rd->mFormat = pl_mono_f32_asbd();
                rd->mSampleRateRange.mMinimum = g_sample_rate;
                rd->mSampleRateRange.mMaximum = g_sample_rate;
                *out_size = sizeof(AudioStreamRangedDescription);
                return 0;
            }
            default:
                if (in_size < sizeof(UInt32)) return kAudioHardwareBadPropertySizeError;
                *((UInt32 *)out_data) = kAudioStreamClassID;
                *out_size = sizeof(UInt32);
                return 0;
        }
    }
    return kAudioHardwareUnknownPropertyError;
}

static OSStatus pl_set_property_data(AudioServerPlugInDriverRef d, AudioObjectID id, pid_t pid, const AudioObjectPropertyAddress *addr, UInt32 qsize, const void *qdata, UInt32 size, const void *data) {
    (void)d; (void)id; (void)pid; (void)addr; (void)qsize; (void)qdata; (void)size; (void)data;
    return kAudioHardwareUnsupportedOperationError;
}

static _Atomic int g_shm_poller_active = 0;

static void pl_shm_poll_tick(void *ctx) {
    dispatch_source_t timer = (dispatch_source_t)ctx;
    pl_vmic_map_shm();
    if (atomic_load_explicit(&g_shm, memory_order_acquire) != NULL ||
        atomic_load_explicit(&g_io_clients, memory_order_acquire) == 0U) {
        dispatch_source_cancel(timer);
    }
}

static void pl_ensure_shm_poller(void);

static void pl_shm_poll_cancel(void *ctx) {
    dispatch_source_t timer = (dispatch_source_t)ctx;
    atomic_store_explicit(&g_shm_poller_active, 0, memory_order_release);
    dispatch_release(timer);
    /* A new client can start after cancellation but before this handler runs. */
    if (atomic_load_explicit(&g_io_clients, memory_order_acquire) != 0U) {
        pl_ensure_shm_poller();
    }
}

static void pl_ensure_shm_poller(void) {
    if (atomic_load_explicit(&g_shm, memory_order_acquire) != NULL) {
        return;
    }
    if (atomic_exchange_explicit(&g_shm_poller_active, 1, memory_order_acq_rel) != 0) {
        return;
    }
    dispatch_queue_t q = dispatch_get_global_queue(DISPATCH_QUEUE_PRIORITY_LOW, 0);
    dispatch_source_t timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, q);
    if (!timer) {
        atomic_store_explicit(&g_shm_poller_active, 0, memory_order_release);
        return;
    }
    dispatch_set_context(timer, timer);
    dispatch_source_set_timer(
        timer,
        dispatch_time(DISPATCH_TIME_NOW, (int64_t)(250ULL * NSEC_PER_MSEC)),
        (uint64_t)(250ULL * NSEC_PER_MSEC),
        (uint64_t)(50ULL * NSEC_PER_MSEC)
    );
    dispatch_source_set_event_handler_f(timer, pl_shm_poll_tick);
    dispatch_source_set_cancel_handler_f(timer, pl_shm_poll_cancel);
    dispatch_resume(timer);
}

static OSStatus pl_start_io(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client_id) {
    (void)d; (void)id; (void)client_id;
    pl_vmic_map_shm();
    if (atomic_fetch_add_explicit(&g_io_clients, 1, memory_order_acq_rel) == 0U) {
        /* Do not play audio published while no recording client was listening.
         * If the file is still absent, lazy attachment retains the first incoming packet. */
        PlVmicShmLayout *shm = atomic_load_explicit(&g_shm, memory_order_acquire);
        if (shm) {
            uint32_t cursor = atomic_load_explicit(&shm->write_idx, memory_order_acquire);
            atomic_store_explicit(&g_local_read_idx, cursor, memory_order_release);
        }
        atomic_store_explicit(&g_reset_reader, 1, memory_order_release);
        atomic_store_explicit(&g_anchor_host_time, mach_absolute_time(), memory_order_release);
        atomic_store_explicit(&g_io_running, 1, memory_order_release);
    }
    /* If PrismLink Host hasn't created vmic.shm yet (lazy activation on first remote speech),
     * poll off the RT IO thread every 250ms until vmic.shm appears or all IO clients stop. */
    pl_ensure_shm_poller();
    return 0;
}

static OSStatus pl_stop_io(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client_id) {
    (void)d; (void)id; (void)client_id;
    UInt32 prev = atomic_load_explicit(&g_io_clients, memory_order_acquire);
    while (prev > 0U) {
        if (atomic_compare_exchange_weak_explicit(
                &g_io_clients, &prev, prev - 1U, memory_order_acq_rel, memory_order_relaxed)) {
            if (prev == 1U) {
                atomic_store_explicit(&g_io_running, 0, memory_order_release);
            }
            break;
        }
    }
    return 0;
}

static OSStatus pl_get_zero_timestamp(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 client_id, Float64 *out_sample_time, UInt64 *out_host_time, UInt64 *out_seed) {
    (void)d; (void)id; (void)client_id;
    UInt64 now = mach_absolute_time();
    UInt64 anchor = atomic_load_explicit(&g_anchor_host_time, memory_order_acquire);
    Float64 ticks_per_ring = g_host_ticks_per_frame * (Float64)PL_VMIC_RING_FRAMES;
    UInt64 cycles = (ticks_per_ring > 0.0 && now >= anchor)
        ? (UInt64)((Float64)(now - anchor) / ticks_per_ring)
        : 0;
    *out_sample_time = (Float64)(cycles * PL_VMIC_RING_FRAMES);
    *out_host_time = anchor + (UInt64)((Float64)cycles * ticks_per_ring);
    *out_seed = 1;
    return 0;
}

static OSStatus pl_will_do_io(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 cid, UInt32 op_id, Boolean *out_will, Boolean *out_inplace) {
    (void)d; (void)id; (void)cid;
    *out_will = (op_id == kAudioServerPlugInIOOperationReadInput);
    *out_inplace = true;
    return 0;
}

static OSStatus pl_begin_io(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 cid, UInt32 op_id, UInt32 frames, const AudioServerPlugInIOCycleInfo *ci) {
    (void)d; (void)id; (void)cid; (void)op_id; (void)frames; (void)ci;
    return 0;
}

static OSStatus pl_do_io(AudioServerPlugInDriverRef d, AudioObjectID id, AudioObjectID stream_id, UInt32 cid, UInt32 op_id, UInt32 frames, const AudioServerPlugInIOCycleInfo *ci, void *main_buf, void *sec_buf) {
    (void)d; (void)id; (void)stream_id; (void)cid; (void)ci; (void)sec_buf;
    if (op_id == kAudioServerPlugInIOOperationReadInput && main_buf) {
        pl_vmic_read_io_frames((float *)main_buf, frames);
    }
    return 0;
}

static OSStatus pl_end_io(AudioServerPlugInDriverRef d, AudioObjectID id, UInt32 cid, UInt32 op_id, UInt32 frames, const AudioServerPlugInIOCycleInfo *ci) {
    (void)d; (void)id; (void)cid; (void)op_id; (void)frames; (void)ci;
    return 0;
}

static AudioServerPlugInDriverInterface g_driver_interface = {
    NULL,
    pl_query_interface,
    pl_add_ref,
    pl_release,
    pl_initialize,
    pl_create_device,
    pl_destroy_device,
    pl_add_device_client,
    pl_remove_device_client,
    pl_perform_cfg_change,
    pl_abort_cfg_change,
    pl_has_property,
    pl_is_property_settable,
    pl_get_property_data_size,
    pl_get_property_data,
    pl_set_property_data,
    pl_start_io,
    pl_stop_io,
    pl_get_zero_timestamp,
    pl_will_do_io,
    pl_begin_io,
    pl_do_io,
    pl_end_io
};

static AudioServerPlugInDriverInterface *g_driver_ptr = &g_driver_interface;

__attribute__((visibility("default")))
void *PrismLinkAudioServerPlugIn_Create(CFAllocatorRef allocator, CFUUIDRef type_uuid) {
    (void)allocator;
    if (CFEqual(type_uuid, kAudioServerPlugInTypeUUID)) {
        return &g_driver_ptr;
    }
    return NULL;
}

#endif /* __APPLE__ */
