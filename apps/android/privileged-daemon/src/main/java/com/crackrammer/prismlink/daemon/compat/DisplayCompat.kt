package com.crackrammer.prismlink.daemon.compat

import android.graphics.Rect
import android.hardware.display.VirtualDisplay
import android.os.Build
import android.os.IBinder
import android.view.Surface
import java.util.concurrent.ConcurrentHashMap

/**
 * Isolates Android 12–13 (API 31–33) vs Android 14–16 (API 34–36) hidden `DisplayManagerGlobal`
 * and `SurfaceControl` APIs for zero-copy Binder `Surface` attachment.
 */
object DisplayCompat {
    const val VIRTUAL_DISPLAY_FLAG_PUBLIC = 1 shl 0
    const val VIRTUAL_DISPLAY_FLAG_PRESENTATION = 1 shl 1
    const val VIRTUAL_DISPLAY_FLAG_SECURE = 1 shl 2
    const val VIRTUAL_DISPLAY_FLAG_OWN_CONTENT_ONLY = 1 shl 3
    const val VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR = 1 shl 4
    const val VIRTUAL_DISPLAY_FLAG_SUPPORTS_TOUCH = 1 shl 6
    const val VIRTUAL_DISPLAY_FLAG_ROTATES_WITH_CONTENT = 1 shl 7
    const val VIRTUAL_DISPLAY_FLAG_DESTROY_CONTENT_ON_REMOVAL = 1 shl 8
    const val VIRTUAL_DISPLAY_FLAG_SHOULD_SHOW_SYSTEM_DECORATIONS = 1 shl 9
    const val VIRTUAL_DISPLAY_FLAG_TRUSTED = 1 shl 10

    enum class DisplayApiStrategy {
        SURFACE_CONTROL_LEGACY_API_31_33,
        DISPLAY_MANAGER_VIRTUAL_API_34_PLUS,
    }

    data class ActiveDisplayHandle(
        val displayId: Int,
        val virtualDisplay: VirtualDisplay?,
        val surfaceControlToken: IBinder?,
        val independentVirtual: Boolean,
    )

    private val activeDisplays = ConcurrentHashMap<Int, ActiveDisplayHandle>()

    fun selectStrategy(sdkInt: Int = Build.VERSION.SDK_INT): DisplayApiStrategy {
        return if (sdkInt >= 34) {
            DisplayApiStrategy.DISPLAY_MANAGER_VIRTUAL_API_34_PLUS
        } else {
            DisplayApiStrategy.SURFACE_CONTROL_LEGACY_API_31_33
        }
    }

    fun computeVirtualDisplayFlags(independentVirtual: Boolean, isRootUid: Boolean): Int {
        var flags = VIRTUAL_DISPLAY_FLAG_PUBLIC or
            VIRTUAL_DISPLAY_FLAG_SUPPORTS_TOUCH or
            VIRTUAL_DISPLAY_FLAG_ROTATES_WITH_CONTENT or
            VIRTUAL_DISPLAY_FLAG_TRUSTED
        flags = if (independentVirtual) {
            flags or
                VIRTUAL_DISPLAY_FLAG_OWN_CONTENT_ONLY or
                VIRTUAL_DISPLAY_FLAG_DESTROY_CONTENT_ON_REMOVAL or
                VIRTUAL_DISPLAY_FLAG_SHOULD_SHOW_SYSTEM_DECORATIONS
        } else {
            flags or VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR
        }
        if (isRootUid) {
            // UID 0 automatically bypasses Android 15+ FLAG_SECURE capture blocks when flagged secure.
            flags = flags or VIRTUAL_DISPLAY_FLAG_SECURE
        }
        return flags
    }

