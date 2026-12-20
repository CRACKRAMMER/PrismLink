package com.crackrammer.prismlink

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.os.Handler
import android.os.Looper
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull

/** A default route is a hint. A local host can be reachable without Internet access. */
internal class StreamNetwork {
    private data class Route(val handle: Long?, val generation: Long) {
        val lost get() = handle == null && generation > 0
    }

    private val route = MutableStateFlow(Route(null, 0))

    /** Callbacks run serially on the main thread. The initial route is our baseline. */
    fun available(handle: Long): Boolean {
        val previous = route.value
        if (handle == previous.handle) return false
        route.value = Route(handle, previous.generation + 1)
        return previous.generation > 0
    }

    fun lost(handle: Long) {
        val current = route.value
        if (current.handle == handle) route.value = current.copy(handle = null)
    }

    /**
     * Permit the first LAN retry even without a default route. Later attempts can
     * wait for a replacement (including a loss and return of the same network).
     * Both delays share a deadline, with one last dial when it expires.
     */
    suspend fun awaitRetry(
        attempt: Int,
        remainingMs: Long,
        onWaiting: (Boolean) -> Unit,
    ): Boolean {
        if (remainingMs <= 0) return false
        val start = route.value
        withTimeoutOrNull(remainingMs) {
            val change = withTimeoutOrNull(attempt * 1200L) {
                route.first { if (it.lost) attempt > 1 else it.generation > start.generation }
            }
            if (change?.lost == true) {
                onWaiting(true)
                try {
                    route.first { !it.lost }
                } finally {
                    onWaiting(false)
                }
            }
        }
        return true
    }

    fun listen(context: Context, onChange: () -> Unit): () -> Unit {
        val manager = context.getSystemService(ConnectivityManager::class.java) ?: return {}
        var active = true
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                if (active && available(network.networkHandle)) onChange()
            }

            override fun onLost(network: Network) {
                if (active) lost(network.networkHandle)
            }
        }
        try {
            manager.registerDefaultNetworkCallback(callback, Handler(Looper.getMainLooper()))
        } catch (_: RuntimeException) {
            // A restricted device or exhausted callback quota still has timed reconnects.
            return {}
        }
        return {
            active = false
            manager.unregisterNetworkCallback(callback)
        }
    }
}
