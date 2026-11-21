package dev.dioxus.main

import android.Manifest
import android.content.pm.PackageManager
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

    init {
        notifier.unpinEvents.add(onUnpinned)
    }

    @JavascriptInterface
    fun setBackEnabled(enabled: Boolean) = onMain { back.setEnabled(enabled) }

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

    private fun onMain(action: () -> Unit) {
        main.post { if (!closed) action() }
    }

    override fun onDestroy(owner: LifecycleOwner) {
        closed = true
        pending = null
        main.removeCallbacksAndMessages(null)
        back.close()
        permission.unregister()
        notifier.unpinEvents.remove(onUnpinned)
        webView.removeJavascriptInterface("HkAndroid")
    }

    companion object {
        fun attach(activity: AppCompatActivity, webView: WebView): HkNativeBridge {
            val bridge = HkNativeBridge(activity, webView)
            activity.lifecycle.addObserver(bridge)
            webView.addJavascriptInterface(bridge, "HkAndroid")
            return bridge
        }
    }
}
