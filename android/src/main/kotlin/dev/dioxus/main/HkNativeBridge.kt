package dev.dioxus.main

import android.Manifest
import android.app.ActivityManager
import android.content.Intent
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.net.Uri
import android.os.Bundle
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.health.SystemHealthManager
import android.util.Log
import android.webkit.JavascriptInterface
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.FilterInputStream
import java.io.InputStream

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
    private var powerManager: PowerManager? = null
    private var thermalListener: PowerManager.OnThermalStatusChangedListener? = null
    private var thermalHeadroomListener: PowerManager.OnThermalHeadroomChangedListener? = null
    private var systemHealthManager: SystemHealthManager? = null
    private var pending: RoutePin? = null
    private var requesting = false
    private var requestingLocationPermission = false
    private var legacyLocationManager: LocationManager? = null
    private var legacyLocationListener: LocationListener? = null
    private var legacyLocationTimeout: Runnable? = null
    private var legacyLocationRequestId = 0L
    private var legacyProvidersPending: List<String> = emptyList()
    private var legacyEmittedAny = false
    private var watchManager: LocationManager? = null
    private var watchListener: LocationListener? = null
    private var pendingWatch = false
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
            // A watch requested before the grant starts as soon as it lands;
            // the one-shot fix still goes out so the first paint is instant.
            if (pendingWatch) {
                pendingWatch = false
                startLocationWatchInternal()
            }
            requestCurrentLocation()
        } else {
            pendingWatch = false
            emitLocationError("permission_denied")
        }
    }

    init {
        notifier.unpinEvents.add(onUnpinned)
        notifier.refreshNow()
    }

    var onMapReady: (() -> Unit)? = null
    @Volatile private var nativeRangeHttpEnabled = false

    @JavascriptInterface
    fun mapReady() = onMain { onMapReady?.invoke() }

    @JavascriptInterface
    fun hasNativeRangeHttp(): Boolean = nativeRangeHttpEnabled

    // Byte-range read straight from the APK asset (pmtiles/fonts.pak ship
    // uncompressed so openFd gives a real fd — skip() is an O(1) lseek).
    // Pulling only the bytes a tile/glyph request needs beats hauling the
    // whole 27MB archive into the JS heap before the map can even build.
    @JavascriptInterface
    fun readAssetRange(name: String, offset: Long, length: Long): String? {
        val file = name.substringBefore('?').substringAfterLast('/')
        if (file.isEmpty() || offset < 0 || length < 0 || length > 64L * 1024 * 1024) return null
        return try {
            activity.assets.openFd(file).use { afd ->
                afd.createInputStream().use { input ->
                    var remaining = offset
                    while (remaining > 0) {
                        val skipped = input.skip(remaining)
                        if (skipped <= 0) return null
                        remaining -= skipped
                    }
                    val buf = ByteArray(length.toInt())
                    var read = 0
                    while (read < buf.size) {
                        val n = input.read(buf, read, buf.size - read)
                        if (n <= 0) break
                        read += n
                    }
                    android.util.Base64.encodeToString(buf, 0, read, android.util.Base64.NO_WRAP)
                }
            }
        } catch (_: Throwable) {
            null
        }
    }

    // Display corner radius in CSS px so the search page's rounded card can
    // match the device's screen rounding while it morphs open/closed.
    @JavascriptInterface
    fun cornerRadiusPx(): Float {
        if (Build.VERSION.SDK_INT < 31) return 0f
        var cssPx = 0f
        val latch = java.util.concurrent.CountDownLatch(1)
        main.post {
            try {
                val insets = activity.window?.decorView?.rootWindowInsets
                val corner = insets?.getRoundedCorner(android.view.RoundedCorner.POSITION_TOP_LEFT)
                val radius = corner?.radius ?: 0
                if (radius > 0) {
                    cssPx = radius / webView.resources.displayMetrics.density
                }
            } catch (_: Throwable) {
                // No rounded-corner info on this device — JS falls back.
            } finally {
                latch.countDown()
            }
        }
        latch.await(80, java.util.concurrent.TimeUnit.MILLISECONDS)
        return cssPx
    }

    // Physical RAM in GB for the page's low-power rendering decision.
    // navigator.deviceMemory is coarse or missing inside some Android WebViews.
    @JavascriptInterface
    fun deviceMemoryGb(): Double {
        val manager = activity.getSystemService(ActivityManager::class.java) ?: return 0.0
        val info = ActivityManager.MemoryInfo()
        manager.getMemoryInfo(info)
        return info.totalMem / 1_000_000_000.0
    }

    // Android's public thermal-throttling state: 0 none, 1 light, 2 moderate,
    // 3 severe, 4 critical. HardwarePropertiesManager temperatures are
    // restricted to system apps, so this is the supported app-level signal.
    @JavascriptInterface
    fun thermalStatus(): Int {
        if (Build.VERSION.SDK_INT < 29) return 0
        val power = powerManager ?: activity.getSystemService(PowerManager::class.java)
        return power?.currentThermalStatus ?: 0
    }

    // Android's thermal-headroom value is the fraction of the thermal envelope
    // in use: 1.0 is the severe-throttling threshold. Negative means unsupported
    // or unavailable, so the web layer does not mistake NaN for severe pressure.
    @JavascriptInterface
    fun thermalHeadroom(): Double {
        if (Build.VERSION.SDK_INT < 30) return -1.0
        val power = powerManager ?: activity.getSystemService(PowerManager::class.java)
        val headroom = power?.getThermalHeadroom(10)?.toDouble() ?: return -1.0
        return if (headroom.isNaN()) -1.0 else headroom
    }

    // API 36 exposes OEM-calibrated headroom values at which each thermal
    // status starts. Returning JSON keeps the JS bridge forward-compatible.
    @JavascriptInterface
    fun thermalThresholds(): String {
        if (Build.VERSION.SDK_INT < 36) return "{}"
        val power = powerManager ?: activity.getSystemService(PowerManager::class.java)
        val thresholds = try {
            power?.thermalHeadroomThresholds
        } catch (_: Throwable) {
            null
        } ?: return "{}"
        val json = JSONObject()
        for ((status, threshold) in thresholds) {
            if (threshold.isFinite()) json.put(status.toString(), threshold.toDouble())
        }
        return json.toString()
    }

    private fun systemHealth(): SystemHealthManager? {
        if (Build.VERSION.SDK_INT < 36) return null
        systemHealthManager?.let { return it }
        val manager = try {
            activity.getSystemService(SystemHealthManager::class.java)
        } catch (_: Throwable) {
            null
        }
        systemHealthManager = manager
        return manager
    }

    // CPU/GPU headroom are 0..100 capacity estimates on Android 16+. Negative
    // means unsupported/unavailable. These are deliberately pull-only signals;
    // the web layer samples them with its existing infrequent perf refresh.
    @JavascriptInterface
    fun cpuHeadroom(): Double {
        val manager = systemHealth() ?: return -1.0
        val value = try {
            manager.getCpuHeadroom(null)
        } catch (_: Throwable) {
            Float.NaN
        }
        return if (value.isNaN()) -1.0 else value.toDouble()
    }

    @JavascriptInterface
    fun gpuHeadroom(): Double {
        val manager = systemHealth() ?: return -1.0
        val value = try {
            manager.getGpuHeadroom(null)
        } catch (_: Throwable) {
            Float.NaN
        }
        return if (value.isNaN()) -1.0 else value.toDouble()
    }

    @JavascriptInterface
    fun setBackEnabled(enabled: Boolean) = onMain { back.setEnabled(enabled) }

    @JavascriptInterface
    fun moveToBack() = onMain { activity.moveTaskToBack(true) }

    // "喺地圖顯示" hands the spot to Google Maps; a geo: URI from JS never
    // leaves the WebView, so the page calls the bridge instead. Falls back to
    // any geo handler (or the browser) when Maps isn't installed.
    @JavascriptInterface
    fun openMap(lat: Double, lon: Double, label: String) = onMain {
        val uri = Uri.parse(
            "geo:$lat,$lon?q=$lat,$lon(${Uri.encode(label)})"
        )
        // Google Maps first, then any geo handler, then the maps web URL so a
        // device with no map app still lands somewhere (a browser).
        listOf(
            Intent(Intent.ACTION_VIEW, uri).setPackage("com.google.android.apps.maps"),
            Intent(Intent.ACTION_VIEW, uri),
            Intent(
                Intent.ACTION_VIEW,
                Uri.parse("https://www.google.com/maps/search/?api=1&query=$lat%2C$lon")
            ),
        ).any { intent ->
            try {
                activity.startActivity(intent)
                true
            } catch (_: Throwable) {
                false
            }
        }
    }

    // Synchronous read for the JS side: returns the cached network/GPS
    // last-known fix so the map can *open* centred on the user's real
    // position instead of the hard-coded default and flying later.
    @JavascriptInterface
    fun lastKnownLocationJson(): String {
        if (!hasLocationPermission()) return ""
        val manager = activity.getSystemService(LocationManager::class.java) ?: return ""
        val location = lastKnownLocation(manager) ?: return ""
        return JSONObject()
            .put("lat", location.latitude)
            .put("lon", location.longitude)
            .toString()
    }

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

    // Continuous GPS for walking navigation: `requestLocation()` keeps
    // re-emitting the cached last-known fix and hops between providers, which
    // makes a follow-mode arrow jump backwards every poll. This registers one
    // provider and lets it stream.
    @JavascriptInterface
    fun startLocationWatch() = onMain {
        if (hasLocationPermission()) {
            startLocationWatchInternal()
        } else {
            pendingWatch = true
            if (!requestingLocationPermission) {
                requestingLocationPermission = true
                locationPermission.launch(
                    arrayOf(
                        Manifest.permission.ACCESS_FINE_LOCATION,
                        Manifest.permission.ACCESS_COARSE_LOCATION
                    )
                )
            }
        }
    }

    @JavascriptInterface
    fun stopLocationWatch() = onMain {
        pendingWatch = false
        stopLocationWatchInternal()
    }

    @Suppress("DEPRECATION")
    private fun startLocationWatchInternal() {
        stopLocationWatchInternal()
        val manager = activity.getSystemService(LocationManager::class.java)
        if (manager == null) {
            emitLocationError("unavailable")
            return
        }
        // GPS gives real bearing/speed; the network provider keeps the arrow
        // moving indoors. Both stay registered so a provider switched on
        // mid-walk starts streaming without a restart, and network fixes are
        // dropped while GPS is fresh so the arrow doesn't jump backwards.
        val watchProviders = listOf(LocationManager.GPS_PROVIDER, LocationManager.NETWORK_PROVIDER)
        fun anyWatchProviderEnabled(): Boolean = watchProviders.any { provider ->
            runCatching { manager.isProviderEnabled(provider) }.getOrDefault(false)
        }
        var unavailableEmitted = false
        val listener = object : LocationListener {
            private var lastGpsFixMs = 0L

            override fun onLocationChanged(location: Location) {
                if (closed) return
                val now = android.os.SystemClock.elapsedRealtime()
                if (location.provider == LocationManager.GPS_PROVIDER) {
                    lastGpsFixMs = now
                } else if (lastGpsFixMs != 0L && now - lastGpsFixMs < GPS_PREFERENCE_MS) {
                    return
                }
                unavailableEmitted = false
                emitLocation(location)
            }

            override fun onProviderDisabled(provider: String) {
                if (!closed && !anyWatchProviderEnabled() && !unavailableEmitted) {
                    unavailableEmitted = true
                    emitLocationError("unavailable")
                }
            }

            override fun onProviderEnabled(provider: String) {
                unavailableEmitted = false
            }

            @Deprecated("Deprecated in Java")
            override fun onStatusChanged(provider: String?, status: Int, extras: Bundle?) = Unit
        }
        watchManager = manager
        watchListener = listener
        var registered = false
        var denied = false
        for (provider in watchProviders) {
            try {
                manager.requestLocationUpdates(
                    provider,
                    WATCH_INTERVAL_MS,
                    0f,
                    listener,
                    Looper.getMainLooper()
                )
                registered = true
            } catch (_: SecurityException) {
                denied = true
            } catch (_: IllegalArgumentException) {
                // Provider doesn't exist on this device.
            }
        }
        if (!registered) {
            stopLocationWatchInternal()
            emitLocationError(if (denied) "permission_denied" else "unavailable")
        } else if (!anyWatchProviderEnabled()) {
            unavailableEmitted = true
            emitLocationError("unavailable")
        }
    }

    private fun stopLocationWatchInternal() {
        val manager = watchManager
        val listener = watchListener
        watchManager = null
        watchListener = null
        if (manager != null && listener != null) {
            runCatching { manager.removeUpdates(listener) }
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

    @JavascriptInterface
    fun isRoutePinned(): Boolean = notifier.hasActivePin()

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
        // A fresh GPS fix can take several seconds from a cold start — emit
        // the cached last-known position first so the map centers and nearby
        // departures load immediately, then refine when the fix lands.
        lastKnownLocation(manager)?.let { emitLocation(it, fresh = false) }
        val providers = listOf(
            LocationManager.NETWORK_PROVIDER,
            LocationManager.GPS_PROVIDER,
            LocationManager.PASSIVE_PROVIDER
        ).filter { candidate ->
            runCatching { manager.isProviderEnabled(candidate) }.getOrDefault(false)
        }
        // Ask every enabled provider in parallel — a WiFi/cell fix lands in
        // well under a second in the city, GPS refines it a moment later.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && providers.isNotEmpty()) {
            requestCurrentFromProviders(manager, providers)
        } else if (providers.isNotEmpty()) {
            legacyEmittedAny = false
            requestSingleLocation(manager, providers)
        } else {
            emitLastKnownOrError(manager)
        }
    }

    private fun requestCurrentFromProviders(manager: LocationManager, providers: List<String>) {
        // Per-request state: whichever providers resolve emit their fix; the
        // cached last-known fallback fires only when every provider failed.
        val state = object {
            var pending = providers.size
            var resolved = false
        }
        val finish = {
            state.pending -= 1
            if (state.pending <= 0 && !state.resolved) emitLastKnownOrError(manager)
        }
        for (provider in providers) {
            try {
                manager.getCurrentLocation(provider, null, activity.mainExecutor) { location ->
                    if (closed) return@getCurrentLocation
                    if (location != null && isRecent(location)) {
                        state.resolved = true
                        emitLocation(location)
                    }
                    finish()
                }
            } catch (_: SecurityException) {
                state.resolved = true
                emitLocationError("permission_denied")
                finish()
            } catch (_: IllegalArgumentException) {
                finish()
            }
        }
    }

    private fun isRecent(location: Location): Boolean =
        System.currentTimeMillis() - location.time <= MAX_LAST_KNOWN_AGE_MS

    @Suppress("DEPRECATION")
    private fun requestSingleLocation(manager: LocationManager, providers: List<String>) {
        if (closed || legacyLocationListener != null || providers.isEmpty()) return
        val provider = providers.first()
        legacyProvidersPending = providers.drop(1)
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
            legacyEmittedAny = true
            emitLocation(location)
        }
        val rest = legacyProvidersPending
        legacyProvidersPending = emptyList()
        if (rest.isNotEmpty() && manager != null) {
            // Chain to the next provider: a fast network fix already went
            // out, GPS follows for precision; failures walk the list too.
            requestSingleLocation(manager, rest)
        } else if (!legacyEmittedAny && location == null) {
            if (manager != null) emitLastKnownOrError(manager) else emitLocationError("unavailable")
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

    private fun emitLocation(location: Location, fresh: Boolean = true) {
        val detail = JSONObject()
            .put("lat", location.latitude)
            .put("lon", location.longitude)
            .put("fresh", fresh)
        if (location.hasAccuracy()) detail.put("accuracy", location.accuracy.toDouble())
        // Bearing/speed are what turn the navigation arrow and decide whether
        // it may trust the device heading over the route tangent.
        if (location.hasBearing()) detail.put("heading", location.bearing.toDouble())
        if (location.hasSpeed()) detail.put("speed", location.speed.toDouble())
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

    private fun emitAppVisibility(foreground: Boolean) {
        if (!closed) {
            webView.evaluateJavascript(
                "window.dispatchEvent(new CustomEvent('hk-app-visibility', { detail: { foreground: $foreground }}))",
                null
            )
        }
    }

    private fun emitThermalStatus(status: Int) {
        if (!closed) {
            webView.evaluateJavascript(
                "window.dispatchEvent(new CustomEvent('hk-thermal-status', { detail: { status: $status }}))",
                null
            )
        }
    }

    private fun registerThermalListener() {
        if (Build.VERSION.SDK_INT < 29) return
        powerManager = activity.getSystemService(PowerManager::class.java)
        val power = powerManager ?: return
        val listener = PowerManager.OnThermalStatusChangedListener { status ->
            emitThermalStatus(status)
        }
        power.addThermalStatusListener(activity.mainExecutor, listener)
        thermalListener = listener
        if (Build.VERSION.SDK_INT >= 36) {
            val headroomListener = PowerManager.OnThermalHeadroomChangedListener { _, _, _, _ ->
                // The callback means either current/forecast headroom or the
                // OEM thresholds changed materially. The web layer pulls the
                // exact values through the bridge, keeping one update path.
                emitThermalStatus(power.currentThermalStatus)
            }
            try {
                power.addThermalHeadroomListener(activity.mainExecutor, headroomListener)
                thermalHeadroomListener = headroomListener
            } catch (_: Throwable) {
                thermalHeadroomListener = null
            }
        }
    }

    override fun onStart(owner: LifecycleOwner) {
        emitAppVisibility(true)
    }

    override fun onStop(owner: LifecycleOwner) {
        emitAppVisibility(false)
    }

    private fun onMain(action: () -> Unit) {
        main.post { if (!closed) action() }
    }

    override fun onResume(owner: LifecycleOwner) {
        if (!closed) {
            webView.evaluateJavascript("window.dispatchEvent(new Event('hk-app-resume'))", null)
        }
    }

    override fun onDestroy(owner: LifecycleOwner) {
        closed = true
        pending = null
        pendingWatch = false
        stopLegacyLocationRequest()
        stopLocationWatchInternal()
        if (Build.VERSION.SDK_INT >= 29) {
            thermalListener?.let { powerManager?.removeThermalStatusListener(it) }
        }
        if (Build.VERSION.SDK_INT >= 36) {
            thermalHeadroomListener?.let { powerManager?.removeThermalHeadroomListener(it) }
        }
        thermalListener = null
        thermalHeadroomListener = null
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
        // One fix per second is enough to keep a walking arrow smooth without
        // burning battery the way a 200ms GPS request would.
        private const val WATCH_INTERVAL_MS = 1000L
        private const val GPS_PREFERENCE_MS = 5000L

        fun attach(activity: AppCompatActivity, webView: WebView): HkNativeBridge {
            // Release builds must not pay for (or expose) the WebView inspector.
            // Local debug packaging enables it separately in MainActivity.
            if (BuildConfig.DEBUG) WebView.setWebContentsDebuggingEnabled(true)
            val bridge = HkNativeBridge(activity, webView)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                // Wry installs its client after onWebViewCreate returns.
                webView.post {
                    try {
                        val delegate = webView.webViewClient
                        webView.webViewClient = RangeAssetWebViewClient(activity, delegate)
                        bridge.nativeRangeHttpEnabled = true
                    } catch (_: Throwable) {
                        bridge.nativeRangeHttpEnabled = false
                    }
                }
            }
            bridge.registerThermalListener()
            activity.lifecycle.addObserver(bridge)
            webView.addJavascriptInterface(bridge, "HkAndroid")
            return bridge
        }
    }
}

