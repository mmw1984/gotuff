package dev.dioxus.main

import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.View
import android.view.ViewGroup
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.widget.FrameLayout
import android.widget.ImageView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewStartUpConfig
import java.util.concurrent.Executors

typealias BuildConfig = com.mmw1984.hktransit.BuildConfig

class MainActivity : WryActivity() {
    companion object {
        private const val SPLASH_MAX_MS = 1500L
        private val SPLASH_BG = Color.parseColor("#10272B")
    }

    // --- android17 hooks begin ---
    private var nativeBridge: HkNativeBridge? = null

    // Wry's legacy key handler would consume KEYCODE_BACK and call
    // WebView.goBack() before the Android 13+ back callback reaches the app.
    // That re-enters navigation through popstate one frame later (and skips
    // predictive-back commit events entirely). Always let HkBackHandler own
    // Back; the page decides whether that means step a stop, close a sheet,
    // or move the task behind Home.
    override val handleBackNavigation: Boolean
        get() = false
    // --- android17 hooks end ---
    @Volatile
    private var safeTopInset = 0f

    @Volatile
    private var safeBottomInset = 0f

    @Volatile
    private var safeLeftInset = 0f

    @Volatile
    private var safeRightInset = 0f

    private var launchTime = 0L
    private var splashView: View? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        // Kick the Chromium engine boot onto a background thread before Wry
        // constructs the real WebView — implicit startup otherwise costs
        // several hundred ms of main-thread work at first use.
        try {
            WebViewCompat.startUpWebView(
                WebViewStartUpConfig.Builder(Executors.newSingleThreadExecutor()).build(),
            ) { }
        } catch (_: Throwable) { }
        super.onCreate(savedInstanceState)
        launchTime = SystemClock.uptimeMillis()
        WindowCompat.setDecorFitsSystemWindows(window, false)
        window.setBackgroundDrawable(ColorDrawable(SPLASH_BG))
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) {
            @Suppress("DEPRECATION")
            window.statusBarColor = Color.TRANSPARENT
            @Suppress("DEPRECATION")
            window.navigationBarColor = Color.TRANSPARENT
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                @Suppress("DEPRECATION")
                window.isStatusBarContrastEnforced = false
                window.isNavigationBarContrastEnforced = false
            }
        } else {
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
        // App-shell page, not a document: the WebView's own pinch zoom must
        // stay off or a two-finger touch anywhere outside the map scales the
        // whole UI like a webpage. MapLibre implements its own pinch with
        // touch events, so map zoom is unaffected.
        webView.settings.setSupportZoom(false)
        webView.settings.builtInZoomControls = false
        webView.settings.displayZoomControls = false
        try {
            webView.setRendererPriorityPolicy(WebView.RENDERER_PRIORITY_IMPORTANT, false)
        } catch (_: Throwable) { }
        nativeBridge = HkNativeBridge.attach(this, webView)
        // --- android17 hooks end ---
        webView.addJavascriptInterface(SafeAreaBridge(), "HKTransitInsets")
        // Splash holds until the page reports the map has rendered (load
        // event) or the hard cap hits — everything (location request, pmtiles,
        // fonts, style) is already racing behind it.
        installSplash()
        nativeBridge?.onMapReady = { webView.post { removeSplash() } }
        val remaining = SPLASH_MAX_MS - (SystemClock.uptimeMillis() - launchTime)
        webView.postDelayed({ removeSplash() }, remaining.coerceAtLeast(1200))
        // First real frame ≈ launch splash lifting — tell the page so the home
        // entrance animation plays when the user can actually see it, not
        // behind the window background.
        webView.post {
            webView.viewTreeObserver.addOnDrawListener(
                object : android.view.ViewTreeObserver.OnDrawListener {
                    override fun onDraw() {
                        // Removing a draw listener mid-dispatch throws
                        // IllegalStateException — defer it past this frame.
                        webView.post {
                            webView.viewTreeObserver.removeOnDrawListener(this)
                        }
                        webView.evaluateJavascript(
                            "window.dispatchEvent(new Event('hk-first-draw'))",
                            null
                        )
                    }
                }
            )
        }
        ViewCompat.setOnApplyWindowInsetsListener(webView) { view, insets ->
            val safeInsets = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
            )
            val density = view.resources.displayMetrics.density
            safeTopInset = safeInsets.top / density
            safeBottomInset = safeInsets.bottom / density
            safeLeftInset = safeInsets.left / density
            safeRightInset = safeInsets.right / density
            // Insets land after page eval — push so --sab and friends update.
            webView.evaluateJavascript(
                "window.dispatchEvent(new Event('hk-insets'))",
                null
            )
            insets
        }
        ViewCompat.requestApplyInsets(webView)
    }

    private fun installSplash() {
        if (splashView != null) return
        val content = findViewById<ViewGroup>(android.R.id.content) ?: return
        val splash = FrameLayout(this)
        splash.setBackgroundColor(SPLASH_BG)
        val logo = ImageView(this)
        val logoRes = resources.getIdentifier("konggo_foreground", "drawable", packageName)
        if (logoRes != 0) logo.setImageResource(logoRes)
        val size = (96 * resources.displayMetrics.density).toInt()
        val lp = FrameLayout.LayoutParams(size, size)
        lp.gravity = android.view.Gravity.CENTER
        splash.addView(logo, lp)
        content.addView(
            splash,
            ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        splashView = splash
    }

    private fun removeSplash() {
        val splash = splashView ?: return
        splashView = null
        splash.animate()
            .alpha(0f)
            .setDuration(180)
            .withEndAction {
                (splash.parent as? ViewGroup)?.removeView(splash)
            }
            .start()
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
