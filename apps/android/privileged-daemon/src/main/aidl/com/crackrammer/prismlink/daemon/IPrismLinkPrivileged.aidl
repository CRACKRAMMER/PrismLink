package com.crackrammer.prismlink.daemon;

import android.os.ParcelFileDescriptor;
import android.view.Surface;

/**
 * Privileged Binder IPC contract shared by Tier 1 (Wireless ADB / Shizuku, UID 2000)
 * and Tier 2 (Root / KernelSU, UID 0).
 *
 * The Main App owns the hardware MediaCodec encoder and passes its input Surface zero-copy
 * into this daemon, plus a non-blocking Unix socketpair write FD for 48 kHz PCM audio capture.
 */
interface IPrismLinkPrivileged {
    /** Process UID of the running daemon (0 = Tier 2 Root, 2000 = Tier 1 Shell). */
    int getUid();

    /** Privilege tier: 2 = Root/KernelSU (UID 0), 1 = Shell/ADB/Shizuku (UID 2000), 0 = invalid. */
    int getPrivilegeTier();

    /**
     * Create either a physical screen mirror or an independent off-screen VirtualDisplay
     * rendering directly into the Binder-transferred MediaCodec input Surface (zero copy).
     * Returns the assigned Android displayId (>= 0), or -1 on error.
     */
    int createVirtualDisplay(
        String name,
        int width,
        int height,
        int densityDpi,
        in Surface surface,
        boolean independentVirtual
    );

    void resizeVirtualDisplay(int displayId, int width, int height, int densityDpi);

    void releaseVirtualDisplay(int displayId);

    /**
     * Toggle physical panel power mode (0 = POWER_MODE_OFF for screen-off virtual display,
     * 2 = POWER_MODE_NORMAL).
     */
    boolean setPhysicalDisplayPowerMode(int mode);

    /** Inject a key event targeted strictly at displayId. */
    boolean injectKeyEvent(int keyCode, int action, int metaState, int displayId);

    /** Inject a pointer/touch motion event targeted strictly at displayId. */
    boolean injectMotionEvent(int action, float x, float y, int buttonState, int displayId);

    /** Inject a scroll wheel motion event targeted strictly at displayId. */
    boolean injectScrollEvent(float x, float y, float hScroll, float vScroll, int displayId);

    /**
     * Start privileged CAPTURE_AUDIO_OUTPUT (48 kHz stereo float PCM) writing non-blocking
     * 10ms or 20ms frames into writeFd. Returns false on failure so caller degrades gracefully.
     */
    boolean startAudioCapture(in ParcelFileDescriptor writeFd, int sampleRateHz, int frameDurationMs);

    void stopAudioCapture();

    /** Cleanly release all displays/audio capture and terminate the daemon process. */
    void shutdown();
}