private class BoundedAssetInputStream(
    private val afd: android.content.res.AssetFileDescriptor,
    stream: InputStream,
    private var remaining: Long,
) : FilterInputStream(stream) {
    override fun read(): Int {
        if (remaining <= 0) return -1
        val value = super.read()
        if (value >= 0) remaining--
        return value
    }

    override fun read(b: ByteArray, off: Int, len: Int): Int {
        if (remaining <= 0) return -1
        val toRead = minOf(len.toLong(), remaining).toInt()
        val n = super.read(b, off, toRead)
        if (n > 0) remaining -= n
        return n
    }

    override fun close() {
        try {
            super.close()
        } finally {
            afd.close()
        }
    }
}

/**
 * Intercepts `https://hk-local.asset/<filename>?o=<offset>&l=<length>` (and
 * HTTP `Range` requests) on WebView's background IO thread pool, streaming raw
 * bytes straight from the uncompressed APK AssetFileDescriptor with zero Base64
 * encoding and zero UI-thread blocking. All other requests delegate verbatim
 * to Wry's WebViewClient.
 */
private class RangeAssetWebViewClient(
    private val activity: AppCompatActivity,
    private val delegate: WebViewClient,
) : WebViewClient() {
    override fun shouldInterceptRequest(
        view: WebView,
        request: WebResourceRequest,
    ): WebResourceResponse? {
        val uri = request.url
        if (uri?.host == "hk-local.asset") {
            return handleLocalRange(request, uri)
        }
        return delegate.shouldInterceptRequest(view, request)
    }

    private fun handleLocalRange(request: WebResourceRequest, uri: Uri): WebResourceResponse {
        val corsHeaders = mutableMapOf(
            "Access-Control-Allow-Origin" to "*",
            "Access-Control-Allow-Methods" to "GET, OPTIONS",
            "Access-Control-Allow-Headers" to "Range",
            "Accept-Ranges" to "bytes",
        )
        if (request.method.equals("OPTIONS", ignoreCase = true)) {
            return WebResourceResponse(
                "text/plain",
                "utf-8",
                204,
                "No Content",
                corsHeaders,
                ByteArrayInputStream(ByteArray(0)),
            )
        }
        val file = uri.lastPathSegment?.substringBefore('?') ?: ""
        if (file.isEmpty() || file.contains("..")) {
            return WebResourceResponse("text/plain", "utf-8", 400, "Bad Request", corsHeaders, ByteArrayInputStream(ByteArray(0)))
        }
        var offset = uri.getQueryParameter("o")?.toLongOrNull() ?: 0L
        var length = uri.getQueryParameter("l")?.toLongOrNull() ?: -1L
        var suffixLength: Long? = null
        val rangeHeader = request.requestHeaders?.entries
            ?.firstOrNull { it.key.equals("Range", ignoreCase = true) }
            ?.value
        val isRangeHeader = rangeHeader != null && rangeHeader.startsWith("bytes=")
        if (isRangeHeader && length < 0) {
            val parts = rangeHeader!!.removePrefix("bytes=").substringBefore(',').split('-')
            val rawStart = parts.getOrNull(0).orEmpty()
            val end = parts.getOrNull(1)?.toLongOrNull()
            if (rawStart.isEmpty()) {
                val suffix = end ?: 0L
                if (suffix <= 0L) {
                    return WebResourceResponse("text/plain", "utf-8", 416, "Range Not Satisfiable", corsHeaders, ByteArrayInputStream(ByteArray(0)))
                }
                suffixLength = suffix
            } else {
                val start = rawStart.toLongOrNull() ?: 0L
                offset = start
                if (end != null && end >= start) {
                    length = end - start + 1
                }
            }
        }
        if (offset < 0 || length > 64L * 1024 * 1024 || (suffixLength ?: 0L) > 64L * 1024 * 1024) {
            return WebResourceResponse("text/plain", "utf-8", 416, "Range Not Satisfiable", corsHeaders, ByteArrayInputStream(ByteArray(0)))
        }
        return try {
            val afd = activity.assets.openFd(file)
            val total = afd.length
            suffixLength?.let { suffix ->
                offset = (total - suffix).coerceAtLeast(0L)
                length = minOf(suffix, total)
            }
            if (offset >= total) {
                afd.close()
                return WebResourceResponse("text/plain", "utf-8", 416, "Range Not Satisfiable", corsHeaders, ByteArrayInputStream(ByteArray(0)))
            }
            val actualLen = if (length < 0) (total - offset) else minOf(length, total - offset)
            val stream = try {
                val opened = afd.createInputStream()
                try {
                    opened.channel.position(afd.startOffset + offset)
                    opened
                } catch (error: Throwable) {
                    runCatching { opened.close() }
                    throw error
                }
            } catch (error: Throwable) {
                runCatching { afd.close() }
                throw error
            }
            corsHeaders["Content-Length"] = actualLen.toString()
            val statusCode = if (isRangeHeader) 206 else 200
            val reason = if (isRangeHeader) "Partial Content" else "OK"
            if (isRangeHeader) {
                corsHeaders["Content-Range"] = "bytes $offset-${offset + actualLen - 1}/$total"
            }
            WebResourceResponse(
                "application/octet-stream",
                null,
                statusCode,
                reason,
                corsHeaders,
                BoundedAssetInputStream(afd, stream, actualLen),
            )
        } catch (_: Throwable) {
            WebResourceResponse("text/plain", "utf-8", 404, "Not Found", corsHeaders, ByteArrayInputStream(ByteArray(0)))
        }
    }

    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean =
        delegate.shouldOverrideUrlLoading(view, request)

    override fun onPageStarted(view: WebView, url: String?, favicon: android.graphics.Bitmap?) =
        delegate.onPageStarted(view, url, favicon)

    override fun onPageFinished(view: WebView, url: String?) =
        delegate.onPageFinished(view, url)

    override fun onReceivedError(
        view: WebView,
        request: WebResourceRequest,
        error: android.webkit.WebResourceError,
    ) = delegate.onReceivedError(view, request, error)

    override fun onReceivedHttpError(
        view: WebView,
        request: WebResourceRequest,
        errorResponse: WebResourceResponse,
    ) = delegate.onReceivedHttpError(view, request, errorResponse)

    override fun onReceivedSslError(
        view: WebView,
        handler: android.webkit.SslErrorHandler,
        error: android.net.http.SslError,
    ) = delegate.onReceivedSslError(view, handler, error)

    override fun onRenderProcessGone(
        view: WebView,
        detail: android.webkit.RenderProcessGoneDetail,
    ): Boolean =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            delegate.onRenderProcessGone(view, detail)
        } else {
            false
        }
}
