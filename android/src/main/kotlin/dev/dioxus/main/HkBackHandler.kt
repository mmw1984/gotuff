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
    private val legacy = object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() = dispatch()
    }
    private var platform: OnBackInvokedCallback? = null

    init {
        if (Build.VERSION.SDK_INT >= 33) {
            val callback = if (Build.VERSION.SDK_INT >= 34) {
                object : OnBackAnimationCallback {
                    override fun onBackStarted(event: BackEvent) = progress(event)
                    override fun onBackProgressed(event: BackEvent) = progress(event)
                    override fun onBackCancelled() {
                        webView.evaluateJavascript(
                            "window.dispatchEvent(new CustomEvent('hk-back-cancel'))",
                            null
                        )
                    }
                    override fun onBackInvoked() = dispatch()

                    private fun progress(event: BackEvent) {
                        if (!enabled) return
                        val edge = if (event.swipeEdge == BackEvent.EDGE_LEFT) "left" else "right"
                        webView.evaluateJavascript(
                            "window.dispatchEvent(new CustomEvent('hk-back-progress', {detail:{progress:${event.progress},edge:'$edge'}}))",
                            null
                        )
                    }
                }
            } else {
                OnBackInvokedCallback { dispatch() }
            }
            platform = callback
            activity.onBackInvokedDispatcher.registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback
            )
        } else {
            activity.onBackPressedDispatcher.addCallback(activity, legacy)
        }
    }

    fun setEnabled(value: Boolean) {
        enabled = value
    }

    fun close() {
        if (Build.VERSION.SDK_INT >= 33) {
            platform?.let { activity.onBackInvokedDispatcher.unregisterOnBackInvokedCallback(it) }
            platform = null
        }
        legacy.remove()
    }

    private fun dispatch() {
        webView.evaluateJavascript("window.dispatchEvent(new CustomEvent('hk-back'))", null)
    }
}
