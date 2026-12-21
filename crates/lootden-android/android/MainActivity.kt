package dev.dioxus.main

import android.Manifest
import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ComponentName
import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.database.Cursor
import android.database.MatrixCursor
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.provider.Settings
import android.view.KeyEvent
import android.webkit.MimeTypeMap
import android.webkit.WebSettings
import android.webkit.WebView
import android.widget.Toast
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.atomic.AtomicInteger

typealias BuildConfig = app.lootden.next.BuildConfig

/**
 * The LootDen app: Rust (lootden-android) draws the UI in this activity's WebView through wry
 * and decides everything else. This class sets up the window for handhelds (landscape, no system
 * bars), turns controller buttons into the keys the UI's navigation reads, and offers the calls
 * the Rust side makes through JNI. Keep their names and signatures in step with src/android.rs.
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
        // A game's session ends when the player comes back to LootDen; Rust watches this count.
        resumed.incrementAndGet()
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

    /** How many times LootDen came back to the front. */
    fun resumes(): Int = resumed.get()

    /** What emulators.rs's Device needs: the listed packages that are installed, and the rest. */
    fun device(packagesJson: String): String {
        val wanted = JSONArray(packagesJson)
        val packages = JSONObject()
        val apks = JSONObject()
        for (i in 0 until wanted.length()) {
            val pkg = wanted.optString(i)
            runCatching { packageManager.getPackageInfo(pkg, 0) }.getOrNull()?.let { info ->
                packages.put(pkg, info.versionName ?: "")
                info.applicationInfo?.sourceDir?.let { apks.put(pkg, it) }
            }
        }
        return JSONObject()
            .put("packages", packages)
            .put("apks", apks)
            .put("sdcard", Environment.getExternalStorageDirectory().path)
            .put("ime", Settings.Secure.getString(contentResolver, Settings.Secure.DEFAULT_INPUT_METHOD) ?: "")
            .put("name", deviceName())
            .toString()
    }

    private fun deviceName(): String =
        Settings.Global.getString(contentResolver, Settings.Global.DEVICE_NAME)?.takeIf { it.isNotBlank() }
            ?: listOf(Build.MANUFACTURER, Build.MODEL).filter { it.isNotBlank() }.distinct().joinToString(" ").ifBlank { "Android" }

    /** Games go to shared storage, which needs All files access on Android 11 and later. */
    fun storageAllowed(): Boolean =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) Environment.isExternalStorageManager()
        else checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED

    /** Opens Android's page for All files access (or asks for storage on Android 10 and older). */
    fun askStorage() = runOnUiThread {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            runCatching { startActivity(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:$packageName"))) }
                .onFailure { runCatching { startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION)) } }
        } else {
            requestPermissions(arrayOf(Manifest.permission.WRITE_EXTERNAL_STORAGE, Manifest.permission.READ_EXTERNAL_STORAGE), 7)
        }
    }

    /**
     * Starts a game as emulators.rs's Launch describes it. Answers "" when it started, else what
     * went wrong, in words for the player.
     */
    fun launch(json: String): String = try {
        val l = JSONObject(json)
        startActivity(intentFor(l))
        ""
    } catch (err: ActivityNotFoundException) {
        // The emulator moved its game screen in an update: let it open the file its own way.
        val l = JSONObject(json)
        if (l.optBoolean("fallbackView") && !l.isNull("package")) {
            try {
                startActivity(view(File(l.optString("dataFile").ifEmpty { fileExtra(l) ?: "" })).setPackage(l.getString("package")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                ""
            } catch (again: Exception) {
                "The emulator wouldn't open the game. Update it, or pick another emulator."
            }
        } else "Couldn't start the emulator: ${err.message}"
    } catch (err: Exception) {
        "Couldn't start the game: ${err.message ?: err}"
    }

    private fun fileExtra(l: JSONObject): String? {
        val extras = l.optJSONArray("extras") ?: return null
        for (i in 0 until extras.length()) {
            val v = extras.getJSONArray(i).getJSONObject(1)
            if (v.optString("kind") == "fileUri") return v.optString("value")
        }
        return null
    }

    private fun view(file: File): Intent =
        Intent(Intent.ACTION_VIEW).setDataAndType(RomProvider.uriFor(this, file), "application/octet-stream")
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)

    private fun intentFor(l: JSONObject): Intent {
        val dataFile = l.optString("dataFile").takeIf { !l.isNull("dataFile") && it.isNotEmpty() }
        if (!l.isNull("chooser")) {
            return Intent.createChooser(view(File(dataFile!!)), l.getString("chooser")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        val intent = if (dataFile != null) view(File(dataFile)).setAction(l.getString("action")) else Intent(l.getString("action"))
        val pkg = l.optString("package").takeIf { !l.isNull("package") && it.isNotEmpty() }
        val activities = l.optJSONArray("activities") ?: JSONArray()
        val activity = (0 until activities.length()).map { activities.getString(it) }.firstOrNull { name ->
            pkg != null && runCatching { packageManager.getActivityInfo(ComponentName(pkg, name), 0); true }.getOrDefault(false)
        } ?: if (activities.length() > 0) activities.getString(0) else null
        if (pkg != null) {
            if (activity != null) intent.component = ComponentName(pkg, activity) else intent.setPackage(pkg)
        }
        // More files with the first (ARMSX3's installer: packages and licences), all in the clip.
        val more = l.optJSONArray("moreFiles") ?: JSONArray()
        if (dataFile != null && more.length() > 0) {
            val clip = ClipData.newRawUri(File(dataFile).name, RomProvider.uriFor(this, File(dataFile)))
            for (i in 0 until more.length()) clip.addItem(ClipData.Item(RomProvider.uriFor(this, File(more.getString(i)))))
            intent.clipData = clip
        }
        val extras = l.optJSONArray("extras") ?: JSONArray()
        for (i in 0 until extras.length()) {
            val pair = extras.getJSONArray(i)
            val v = pair.getJSONObject(1)
            when (v.optString("kind")) {
                "fileUri" -> {
                    val uri = RomProvider.uriFor(this, File(v.getString("value")))
                    intent.putExtra(pair.getString(0), uri.toString())
                    intent.clipData = ClipData.newRawUri(File(v.getString("value")).name, uri)
                    intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
                }
                else -> intent.putExtra(pair.getString(0), v.optString("value"))
            }
        }
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (l.optBoolean("clearTask") && activity != null) intent.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        if (l.optBoolean("singleTop")) intent.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        return intent
    }

    /** Android's folder picker; Rust asks pickedFolder() for the answer. */
    fun pickFolder() = runOnUiThread {
        picked = ""
        runCatching { startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), PICK_FOLDER) }.onFailure { picked = NONE }
    }

    /** "" while the picker is open, NONE when nothing usable was picked, else the folder's path. */
    fun pickedFolder(): String = picked

    @Deprecated("Activity results without androidx.activity")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == PICK_FOLDER) {
            val path = data?.data?.takeIf { resultCode == RESULT_OK }?.let { treePath(it) }
            if (resultCode == RESULT_OK && path == null) toast("Pick a folder on internal storage or the SD card")
            picked = path ?: NONE
        }
    }

    /** An app's Google Play page (an emulator to install), or its web page without the Play Store. */
    fun openStore(pkg: String) = runOnUiThread {
        runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("market://details?id=$pkg"))) }
            .onFailure { runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("https://play.google.com/store/apps/details?id=$pkg"))) } }
    }

    /** Starts afresh (a new process), after a change of server: the UI takes its server once. */
    fun restartApp() {
        val intent = packageManager.getLaunchIntentForPackage(packageName)?.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK)
        if (intent != null) startActivity(intent)
        finishAffinity()
        Runtime.getRuntime().exit(0)
    }

    companion object {
        private val resumed = AtomicInteger(0)
        private const val PICK_FOLDER = 2
        private const val NONE = "-"
        @Volatile private var picked: String = NONE

        /** content://…/tree/primary:ROMs → /storage/emulated/0/ROMs; 1234-ABCD:Games → /storage/1234-ABCD/Games. */
        fun treePath(tree: Uri): String? {
            val id = runCatching { android.provider.DocumentsContract.getTreeDocumentId(tree) }.getOrNull() ?: return null
            val volume = id.substringBefore(':')
            val rel = id.substringAfter(':', "")
            val root = if (volume.equals("primary", true)) Environment.getExternalStorageDirectory().path
                else if (Regex("[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}").matches(volume)) "/storage/$volume" else return null
            return if (rel.isEmpty()) root else "$root/$rel"
        }
    }
}