    fun createDisplay(
        name: String,
        width: Int,
        height: Int,
        densityDpi: Int,
        surface: Surface,
        independentVirtual: Boolean,
        isRootUid: Boolean,
        sdkInt: Int = Build.VERSION.SDK_INT,
    ): Int {
        HiddenApiCompat.exemptAll()
        val safeW = width.coerceIn(320, 4096) and 1.inv()
        val safeH = height.coerceIn(240, 4096) and 1.inv()
        val safeDpi = densityDpi.coerceIn(120, 640)

        // Independent VirtualDisplay and Android 14+ physical mirror use DisplayManager VirtualDisplay.
        if (independentVirtual || selectStrategy(sdkInt) == DisplayApiStrategy.DISPLAY_MANAGER_VIRTUAL_API_34_PLUS) {
            if (!independentVirtual) {
                // Release any prior physical mirror handle so repeated restarts/rotations never leak VirtualDisplays.
                activeDisplays.values.filter { !it.independentVirtual }.map { it.displayId }.forEach { releaseDisplay(it) }
            }
            val created = createViaDisplayManager(name, safeW, safeH, safeDpi, surface, independentVirtual, isRootUid)
            if (created != null) {
                activeDisplays[created.displayId] = created
                return created.displayId
            }
            // NEVER silently fall back to mirroring physical display 0 when an isolated VirtualDisplay was requested!
            if (independentVirtual) {
                return -1
            }
        }

        // Android 12–13 fallback for physical screen mirror via SurfaceControl.createDisplay.
        // Release any stale SurfaceControl display token at slot 0 before replacing it.
        if (activeDisplays.containsKey(0)) {
            releaseDisplay(0)
        }
        val token = createViaSurfaceControl(name, safeW, safeH, surface, isRootUid)
        if (token != null) {
            val handle = ActiveDisplayHandle(
                displayId = 0,
                virtualDisplay = null,
                surfaceControlToken = token,
                independentVirtual = false,
            )
            activeDisplays[0] = handle
            return 0
        }
        return -1
    }

    fun resizeDisplay(displayId: Int, width: Int, height: Int, densityDpi: Int) {
        val handle = activeDisplays[displayId] ?: return
        handle.virtualDisplay?.resize(
            width.coerceIn(320, 4096) and 1.inv(),
            height.coerceIn(240, 4096) and 1.inv(),
            densityDpi.coerceIn(120, 640),
        )
    }

    fun releaseDisplay(displayId: Int) {
        val handle = activeDisplays.remove(displayId) ?: return
        runCatching { handle.virtualDisplay?.release() }
        handle.surfaceControlToken?.let { token ->
            runCatching {
                val scClass = Class.forName("android.view.SurfaceControl")
                val destroy = scClass.getMethod("destroyDisplay", IBinder::class.java)
                destroy.invoke(null, token)
            }
        }
    }

    fun releaseAll() {
        activeDisplays.keys.toList().forEach { releaseDisplay(it) }
    }

    private fun createViaDisplayManager(
        name: String,
        width: Int,
        height: Int,
        densityDpi: Int,
        surface: Surface,
        independentVirtual: Boolean,
        isRootUid: Boolean,
    ): ActiveDisplayHandle? {
        // Path 1: Android 14+ hidden static DisplayManager.createVirtualDisplay(name, w, h, displayIdToMirror, surface)
        // for physical mirroring under shell/root without needing an app Context.
        if (!independentVirtual) {
            val staticMirror = runCatching {
                val dmClass = Class.forName("android.hardware.display.DisplayManager")
                val method = dmClass.getMethod(
                    "createVirtualDisplay",
                    String::class.java,
                    Int::class.javaPrimitiveType,
                    Int::class.javaPrimitiveType,
                    Int::class.javaPrimitiveType,
                    Surface::class.java,
                )
                if (!java.lang.reflect.Modifier.isStatic(method.modifiers)) return@runCatching null
                val vd = method.invoke(null, name, width, height, 0, surface) as? VirtualDisplay
                    ?: return@runCatching null
                ActiveDisplayHandle(
                    displayId = vd.display?.displayId ?: 0,
                    virtualDisplay = vd,
                    surfaceControlToken = null,
                    independentVirtual = false,
                )
            }.getOrNull()
            if (staticMirror != null) return staticMirror
        }

        // Path 2: DisplayManagerGlobal.getInstance().createVirtualDisplay(Context, projection?, VirtualDisplayConfig, ...)
        // Requires a real non-null Context with matching UID package/AttributionSource inside app_process!
        return runCatching {
            val flags = computeVirtualDisplayFlags(independentVirtual, isRootUid)
            val cfgBuilderClass = Class.forName("android.hardware.display.VirtualDisplayConfig\$Builder")
            val cfgBuilder = cfgBuilderClass.getConstructor(
                String::class.java,
                Int::class.javaPrimitiveType,
                Int::class.javaPrimitiveType,
                Int::class.javaPrimitiveType,
            ).newInstance(name, width, height, densityDpi)
            cfgBuilderClass.getMethod("setSurface", Surface::class.java).invoke(cfgBuilder, surface)
            cfgBuilderClass.getMethod("setFlags", Int::class.javaPrimitiveType).invoke(cfgBuilder, flags)
            val cfg = cfgBuilderClass.getMethod("build").invoke(cfgBuilder)

            val dmgClass = Class.forName("android.hardware.display.DisplayManagerGlobal")
            val dmg = dmgClass.getMethod("getInstance").invoke(null) ?: return@runCatching null
            val cfgClass = Class.forName("android.hardware.display.VirtualDisplayConfig")
            val shellCtx = PrivilegedContextCompat.getOrCreateShellContext() ?: return@runCatching null

            // Select only reference-typed overloads accepting (Context, ..., VirtualDisplayConfig, ...)
            // so we never pass `null` into primitive int/boolean parameters.
            val candidateMethods = dmgClass.methods.filter { m ->
                m.name == "createVirtualDisplay" &&
                    m.parameterTypes.any { it == cfgClass } &&
                    m.parameterTypes.none { it.isPrimitive }
            }
            var createdVd: VirtualDisplay? = null
            for (method in candidateMethods) {
                val invokeArgs = method.parameterTypes.map { pt ->
                    when {
                        pt == cfgClass -> cfg
                        pt.isAssignableFrom(shellCtx.javaClass) -> shellCtx
                        else -> null
                    }
                }.toTypedArray()
                val attempt = runCatching {
                    method.invoke(dmg, *invokeArgs) as? VirtualDisplay
                }.getOrNull()
                if (attempt != null) {
                    createdVd = attempt
                    break
                }
            }
            val vd = createdVd ?: return@runCatching null
            val displayId = vd.display?.displayId ?: run {
                runCatching { vd.release() }
                return@runCatching null
            }
            if (independentVirtual && displayId <= 0) {
                runCatching { vd.release() }
                return@runCatching null
            }
            ActiveDisplayHandle(
                displayId = displayId,
                virtualDisplay = vd,
                surfaceControlToken = null,
                independentVirtual = independentVirtual,
            )
        }.getOrNull()
    }

