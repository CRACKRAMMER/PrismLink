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
#include <unistd.h>

#if defined(__APPLE__)
#include <CoreAudio/AudioServerPlugIn.h>
#endif

#define PL_VMIC_SHM_PATH "/tmp/prismlink-vmic.shm"
#define PL_VMIC_RING_FRAMES 8192U
#define PL_VMIC_MAGIC 0x504C564DU

typedef struct PlVmicShmLayout {
    uint32_t magic;
    uint32_t sample_rate;
    _Atomic uint32_t write_idx;
    _Atomic uint32_t read_idx;
    float samples[PL_VMIC_RING_FRAMES];
} PlVmicShmLayout;

static PlVmicShmLayout *g_shm = NULL;

static void pl_vmic_map_shm(void) {
    if (g_shm != NULL) {
        return;
    }
    int fd = open(PL_VMIC_SHM_PATH, O_RDWR);
    if (fd < 0) {
        return;
    }
    void *ptr = mmap(NULL, sizeof(PlVmicShmLayout), PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    close(fd);
    if (ptr != MAP_FAILED) {
        g_shm = (PlVmicShmLayout *)ptr;
    }
}

/* Lock-free real-time CoreAudio IO callback reader: zero heap allocations, zero locks. */
void pl_vmic_read_io_frames(float *out_mono, uint32_t frame_count) {
    if (!g_shm) {
        pl_vmic_map_shm();
    }
    if (!g_shm || g_shm->magic != PL_VMIC_MAGIC) {
        memset(out_mono, 0, frame_count * sizeof(float));
        return;
    }
    uint32_t w = atomic_load_explicit(&g_shm->write_idx, memory_order_acquire);
    uint32_t r = atomic_load_explicit(&g_shm->read_idx, memory_order_relaxed);
    for (uint32_t i = 0; i < frame_count; i++) {
        if (r != w) {
            out_mono[i] = g_shm->samples[r % PL_VMIC_RING_FRAMES];
            r++;
        } else {
            out_mono[i] = 0.0f;
        }
    }
    atomic_store_explicit(&g_shm->read_idx, r, memory_order_release);
}
