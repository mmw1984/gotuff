package dev.dioxus.main

import android.webkit.WebView

typealias BuildConfig = com.mmw1984.hktransit.BuildConfig

class MainActivity : WryActivity() {
    // --- android17 hooks begin ---
    override val handleBackNavigation = false

    override fun onWebViewCreate(webView: WebView) {
        super.onWebViewCreate(webView)
        HkNativeBridge.attach(this, webView)
    }
    // --- android17 hooks end ---
}
