package dev.dioxus.main

import android.annotation.SuppressLint
import android.graphics.Color
import android.os.Bundle
import android.view.KeyEvent
import android.webkit.WebSettings
import android.webkit.WebView
import android.widget.Toast
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat

typealias BuildConfig = app.lootden.next.BuildConfig

/**
 * The LootDen app: Rust (lootden-android) draws the UI in this activity's WebView through wry.
 * This class only sets up the window for handhelds (landscape, no system bars), turns controller
 * buttons into the keys the UI's navigation reads, and offers a few calls the Rust side makes
 * through JNI (keep their names and signatures in step with src/android.rs).
 */
class MainActivity : WryActivity() {
    private var web: WebView? = null

    // Back goes to the UI (its Back key), not to the WebView's page history.
    override val handleBackNavigation: Boolean = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        immersive()
    }

    @SuppressLint("SetJavaScriptEnabled")
    override fun onWebViewCreate(webView: WebView) {
        web = webView
        webView.setBackgroundColor(Color.parseColor("#120C24"))
        webView.isFocusable = true
        webView.isFocusableInTouchMode = true
        // Android 8+ tints a focused view with no focus drawable whenever a d-pad (not touch)
        // moved focus: over a full-screen WebView that washes out the whole app.
        webView.defaultFocusHighlightEnabled = false
        with(webView.settings) {
            mediaPlaybackRequiresUserGesture = false
            // Covers and screenshots come from the LootDen server, usually plain http on the LAN.
            mixedContentMode = WebSettings.MIXED_CONTENT_ALWAYS_ALLOW
            userAgentString = "$userAgentString LootDenAndroid/${BuildConfig.VERSION_NAME}"
        }
        WebView.setWebContentsDebuggingEnabled(BuildConfig.DEBUG)
    }

    override fun onResume() {
        super.onResume()
        immersive()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) immersive()
    }

    private fun immersive() {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        WindowInsetsControllerCompat(window, window.decorView).apply {
            hide(WindowInsetsCompat.Type.systemBars())
            systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        }
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        val mapped = keyFor(event.keyCode)
        val e = if (mapped != null) KeyEvent(event.downTime, event.eventTime, event.action, mapped, event.repeatCount, event.metaState) else event
        // Keep the page focused, so the d-pad and buttons reach the UI's navigation.
        web?.let { if (!it.hasFocus()) it.requestFocus() }
        return super.dispatchKeyEvent(e)
    }

    /** Controller buttons as the keyboard keys the UI reads (lootden-ui's root onkeydown). */
    private fun keyFor(code: Int): Int? = when (code) {
        KeyEvent.KEYCODE_BUTTON_A -> KeyEvent.KEYCODE_ENTER
        KeyEvent.KEYCODE_BUTTON_B, KeyEvent.KEYCODE_BACK -> KeyEvent.KEYCODE_ESCAPE
        KeyEvent.KEYCODE_BUTTON_L1 -> KeyEvent.KEYCODE_PAGE_UP
        KeyEvent.KEYCODE_BUTTON_R1 -> KeyEvent.KEYCODE_PAGE_DOWN
        KeyEvent.KEYCODE_BUTTON_THUMBR -> KeyEvent.KEYCODE_MOVE_HOME
        else -> null
    }

    // ---- Called from Rust (src/android.rs) ---------------------------------------------------

    fun appVersion(): String = BuildConfig.VERSION_NAME

    fun toast(text: String) {
        runOnUiThread { Toast.makeText(this, text, Toast.LENGTH_LONG).show() }
    }
}
