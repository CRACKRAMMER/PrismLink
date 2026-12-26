package com.crackrammer.prismlink.daemon.compat

import android.os.Build
import android.os.SystemClock
import android.view.InputDevice
import android.view.InputEvent
import android.view.KeyEvent
import android.view.MotionEvent
import java.lang.reflect.Method

/**
 * Isolates Android 12–16 `InputManager` / `InputManagerGlobal` injection with strict
 * `InputEvent.setDisplayId(displayId)` routing so independent `VirtualDisplay` input never
 * leaks onto the physical screen.
 */
object InputCompat {
    private const val INJECT_INPUT_EVENT_MODE_ASYNC = 0

    @Volatile
    private var cachedManager: Any? = null

    @Volatile
    private var cachedInjectMethod: Method? = null

    @Volatile
    private var cachedSetDisplayId: Method? = null

    private fun resolveManager(): Pair<Any, Method>? {
        cachedManager?.let { mgr ->
            cachedInjectMethod?.let { m -> return mgr to m }
        }
        HiddenApiCompat.exemptAll()
        val classNames = if (Build.VERSION.SDK_INT >= 34) {
            listOf("android.hardware.input.InputManagerGlobal", "android.hardware.input.InputManager")
        } else {
            listOf("android.hardware.input.InputManager", "android.hardware.input.InputManagerGlobal")
        }
        for (clsName in classNames) {
            val pair = runCatching {
                val cls = Class.forName(clsName)
                val getInstance = cls.getMethod("getInstance")
                val mgr = getInstance.invoke(null) ?: return@runCatching null
                val inject = cls.getMethod(
                    "injectInputEvent",
                    InputEvent::class.java,
                    Int::class.javaPrimitiveType,
                )
                mgr to inject
            }.getOrNull()
            if (pair != null) {
                cachedManager = pair.first
                cachedInjectMethod = pair.second
                return pair
            }
        }
        return null
    }

    private fun applyDisplayId(event: InputEvent, displayId: Int) {
        if (displayId < 0) return
        val m = cachedSetDisplayId ?: runCatching {
            InputEvent::class.java.getMethod("setDisplayId", Int::class.javaPrimitiveType)
        }.getOrNull().also { cachedSetDisplayId = it }
        runCatching { m?.invoke(event, displayId) }
    }

    fun injectKeyEvent(keyCode: Int, action: Int, metaState: Int, displayId: Int): Boolean {
        val (mgr, inject) = resolveManager() ?: return false
        val now = SystemClock.uptimeMillis()
        val event = KeyEvent(
            now,
            now,
            action,
            keyCode,
            0,
            metaState,
            -1,
            0,
            0,
            InputDevice.SOURCE_KEYBOARD,
        )
        applyDisplayId(event, displayId)
        return runCatching {
            inject.invoke(mgr, event, INJECT_INPUT_EVENT_MODE_ASYNC) as? Boolean ?: false
        }.getOrDefault(false)
    }

    @Volatile
    private var touchDownTimeMs: Long = 0L

    private val pointerPropsLocal = ThreadLocal.withInitial {
        arrayOf(MotionEvent.PointerProperties())
    }
    private val pointerCoordsLocal = ThreadLocal.withInitial {
        arrayOf(MotionEvent.PointerCoords())
    }

    fun injectMotionEvent(
        action: Int,
        x: Float,
        y: Float,
        buttonState: Int,
        displayId: Int,
    ): Boolean {
        val (mgr, inject) = resolveManager() ?: return false
        val now = SystemClock.uptimeMillis()
        val isTouchGesture = action == MotionEvent.ACTION_DOWN ||
            action == MotionEvent.ACTION_MOVE ||
            action == MotionEvent.ACTION_UP ||
            action == MotionEvent.ACTION_CANCEL
        val downTime = when (action) {
            MotionEvent.ACTION_DOWN -> {
                touchDownTimeMs = now
                now
            }
            MotionEvent.ACTION_MOVE -> {
                val existing = touchDownTimeMs
                if (existing > 0L) existing else now.also { touchDownTimeMs = it }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                val existing = touchDownTimeMs
                touchDownTimeMs = 0L
                if (existing > 0L) existing else now
            }
            else -> now
        }
        val props = pointerPropsLocal.get()!!
        props[0].clear()
        props[0].id = 0
        props[0].toolType = if (isTouchGesture) MotionEvent.TOOL_TYPE_FINGER else MotionEvent.TOOL_TYPE_MOUSE
        val coords = pointerCoordsLocal.get()!!
        coords[0].clear()
        coords[0].x = x
        coords[0].y = y
        coords[0].pressure = if (isTouchGesture && action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL) {
            1.0f
        } else {
            0.0f
        }
        coords[0].size = 1.0f
        val source = if (isTouchGesture) InputDevice.SOURCE_TOUCHSCREEN else InputDevice.SOURCE_MOUSE
        val effectiveButtons = if (isTouchGesture) 0 else buttonState
        val event = MotionEvent.obtain(
            downTime,
            now,
            action,
            1,
            props,
            coords,
            0,
            effectiveButtons,
            1.0f,
            1.0f,
            0,
            0,
            source,
            0,
        )
        return try {
            applyDisplayId(event, displayId)
            runCatching {
                inject.invoke(mgr, event, INJECT_INPUT_EVENT_MODE_ASYNC) as? Boolean ?: false
            }.getOrDefault(false)
        } finally {
            event.recycle()
        }
    }

    fun injectScrollEvent(
        x: Float,
        y: Float,
        hScroll: Float,
        vScroll: Float,
        displayId: Int,
    ): Boolean {
        val (mgr, inject) = resolveManager() ?: return false
        val now = SystemClock.uptimeMillis()
        val props = pointerPropsLocal.get()!!
        props[0].clear()
        props[0].id = 0
        props[0].toolType = MotionEvent.TOOL_TYPE_MOUSE
        val coords = pointerCoordsLocal.get()!!
        coords[0].clear()
        coords[0].x = x
        coords[0].y = y
        coords[0].setAxisValue(MotionEvent.AXIS_HSCROLL, hScroll)
        coords[0].setAxisValue(MotionEvent.AXIS_VSCROLL, vScroll)
        val event = MotionEvent.obtain(
            now,
            now,
            MotionEvent.ACTION_SCROLL,
            1,
            props,
            coords,
            0,
            0,
            1.0f,
            1.0f,
            0,
            0,
            InputDevice.SOURCE_MOUSE,
            0,
        )
        return try {
            applyDisplayId(event, displayId)
            runCatching {
                inject.invoke(mgr, event, INJECT_INPUT_EVENT_MODE_ASYNC) as? Boolean ?: false
            }.getOrDefault(false)
        } finally {
            event.recycle()
        }
    }
}
