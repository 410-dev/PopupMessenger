package com.popupmessenger.pmnative

import android.Manifest
import android.app.Activity
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.view.HapticFeedbackConstants
import android.webkit.MimeTypeMap
import android.webkit.WebView
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.core.graphics.Insets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import com.google.firebase.FirebaseApp
import com.google.firebase.messaging.FirebaseMessaging
import java.io.File
import java.util.UUID
import org.json.JSONArray

/** Declared in this library's manifest; a subclass so it never clashes with another FileProvider. */
class PmFileProvider : FileProvider()

@InvokeArg
class PathArgs {
    var path: String = ""
}

@InvokeArg
class AppearanceArgs {
    var mode: String = "system"
    var dark: Boolean = false
}

@TauriPlugin
class NativePlugin(private val activity: Activity) : Plugin(activity) {

    /**
     * Android 15+ draws apps edge to edge: the WebView reports no safe-area insets and no
     * longer shrinks for the keyboard. Hand the system bar, cutout and keyboard sizes (in
     * CSS pixels) to the page whenever they change; app.js lays out with them.
     */
    private var webView: WebView? = null

    override fun load(webView: WebView) {
        this.webView = webView
        ViewCompat.setOnApplyWindowInsetsListener(webView) { v, insets ->
            val d = activity.resources.displayMetrics.density
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            val js = "window.__pmInsets && window.__pmInsets(%.1f,%.1f,%.1f,%.1f,%.1f)".format(
                java.util.Locale.ROOT, bars.top / d, bars.bottom / d, bars.left / d, bars.right / d, ime.bottom / d)
            webView.post { webView.evaluateJavascript(js, null) }
            // The page makes room for the keyboard. A newer WebView (149 does, 134 did not) that hears of it
            // too shrinks what is visible once more and pushes the page up, header and all.
            val rest = WindowInsetsCompat.Builder(insets).setInsets(WindowInsetsCompat.Type.ime(), Insets.NONE).build()
            ViewCompat.onApplyWindowInsets(v, rest)
        }
        webView.post { ViewCompat.requestApplyInsets(webView) }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            // Named by the relay in its push messages (relay/src/push.rs).
            val channel = NotificationChannel("messages", "쪽지와 채팅", NotificationManager.IMPORTANCE_HIGH)
            activity.getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
        }
        take(activity.intent)
    }

    // ---------------------------------------------------------------- opened by another app

    private val sharedFiles = ArrayList<String>()
    private var sharedText = ""
    /** Shared files that could not be read. */
    private var unread = 0
    private var tapped: JSObject? = null
    /** Copies being made; `takeLaunch` waits for them. */
    private var copying: Thread? = null

    override fun onNewIntent(intent: Intent) {
        take(intent)
        val previous = copying
        Thread {
            previous?.join()
            activity.runOnUiThread { webView?.evaluateJavascript("window.__pmLaunch && window.__pmLaunch()", null) }
        }.start()
    }

    /** Keeps what a share or a tapped notification brought until the page asks for it. */
    private fun take(intent: Intent?) {
        if (intent == null || intent.getBooleanExtra("pm.taken", false)) return
        // After the process was ended, Android starts the activity with its old intent again.
        if (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return
        intent.putExtra("pm.taken", true)
        intent.getStringExtra("kind")?.let { kind ->
            val o = JSObject()
            o.put("kind", kind)
            o.put("tenancy", intent.getStringExtra("tenancy") ?: "")
            o.put("room", intent.getStringExtra("room") ?: "")
            tapped = o
        }
        @Suppress("DEPRECATION")
        val uris: List<Uri> = when (intent.action) {
            Intent.ACTION_SEND -> listOfNotNull(intent.getParcelableExtra(Intent.EXTRA_STREAM) as? Uri)
            Intent.ACTION_SEND_MULTIPLE -> intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)?.filterNotNull() ?: emptyList()
            else -> return
        }
        synchronized(sharedFiles) {
            sharedText = intent.getStringExtra(Intent.EXTRA_TEXT) ?: ""
        }
        val previous = copying
        copying = Thread {
            previous?.join()
            for (uri in uris) {
                val path = copyIn(uri)
                synchronized(sharedFiles) { if (path != null) sharedFiles.add(path) else unread++ }
            }
        }.also { it.start() }
    }

    /** Permission to read a shared URI ends with the activity: copy it. */
    private fun copyIn(uri: Uri): String? {
        // Another app must not make us read our own files by naming them.
        if (uri.scheme != "content" || uri.authority?.startsWith(activity.packageName) == true) return null
        return try {
            val resolver = activity.contentResolver
            var name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            } ?: uri.lastPathSegment ?: "file"
            name = name.replace(Regex("[/\\\\\\p{Cntrl}]"), "_").trim('.', ' ').take(150).ifEmpty { "file" }
            if (!name.contains('.')) {
                MimeTypeMap.getSingleton().getExtensionFromMimeType(resolver.getType(uri))?.let { name += ".$it" }
            }
            val dir = File(File(activity.cacheDir, "incoming"), UUID.randomUUID().toString()).apply { mkdirs() }
            val f = File(dir, name)
            resolver.openInputStream(uri)?.use { i -> f.outputStream().use { i.copyTo(it) } } ?: return null
            f.path
        } catch (e: Exception) {
            null
        }
    }

    @Command
    fun takeLaunch(invoke: Invoke) {
        val wait = copying
        Thread {
            wait?.join()
            val out = JSObject()
            synchronized(sharedFiles) {
                out.put("files", JSONArray(sharedFiles))
                out.put("text", sharedText)
                out.put("failed", unread)
                unread = 0
                sharedFiles.clear()
                sharedText = ""
            }
            tapped?.let { out.put("open", it) }
            tapped = null
            invoke.resolve(out)
        }.start()
    }

    @Command
    fun openUrl(invoke: Invoke) {
        val url = Uri.parse(invoke.parseArgs(PathArgs::class.java).path)
        if (url.scheme != "https" && url.scheme != "http") return invoke.reject("열 수 없는 주소입니다")
        activity.runOnUiThread {
            try {
                activity.startActivity(Intent(Intent.ACTION_VIEW, url).addCategory(Intent.CATEGORY_BROWSABLE))
                invoke.resolve()
            } catch (e: ActivityNotFoundException) {
                invoke.reject("브라우저가 없습니다")
            }
        }
    }

    // ---------------------------------------------------------------- push

    /** The FCM token, or an empty one when the app was built without google-services.json. */
    @Command
    fun pushToken(invoke: Invoke) {
        val out = JSObject()
        out.put("platform", "fcm")
        out.put("token", "")
        if (FirebaseApp.getApps(activity as Context).isEmpty()) return invoke.resolve(out)
        if (Build.VERSION.SDK_INT >= 33 &&
            ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            activity.runOnUiThread {
                ActivityCompat.requestPermissions(activity, arrayOf(Manifest.permission.POST_NOTIFICATIONS), 41)
            }
        }
        // Given even while the question is on screen: without permission nothing is shown.
        FirebaseMessaging.getInstance().token.addOnCompleteListener {
            if (it.isSuccessful) out.put("token", it.result ?: "")
            invoke.resolve(out)
        }
    }

    private fun file(invoke: Invoke): File? {
        val f = File(invoke.parseArgs(PathArgs::class.java).path)
        if (!f.isFile) {
            invoke.reject("파일이 없습니다")
            return null
        }
        return f
    }

    /** A content:// URI other apps may read; files outside the provider's roots are copied to the cache first. */
    private fun uriFor(f: File): Uri {
        val authority = activity.packageName + ".pmfiles"
        return try {
            FileProvider.getUriForFile(activity, authority, f)
        } catch (e: IllegalArgumentException) {
            val dir = File(activity.cacheDir, "share").apply { mkdirs() }
            val copy = File(dir, f.name)
            f.copyTo(copy, overwrite = true)
            FileProvider.getUriForFile(activity, authority, copy)
        }
    }

    private fun mimeOf(f: File): String =
        MimeTypeMap.getSingleton().getMimeTypeFromExtension(f.extension.lowercase()) ?: "application/octet-stream"

    @Command
    fun open(invoke: Invoke) {
        val f = file(invoke) ?: return
        activity.runOnUiThread {
            try {
                val uri = uriFor(f)
                val view = Intent(Intent.ACTION_VIEW)
                    .setDataAndType(uri, mimeOf(f))
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                activity.startActivity(view)
                invoke.resolve()
            } catch (e: ActivityNotFoundException) {
                invoke.reject("이 파일을 열 수 있는 앱이 없습니다. 공유를 사용하세요")
            } catch (e: Exception) {
                invoke.reject(e.message ?: "파일을 열 수 없습니다")
            }
        }
    }

    @Command
    fun share(invoke: Invoke) {
        val f = file(invoke) ?: return
        activity.runOnUiThread {
            try {
                val uri = uriFor(f)
                val send = Intent(Intent.ACTION_SEND)
                    .setType(mimeOf(f))
                    .putExtra(Intent.EXTRA_STREAM, uri)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                send.clipData = ClipData.newRawUri(f.name, uri)
                activity.startActivity(Intent.createChooser(send, f.name))
                invoke.resolve()
            } catch (e: Exception) {
                invoke.reject(e.message ?: "공유할 수 없습니다")
            }
        }
    }

    /** Copies into the public Download/PopupMessenger folder (Android 10+, no permission needed). */
    @Command
    fun save(invoke: Invoke) {
        val f = file(invoke) ?: return
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            invoke.reject("이 Android 버전에서는 공유 > 파일에 저장을 사용하세요")
            return
        }
        Thread {
            try {
                val folder = Environment.DIRECTORY_DOWNLOADS + "/PopupMessenger"
                val values = ContentValues().apply {
                    put(MediaStore.MediaColumns.DISPLAY_NAME, f.name)
                    put(MediaStore.MediaColumns.MIME_TYPE, mimeOf(f))
                    put(MediaStore.MediaColumns.RELATIVE_PATH, folder)
                    put(MediaStore.MediaColumns.IS_PENDING, 1)
                }
                val resolver = activity.contentResolver
                val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                    ?: throw Exception("저장할 수 없습니다")
                try {
                    resolver.openOutputStream(uri)?.use { out -> f.inputStream().use { it.copyTo(out) } }
                        ?: throw Exception("저장할 수 없습니다")
                    values.clear()
                    values.put(MediaStore.MediaColumns.IS_PENDING, 0)
                    resolver.update(uri, values, null, null)
                } catch (e: Exception) {
                    resolver.delete(uri, null, null)
                    throw e
                }
                val ret = JSObject()
                ret.put("saved", "$folder/${f.name}")
                invoke.resolve(ret)
            } catch (e: Exception) {
                invoke.reject(e.message ?: "저장할 수 없습니다")
            }
        }.start()
    }

    /** Sends the insets again (the page may have loaded after the first report). */
    @Command
    fun insets(invoke: Invoke) {
        activity.runOnUiThread {
            webView?.let { ViewCompat.requestApplyInsets(it) }
            invoke.resolve()
        }
    }

    /** Light or dark icons in the system bars: the page may differ from the system. */
    @Command
    fun appearance(invoke: Invoke) {
        val dark = invoke.parseArgs(AppearanceArgs::class.java).dark
        activity.runOnUiThread {
            activity.window?.let {
                val c = WindowCompat.getInsetsController(it, it.decorView)
                c.isAppearanceLightStatusBars = !dark
                c.isAppearanceLightNavigationBars = !dark
            }
            invoke.resolve()
        }
    }

    @Command
    fun haptic(invoke: Invoke) {
        activity.runOnUiThread {
            val flag = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) HapticFeedbackConstants.CONFIRM
                       else HapticFeedbackConstants.LONG_PRESS
            activity.window?.decorView?.performHapticFeedback(flag)
            invoke.resolve()
        }
    }
}
