package dev.dioxus.main

import android.Manifest
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.os.Bundle
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import org.json.JSONObject

class HkNativeBridge private constructor(
    private val activity: AppCompatActivity,
    private val webView: WebView
) : DefaultLifecycleObserver {
    private val main = Handler(Looper.getMainLooper())
    private val back = HkBackHandler(activity, webView)
    private val notifier = LiveUpdateNotifier.get(activity.applicationContext)
    val handlesBack: Boolean
        get() = back.enabled

    private var closed = false
    private var pending: RoutePin? = null
    private var requesting = false
    private var requestingLocationPermission = false
    private var legacyLocationManager: LocationManager? = null
    private var legacyLocationListener: LocationListener? = null
    private var legacyLocationTimeout: Runnable? = null
    private var legacyLocationRequestId = 0L
    private val onUnpinned: () -> Unit = {
        pending = null
        emitUnpinned()
    }
    private val permission = activity.activityResultRegistry.register(
        "hk.notifications", ActivityResultContracts.RequestPermission()
    ) { granted ->
        requesting = false
        val route = pending
        pending = null
        if (closed) return@register
        if (granted && route != null) notifier.pin(route) else emitUnpinned()
    }
    private val locationPermission = activity.activityResultRegistry.register(
        "hk.location", ActivityResultContracts.RequestMultiplePermissions()
    ) { permissions ->
        requestingLocationPermission = false
        if (closed) return@register
        if (permissions.values.any { it } || hasLocationPermission()) {
            requestCurrentLocation()
        } else {
            emitLocationError("permission_denied")
        }
    }

    init {
        notifier.unpinEvents.add(onUnpinned)
    }

    @JavascriptInterface
    fun setBackEnabled(enabled: Boolean) = onMain { back.setEnabled(enabled) }

    @JavascriptInterface
    fun moveToBack() = onMain { activity.moveTaskToBack(true) }

    @JavascriptInterface
    fun requestLocation() = onMain {
        if (hasLocationPermission()) {
            requestCurrentLocation()
        } else if (!requestingLocationPermission) {
            requestingLocationPermission = true
            locationPermission.launch(
                arrayOf(
                    Manifest.permission.ACCESS_FINE_LOCATION,
                    Manifest.permission.ACCESS_COARSE_LOCATION
                )
            )
        }
    }

    @JavascriptInterface
    fun pinRoute(json: String) = onMain {
        val route = try {
            RoutePin.parse(json)
        } catch (error: IllegalArgumentException) {
            Log.w("HkAndroid", "Invalid pinRoute payload: ${error.message}")
            emitUnpinned()
            return@onMain
        }
        if (Build.VERSION.SDK_INT >= 33 &&
            activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            pending = route
            if (!requesting) {
                requesting = true
                permission.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
        } else {
            notifier.pin(route)
        }
    }

    @JavascriptInterface
    fun unpinRoute() = onMain {
        pending = null
        notifier.clear()
    }

    private fun emitUnpinned() {
        if (!closed) webView.evaluateJavascript("window.dispatchEvent(new CustomEvent('hk-unpinned'))", null)
    }

    private fun hasLocationPermission(): Boolean =
        activity.checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED ||
            activity.checkSelfPermission(Manifest.permission.ACCESS_COARSE_LOCATION) == PackageManager.PERMISSION_GRANTED

    private fun requestCurrentLocation() {
        val manager = activity.getSystemService(LocationManager::class.java)
        if (manager == null) {
            emitLocationError("unavailable")
            return
        }
        val provider = listOf(
            LocationManager.GPS_PROVIDER,
            LocationManager.NETWORK_PROVIDER,
            LocationManager.PASSIVE_PROVIDER
        ).firstOrNull { candidate ->
            runCatching { manager.isProviderEnabled(candidate) }.getOrDefault(false)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && provider != null) {
            try {
                manager.getCurrentLocation(provider, null, activity.mainExecutor) { location ->
                    if (closed) return@getCurrentLocation
                    if (location != null) {
                        emitLocation(location)
                    } else {
                        emitLastKnownOrError(manager)
                    }
                }
            } catch (_: SecurityException) {
                emitLocationError("permission_denied")
            } catch (_: IllegalArgumentException) {
                emitLastKnownOrError(manager)
            }
        } else if (provider != null) {
            requestSingleLocation(manager, provider)
        } else {
            emitLastKnownOrError(manager)
        }
    }

    @Suppress("DEPRECATION")
    private fun requestSingleLocation(manager: LocationManager, provider: String) {
        if (closed || legacyLocationListener != null) return
        val requestId = ++legacyLocationRequestId
        val listener = object : LocationListener {
            override fun onLocationChanged(location: Location) {
                finishLegacyLocationRequest(requestId, location)
            }

            override fun onProviderDisabled(provider: String) {
                finishLegacyLocationRequest(requestId, null)
            }

            override fun onProviderEnabled(provider: String) = Unit

            @Deprecated("Deprecated in Java")
            override fun onStatusChanged(provider: String?, status: Int, extras: Bundle?) = Unit
        }
        val timeout = Runnable {
            finishLegacyLocationRequest(requestId, null)
        }
        legacyLocationManager = manager
        legacyLocationListener = listener
        legacyLocationTimeout = timeout
        main.postDelayed(timeout, 10_000L)
        try {
            manager.requestSingleUpdate(provider, listener, Looper.getMainLooper())
        } catch (_: SecurityException) {
            finishLegacyLocationRequest(requestId, null)
        } catch (_: IllegalArgumentException) {
            finishLegacyLocationRequest(requestId, null)
        }
    }

    private fun finishLegacyLocationRequest(requestId: Long, location: Location?) {
        if (closed || legacyLocationListener == null || legacyLocationRequestId != requestId) return
        val manager = legacyLocationManager
        stopLegacyLocationRequest()
        if (location != null) {
            emitLocation(location)
        } else if (manager != null) {
            emitLastKnownOrError(manager)
        } else {
            emitLocationError("unavailable")
        }
    }

    private fun stopLegacyLocationRequest() {
        val manager = legacyLocationManager
        val listener = legacyLocationListener
        legacyLocationManager = null
        legacyLocationListener = null
        legacyLocationTimeout?.let { main.removeCallbacks(it) }
        legacyLocationTimeout = null
        if (manager != null && listener != null) {
            runCatching { manager.removeUpdates(listener) }
        }
    }

    private fun emitLastKnownOrError(manager: LocationManager) {
        val location = lastKnownLocation(manager)
        if (location != null) emitLocation(location) else emitLocationError("unavailable")
    }

    @Suppress("DEPRECATION")
    private fun lastKnownLocation(manager: LocationManager): Location? {
        val cutoff = System.currentTimeMillis() - MAX_LAST_KNOWN_AGE_MS
        return listOf(
            LocationManager.GPS_PROVIDER,
            LocationManager.NETWORK_PROVIDER,
            LocationManager.PASSIVE_PROVIDER
        ).mapNotNull { provider ->
            try {
                manager.getLastKnownLocation(provider)
            } catch (_: SecurityException) {
                null
            } catch (_: IllegalArgumentException) {
                null
            }
        }.filter { it.time >= cutoff }
            .maxByOrNull { it.time }
    }

    private fun emitLocation(location: Location) {
        val detail = JSONObject()
            .put("lat", location.latitude)
            .put("lon", location.longitude)
        emitLocationDetail(detail)
    }

    private fun emitLocationError(error: String) {
        emitLocationDetail(JSONObject().put("error", error))
    }

    private fun emitLocationDetail(detail: JSONObject) {
        if (!closed) {
            webView.evaluateJavascript(
                "window.dispatchEvent(new CustomEvent('hk-location', { detail: $detail }))",
                null
            )
        }
    }

    private fun onMain(action: () -> Unit) {
        main.post { if (!closed) action() }
    }

    override fun onDestroy(owner: LifecycleOwner) {
        closed = true
        pending = null
        stopLegacyLocationRequest()
        main.removeCallbacksAndMessages(null)
        back.close()
        permission.unregister()
        locationPermission.unregister()
        notifier.unpinEvents.remove(onUnpinned)
        webView.removeJavascriptInterface("HkAndroid")
        // The native Dioxus runtime cannot be initialized again in this process.
        if (!activity.isChangingConfigurations) {
            android.os.Process.killProcess(android.os.Process.myPid())
        }
    }

    companion object {
        private const val MAX_LAST_KNOWN_AGE_MS = 30 * 60 * 1000L

        fun attach(activity: AppCompatActivity, webView: WebView): HkNativeBridge {
            val bridge = HkNativeBridge(activity, webView)
            activity.lifecycle.addObserver(bridge)
            webView.addJavascriptInterface(bridge, "HkAndroid")
            return bridge
        }
    }
}
