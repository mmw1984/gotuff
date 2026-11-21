package dev.dioxus.main

import android.os.Build
import android.webkit.WebView
import android.window.BackEvent
import android.window.OnBackAnimationCallback
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AppCompatActivity

class HkBackHandler(private val activity: AppCompatActivity, private val webView: WebView) {
    var enabled = false
        private set
    private val legacy = object : OnBackPressedCallback(false) {
        override fun handleOnBackPressed() = dispatch()
    }
    private var platform: Any? = null

    init {
        if (Build.VERSION.SDK_INT < 33) activity.onBackPressedDispatcher.addCallback(activity, legacy)
    }

    fun setEnabled(value: Boolean) {
        if (enabled == value) return
        enabled = value
        if (Build.VERSION.SDK_INT >= 33) {
            if (value) {
                val callback = if (Build.VERSION.SDK_INT >= 34) {
                    object : OnBackAnimationCallback {
                        override fun onBackStarted(event: BackEvent) = progress(event)
                        override fun onBackProgressed(event: BackEvent) = progress(event)
                        override fun onBackCancelled() {
                            webView.evaluateJavascript("window.dispatchEvent(new CustomEvent('hk-back-cancel'))", null)
                        }
                        override fun onBackInvoked() = dispatch()

                        private fun progress(event: BackEvent) {
                            val edge = if (event.swipeEdge == BackEvent.EDGE_LEFT) "left" else "right"
                            webView.evaluateJavascript(
                                "window.dispatchEvent(new CustomEvent('hk-back-progress', {detail:{progress:${event.progress},edge:'$edge'}}))", null
                            )
                        }
                    }
                } else OnBackInvokedCallback { dispatch() }
                platform = callback
                activity.onBackInvokedDispatcher.registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback
                )
            } else {
                (platform as? OnBackInvokedCallback)?.let {
                    activity.onBackInvokedDispatcher.unregisterOnBackInvokedCallback(it)
                }
                platform = null
            }
        } else {
            legacy.isEnabled = value
        }
    }

    fun close() {
        setEnabled(false)
        legacy.remove()
    }

    private fun dispatch() {
        webView.evaluateJavascript("window.dispatchEvent(new CustomEvent('hk-back'))", null)
    }
}