    private fun queryPhysicalDisplayBounds(fallbackW: Int, fallbackH: Int): Rect {
        return runCatching {
            val dmgClass = Class.forName("android.hardware.display.DisplayManagerGlobal")
            val dmg = dmgClass.getMethod("getInstance").invoke(null) ?: return@runCatching Rect(0, 0, fallbackW, fallbackH)
            val info = dmgClass.getMethod("getDisplayInfo", Int::class.javaPrimitiveType).invoke(dmg, 0)
                ?: return@runCatching Rect(0, 0, fallbackW, fallbackH)
            val w = (info.javaClass.getField("logicalWidth").get(info) as? Int)?.takeIf { it > 0 } ?: fallbackW
            val h = (info.javaClass.getField("logicalHeight").get(info) as? Int)?.takeIf { it > 0 } ?: fallbackH
            Rect(0, 0, w, h)
        }.getOrDefault(Rect(0, 0, fallbackW, fallbackH))
    }

    private fun createViaSurfaceControl(
        name: String,
        width: Int,
        height: Int,
        surface: Surface,
        secure: Boolean,
    ): IBinder? {
        return runCatching {
            val scClass = Class.forName("android.view.SurfaceControl")
            val createDisplay = scClass.getMethod("createDisplay", String::class.java, Boolean::class.javaPrimitiveType)
            val token = createDisplay.invoke(null, name, secure) as? IBinder ?: return null

            val openTx = scClass.getMethod("openTransaction")
            val closeTx = scClass.getMethod("closeTransaction")
            val setSurface = scClass.getMethod("setDisplaySurface", IBinder::class.java, Surface::class.java)
            val setProjection = scClass.getMethod(
                "setDisplayProjection",
                IBinder::class.java,
                Int::class.javaPrimitiveType,
                Rect::class.java,
                Rect::class.java,
            )
            val setLayerStack = scClass.getMethod(
                "setDisplayLayerStack",
                IBinder::class.java,
                Int::class.javaPrimitiveType,
            )

            val layerStackRect = queryPhysicalDisplayBounds(width, height)
            val displayRect = Rect(0, 0, width, height)
            openTx.invoke(null)
            try {
                setSurface.invoke(null, token, surface)
                setProjection.invoke(null, token, 0, layerStackRect, displayRect)
                setLayerStack.invoke(null, token, 0)
            } finally {
                closeTx.invoke(null)
            }
            token
        }.getOrNull()
    }
}