/**
 * Hands game files to emulators as content:// links (content://app.lootden.next.files/<path>),
 * read through the grant on the intent. A small stand-in for androidx's FileProvider, which
 * needs an XML resource dx's Gradle project can't carry. Only files on shared storage are served.
 */
class RomProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    private fun fileOf(uri: Uri): File {
        val f = File(uri.path ?: throw SecurityException("No file")).canonicalFile
        val roots = listOf(Environment.getExternalStorageDirectory().canonicalPath, "/storage", "/mnt/media_rw")
        if (roots.none { f.path == it || f.path.startsWith("$it/") }) throw SecurityException("Not a shared file")
        return f
    }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor =
        ParcelFileDescriptor.open(fileOf(uri), ParcelFileDescriptor.parseMode(mode))

    override fun getType(uri: Uri): String =
        MimeTypeMap.getSingleton().getMimeTypeFromExtension(fileOf(uri).extension.lowercase()) ?: "application/octet-stream"

    override fun query(uri: Uri, projection: Array<out String>?, selection: String?, selectionArgs: Array<out String>?, sortOrder: String?): Cursor {
        val f = fileOf(uri)
        val cols = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        val row = cols.map { c ->
            when (c) {
                OpenableColumns.DISPLAY_NAME -> f.name
                OpenableColumns.SIZE -> f.length()
                "_data" -> f.path
                else -> null
            }
        }.toTypedArray()
        return MatrixCursor(cols).apply { addRow(row) }
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0
    override fun update(uri: Uri, values: ContentValues?, selection: String?, selectionArgs: Array<out String>?): Int = 0

    companion object {
        fun uriFor(context: Context, file: File): Uri =
            Uri.Builder().scheme("content").authority("${context.packageName}.files").path(file.absolutePath).build()
    }
}
