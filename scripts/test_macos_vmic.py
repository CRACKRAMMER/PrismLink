"""Run the CoreAudio ring reader against synthetic audio without installing a driver."""

from pathlib import Path
import os
import shutil
import subprocess
import sys
import tempfile
import unittest


PLUGIN = Path(__file__).resolve().parents[1] / "packaging/macos/PrismLinkAudioPlugin/PrismLinkAudioPlugin.c"
HARNESS = r"""
#include <assert.h>
#include <stdio.h>
#include "plugin.c"

static PlVmicShmLayout ring;
static float output[8192];

static void init(uint32_t position) {
    atomic_store(&ring.magic, PL_VMIC_MAGIC);
    atomic_store(&ring.sample_rate, 48000U);
    atomic_store(&ring.write_idx, position);
    atomic_store(&g_local_read_idx, position);
    atomic_store(&g_shm, &ring);
}

static void write_frames(uint32_t count, float sample) {
    uint32_t start = atomic_load(&ring.write_idx);
    for (uint32_t i = 0; i < count; i++) {
        atomic_store(&ring.samples[(start + i) % PL_VMIC_RING_FRAMES], sample);
    }
    atomic_store(&ring.write_idx, start + count);
}

static void expect_silence(uint32_t frames) {
    pl_vmic_read_io_frames(output, frames);
    for (uint32_t i = 0; i < frames; ++i) assert(output[i] == 0.0f);
}

static void short_voice(void) {
    init(0);
    write_frames(480, 0.5f);
    for (int i = 0; i < 3; ++i) expect_silence(480);
    pl_vmic_read_io_frames(output, 480);
    assert(output[0] > 0.0f && output[0] < 0.5f);
    assert(output[200] == 0.5f && output[479] == 0.5f);
    pl_vmic_read_io_frames(output, 480);
    assert(output[0] > 0.0f && output[95] == 0.0f);
    for (int i = 0; i < 95; ++i) expect_silence(480);
    assert(atomic_load(&g_local_read_idx) == 480U);
    write_frames(1440, -0.6f);
    pl_vmic_read_io_frames(output, 480);
    assert(output[200] == -0.6f);
}

static void large_callback(void) {
    init(UINT32_MAX - 100U);
    write_frames(8192U, 0.5f);
    for (int i = 0; i < 2; ++i) {
        pl_vmic_read_io_frames(output, 4096);
        assert(output[200] == 0.5f);
        assert(output[4095] == 0.0f);
        assert(atomic_load(&g_local_read_idx) == atomic_load(&ring.write_idx));
        write_frames(8192U, 0.5f);
    }
}

static void continuous(void) {
    init(UINT32_MAX - 700U);
    write_frames(1440, 0.4f);
    unsigned credit = 0;
    for (int i = 0; i < 1000; ++i) {
        pl_vmic_read_io_frames(output, 512);
        for (int j = i == 0 ? 96 : 0; j < 512; ++j) assert(output[j] == 0.4f);
        credit += 512;
        while (credit >= 480) {
            write_frames(480, 0.4f);
            credit -= 480;
        }
    }
    write_frames(4800, -0.4f);
    pl_vmic_read_io_frames(output, 512);
    assert(output[0] > 0.0f && output[127] == -0.4f);
    assert(atomic_load(&ring.write_idx) - atomic_load(&g_local_read_idx) == 1200U - 512U);
    atomic_store(&ring.idle_idx, atomic_load(&ring.write_idx));
    atomic_store(&ring.magic, 0U);
    expect_silence(512);
    assert(atomic_load(&ring.write_idx) == atomic_load(&g_local_read_idx));
}

static void publish_after_idle(void) {
    init(0);
    write_frames(480, -0.55f);
    atomic_store(&ring.idle_idx, 480U);
    atomic_store(&ring.magic, 0U);
    write_frames(480, 0.75f);
    /* IO between publishing the new samples and making the ring active again. */
    expect_silence(480);
    assert(atomic_load(&g_local_read_idx) == 480U);
    atomic_store(&ring.magic, PL_VMIC_MAGIC);
    for (int i = 0; i < 3; ++i) expect_silence(480);
    pl_vmic_read_io_frames(output, 480);
    assert(output[200] == 0.75f);
    assert(atomic_load(&g_local_read_idx) == 960U);
}

static void late_attach(void) {
    pl_vmic_map_shm();
    assert(atomic_load(&g_shm) == NULL);
    expect_silence(480);
    FILE *file = fopen(PL_VMIC_SHM_PATH, "wb");
    assert(file);
    init(0);
    atomic_store(&g_shm, NULL);
    write_frames(1440, 0.75f);
    assert(fwrite(&ring, sizeof(ring), 1, file) == 1);
    assert(fclose(file) == 0);
    pl_vmic_map_shm();
    assert(atomic_load(&g_shm) != NULL);
    pl_vmic_read_io_frames(output, 480);
    assert(output[300] == 0.75f);
    assert(munmap(atomic_exchange(&g_shm, NULL), sizeof(ring)) == 0);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    if (!strcmp(argv[1], "short")) short_voice();
    else if (!strcmp(argv[1], "large")) large_callback();
    else if (!strcmp(argv[1], "continuous")) continuous();
    else if (!strcmp(argv[1], "late")) late_attach();
    else if (!strcmp(argv[1], "publish")) publish_after_idle();
    else return 1;
    return 0;
}
"""


@unittest.skipUnless(os.name == "posix" and shutil.which("cc"), "requires POSIX mmap and a C compiler")
class CoreAudioRing(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        directory = tempfile.TemporaryDirectory()
        cls.addClassCleanup(directory.cleanup)
        cls.root = Path(directory.name)
        source = PLUGIN.read_text()
        # Redirect both fixed paths only in the isolated test copy.
        prefix = "/Library/Application Support/PrismLink"
        if source.count(prefix) != 2:
            raise AssertionError("Review virtual microphone test paths")
        (cls.root / "plugin.c").write_text(source.replace(prefix, "."))
        (cls.root / "test.c").write_text(HARNESS)
        flags = ["-framework", "CoreAudio", "-framework", "CoreFoundation"] if sys.platform == "darwin" else []
        subprocess.run(
            ["cc", "-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O3", "test.c", *flags, "-o", "test"],
            cwd=cls.root, check=True, timeout=60,
        )

    def check_audio(self, case):
        subprocess.run(["./test", case], cwd=self.root, check=True, timeout=10)

    def test_initial_short_voice_does_not_leak_into_next_burst(self):
        self.check_audio("short")

    def test_large_callback_does_not_read_beyond_published_audio(self):
        self.check_audio("large")

    def test_continuous_input_wrap_and_crossfade(self):
        self.check_audio("continuous")

    def test_reader_between_publication_steps_preserves_new_voice(self):
        self.check_audio("publish")

    def test_open_application_before_writer(self):
        self.check_audio("late")
