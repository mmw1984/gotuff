package dev.dioxus.main

import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.os.Build
import android.os.Bundle
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat

typealias BuildConfig = com.mmw1984.hktransit.BuildConfig

class MainActivity : WryActivity() {
    // --- android17 hooks begin ---
    private var nativeBridge: HkNativeBridge? = null

    override val handleBackNavigation: Boolean
        get() = nativeBridge?.handlesBack != true
    // --- android17 hooks end ---
    @Volatile
    private var safeTopInset = 0f

    @Volatile
    private var safeBottomInset = 0f

    @Volatile
    private var safeLeftInset = 0f

    @Volatile
    private var safeRightInset = 0f

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        window.setBackgroundDrawable(ColorDrawable(Color.BLACK))
        window.statusBarColor = Color.TRANSPARENT
        window.navigationBarColor = Color.TRANSPARENT
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            window.isStatusBarContrastEnforced = false
            window.isNavigationBarContrastEnforced = false
        }
        WindowCompat.getInsetsController(window, window.decorView).apply {
            isAppearanceLightStatusBars = true
            isAppearanceLightNavigationBars = true
        }
    }

    override fun onWebViewCreate(webView: WebView) {
        // --- android17 hooks begin ---
        super.onWebViewCreate(webView)
        nativeBridge = HkNativeBridge.attach(this, webView)
        // --- android17 hooks end ---
        webView.addJavascriptInterface(SafeAreaBridge(), "HKTransitInsets")
        ViewCompat.setOnApplyWindowInsetsListener(webView) { view, insets ->
            val safeInsets = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
            )
            val density = view.resources.displayMetrics.density
            safeTopInset = safeInsets.top / density
            safeBottomInset = safeInsets.bottom / density
            safeLeftInset = safeInsets.left / density
            safeRightInset = safeInsets.right / density
            insets
        }
        ViewCompat.requestApplyInsets(webView)
    }

    inner class SafeAreaBridge {
        @JavascriptInterface
        fun top(): Float = safeTopInset

        @JavascriptInterface
        fun bottom(): Float = safeBottomInset

        @JavascriptInterface
        fun left(): Float = safeLeftInset

        @JavascriptInterface
        fun right(): Float = safeRightInset
    }
}
