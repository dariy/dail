package net.darii.dail

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.DocumentsContract
import android.provider.Settings
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.core.content.edit
import androidx.core.net.toUri
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.delay
import net.darii.dail.ui.DailScreen
import net.darii.dail.ui.DailTheme
import net.darii.dail.ui.LocalBlobs
import net.darii.dail.ui.SaveFile
import net.darii.dail.ui.ScanFailure
import net.darii.dail.ui.UiEvent
import net.darii.dail.ui.color
import net.darii.dail.ui.tr

/** The one activity: draws the host's frames edge to edge and returns the user's events. */
class MainActivity : ComponentActivity() {
    private val host: Host
        get() = (application as DailApplication).host

    /** A short confirming vibration (`CONFIRM` from Android 11). */
    private val haptic =
        if (Build.VERSION.SDK_INT >=
            Build.VERSION_CODES.R
        ) {
            HapticFeedbackConstants.CONFIRM
        } else {
            HapticFeedbackConstants.KEYBOARD_TAP
        }

    /** The draft the open file picker attaches to. */
    private var picking: String? = null

    /** The system file picker; each picked file is copied and attached off the main thread. */
    private val pick =
        registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
            val draft = picking ?: return@registerForActivityResult
            picking = null
            if (uris.isEmpty()) return@registerForActivityResult
            io.execute { uris.forEach { host.import(draft, it) } }
        }

    /**
     * The QR code scanner is on screen (SRV-QR3). Process-scoped like the presenter's pending-scan
     * flag (both live with the application's host): a recreation (rotation) keeps the scanner, and
     * after process death both are gone, so no scanner reopens whose result Rust would drop.
     */
    private var scanning by mutableStateOf(scanOpen)

    /**
     * The camera permission, asked for when the scanner opens and only then. Refused (now, or for
     * good, when Android no longer asks): Rust's snackbar says so and points to the settings.
     */
    private val camera =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (granted) showScanner(true) else host.send(UiEvent.ScanFailed(ScanFailure.Denied))
        }

    private fun showScanner(open: Boolean) {
        scanOpen = open
        scanning = open
    }

    /** `scan_qr`: the scanner, after the permission if it is not granted yet. */
    private fun scan() {
        when {
            !packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY) -> {
                host.send(UiEvent.ScanFailed(ScanFailure.NoCamera))
            }

            checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED -> {
                showScanner(true)
            }

            else -> {
                camera.launch(Manifest.permission.CAMERA)
            }
        }
    }

    /** The scanner ended: its text, a cancel or why it could not run goes to Rust as it came. */
    private fun scanned(end: ScanEnd) {
        showScanner(false)
        when (end) {
            is ScanEnd.Scanned -> {
                window.decorView.performHapticFeedback(haptic)
                host.send(UiEvent.Scanned(end.text))
            }

            ScanEnd.Cancelled -> {
                host.send(UiEvent.ScanCancelled)
            }

            is ScanEnd.Failed -> {
                host.send(UiEvent.ScanFailed(end.reason))
            }
        }
    }

    /** The attachments the open "create document" or folder picker saves. */
    private var saving: Pair<String, List<SaveFile>>? = null

    /** One file: the system's "create document" picker, which never overwrites without asking. */
    private val createOne =
        registerForActivityResult(ActivityResultContracts.CreateDocument("*/*")) { uri ->
            val (blob, files) = saving ?: return@registerForActivityResult
            saving = null
            val file = files.firstOrNull() ?: return@registerForActivityResult
            if (uri != null) io.execute { report(listOf(write(blob, file, uri))) }
        }

    /** Several files: a folder; each becomes a new document (the provider renames taken names). */
    private val createAll =
        registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { tree ->
            val (blob, files) = saving ?: return@registerForActivityResult
            saving = null
            if (tree == null) return@registerForActivityResult
            io.execute {
                val folder =
                    DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
                report(
                    files.map { file ->
                        val uri =
                            runCatching {
                                DocumentsContract.createDocument(contentResolver, folder, file.mime, file.name)
                            }.getOrNull()
                        uri != null && write(blob, file, uri)
                    },
                )
            }
        }

    private fun save(
        blob: String,
        files: List<SaveFile>,
    ) {
        saving = blob to files
        if (files.size == 1) createOne.launch(files[0].name) else createAll.launch(null)
    }

    /**
     * Writes one attachment into a new document: Rust writes it through the descriptor's
     * `/proc/self/fd` path, so the bytes never cross JNI as an array (STORE-9). Runs on an IO
     * thread.
     */
    private fun write(
        blob: String,
        file: SaveFile,
        uri: Uri,
    ): Boolean = host.save(blob, file.part, uri)

    private fun report(saved: List<Boolean>) {
        val good = saved.count { it }
        val text =
            when {
                good == saved.size && good == 1 -> tr("Saved.")
                good == saved.size -> tr("Saved {n} files.", "n" to good)
                else -> tr("Saved {n} of {m} files.", "n" to good, "m" to saved.size)
            }
        runOnUiThread { Toast.makeText(this, text, Toast.LENGTH_SHORT).show() }
    }

    /** Opens an `http(s)` URL the user saw in full and chose to open, in the browser. */
    private fun openUrl(url: String) {
        val uri = url.toUri()
        if (uri.scheme?.lowercase() !in setOf("http", "https")) return
        val view = Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE)
        try {
            startActivity(view)
        } catch (_: ActivityNotFoundException) {
            Toast.makeText(this, tr("No app can open this link."), Toast.LENGTH_SHORT).show()
        }
    }

    /**
     * A hardware key that no view took (text fields take typing): its code, its character with
     * Shift only, and the modifiers go to the presenter, which maps them onto the keymap. System
     * keys (Back, Home, volume) stay Android's.
     */
    override fun onKeyDown(
        keyCode: Int,
        event: KeyEvent,
    ): Boolean {
        if (event.isSystem || keyCode == KeyEvent.KEYCODE_BACK) return super.onKeyDown(keyCode, event)
        val held = KeyEvent.META_CTRL_MASK or KeyEvent.META_ALT_MASK or KeyEvent.META_META_MASK
        host.send(
            UiEvent.KeyDown(
                code = keyCode,
                unicode = event.getUnicodeChar(event.metaState and held.inv()),
                ctrl = event.isCtrlPressed,
                shift = event.isShiftPressed,
                alt = event.isAltPressed,
                meta = event.isMetaPressed,
            ),
        )
        return true
    }

    /** Opens a screen of the system's settings that dail's settings link to. */
    private fun systemSettings(screen: String) {
        val intent =
            when (screen) {
                "battery" -> {
                    Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
                }

                "notifications" -> {
                    Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                        .putExtra(Settings.EXTRA_APP_PACKAGE, packageName)
                }

                else -> {
                    return
                }
            }
        try {
            startActivity(intent)
        } catch (_: ActivityNotFoundException) {
            Toast.makeText(this, tr("This phone has no such settings screen."), Toast.LENGTH_SHORT).show()
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        picking = savedInstanceState?.getString(PICKING)
        host.onExternal = { external ->
            when (external.external) {
                "import_files" -> {
                    external.args?.draft?.let { draft ->
                        val uris = external.args.uris.map(Uri::parse)
                        io.execute { uris.forEach { host.import(draft, it) } }
                    }
                }

                "sending" -> {
                    runOnUiThread { SendService.start(this) }
                }

                "open_url" -> {
                    external.args?.url?.let { url -> runOnUiThread { openUrl(url) } }
                }

                "save_files" -> {
                    val blob = external.args?.blob
                    val files = external.args?.files.orEmpty()
                    if (blob != null && files.isNotEmpty()) runOnUiThread { save(blob, files) }
                }

                "copy" -> {
                    external.args?.text?.let { text ->
                        runOnUiThread {
                            getSystemService(ClipboardManager::class.java)
                                ?.setPrimaryClip(ClipData.newPlainText("link", text))
                        }
                    }
                }

                "system_settings" -> {
                    external.args?.screen?.let { screen -> runOnUiThread { systemSettings(screen) } }
                }

                "haptic" -> {
                    runOnUiThread { window.decorView.performHapticFeedback(haptic) }
                }

                "scan_qr" -> {
                    runOnUiThread { scan() }
                }

                "pick_files" -> {
                    external.args?.draft?.let { draft ->
                        runOnUiThread {
                            picking = draft
                            pick.launch(arrayOf("*/*"))
                        }
                    }
                }
            }
        }
        host.open()
        if (savedInstanceState == null) {
            // From the recents screen Android hands back the intent that started the task: a
            // link in it was used then.
            if ((intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0) link(intent)
            shared(intent)?.let(host::send)
            Notifier.opened(intent)?.let { host.send(UiEvent.Notification(it)) }
        }
        setContent {
            val configuration = LocalConfiguration.current
            val dark =
                configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
            val size =
                with(LocalDensity.current) {
                    LocalWindowInfo.current.containerSize.let {
                        it.width.toDp() to
                            it.height.toDp()
                    }
                }
            LaunchedEffect(configuration, size) {
                host.send(
                    UiEvent.Configure(
                        widthDp = size.first.value.toInt(),
                        heightDp = size.second.value.toInt(),
                        dark = dark,
                        fontScale = configuration.fontScale,
                        locale = configuration.locales[0].toLanguageTag(),
                        keyboard = configuration.keyboard == Configuration.KEYBOARD_QWERTY,
                    ),
                )
            }
            val screen by host.frame.collectAsStateWithLifecycle()
            val ready = (screen as? Screen.Ready)?.frame
            val hasAccount = ready?.fab != null
            LaunchedEffect(hasAccount) { if (hasAccount) askForNotifications() }
            // FLOW-7: one tick when the frame says something on screen changes with the clock;
            // each frame cancels the wait the last one armed and arms its own.
            val tickIn = ready?.nextTickMs
            LaunchedEffect(ready?.revision, tickIn) {
                if (tickIn != null) {
                    delay(tickIn)
                    host.send(UiEvent.Tick)
                }
            }
            val theme = (screen as? Screen.Ready)?.theme
            // The status bar sits on the top bar (the chrome group: dark in Dail Light too), the
            // navigation bar on the content.
            val chromeDark = theme?.let { color(it.chrome["base"]).luminance() < HALF } ?: dark
            val contentDark = theme?.dark ?: dark
            LaunchedEffect(chromeDark, contentDark) {
                enableEdgeToEdge(statusBarStyle = bars(chromeDark), navigationBarStyle = bars(contentDark))
            }
            CompositionLocalProvider(LocalBlobs provides host::blob) {
                DailTheme(theme, dark) {
                    Box(Modifier.fillMaxSize()) {
                        DailScreen(
                            screen,
                            host::send,
                            onRestart = { Diagnostics.restart(this@MainActivity) },
                            onCopyDiagnostics = { error ->
                                Diagnostics.copy(this@MainActivity, error)
                                Toast.makeText(this@MainActivity, R.string.failed_copied, Toast.LENGTH_SHORT).show()
                            },
                        )
                        // Over the frame, which keeps its state underneath; its Back is the scanner's.
                        if (scanning) ScannerScreen(::scanned)
                    }
                }
            }
        }
    }

    private fun bars(dark: Boolean) =
        if (dark) SystemBarStyle.dark(TRANSPARENT) else SystemBarStyle.light(TRANSPARENT, TRANSPARENT)

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        link(intent)
        shared(intent)?.let(host::send)
        Notifier.opened(intent)?.let { host.send(UiEvent.Notification(it)) }
    }

    /**
     * A `dail://pair` link, sent once as `pair_link` (SRV-QR2): its data is then cleared, so
     * neither a recreation nor a later look at the intent sends it again. `host.send` runs after
     * the `open` queued before it, so a link that starts the app waits for the session.
     */
    private fun link(intent: Intent) {
        if (intent.action != Intent.ACTION_VIEW) return
        val event = pairLink(intent.data?.toString()) ?: return
        intent.data = null
        host.send(event)
    }

    /**
     * `POST_NOTIFICATIONS` (Android 13+), asked once, when it is first needed: the first frame
     * with an account (it offers *Compose*).
     */
    private fun askForNotifications() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU || Notifier.allowed(this)) return
        val prefs = getSharedPreferences("dail", MODE_PRIVATE)
        if (prefs.getBoolean(ASKED_NOTIFICATIONS, false)) return
        prefs.edit { putBoolean(ASKED_NOTIFICATIONS, true) }
        requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        picking?.let { outState.putString(PICKING, it) }
    }

    /** A network that comes back while the app is visible syncs (the first answer is the current one). */
    private val network =
        object : ConnectivityManager.NetworkCallback() {
            @Volatile var seen = false

            override fun onAvailable(network: Network) {
                if (seen) host.send(UiEvent.Online) else seen = true
            }

            override fun onLost(network: Network) {
                seen = true
            }

            /** Called at registration and on every change: the engine pauses prefetch while metered. */
            override fun onCapabilitiesChanged(
                network: Network,
                capabilities: NetworkCapabilities,
            ) {
                val metered = !capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
                if (metered != this.metered) {
                    this.metered = metered
                    host.send(UiEvent.Network(metered))
                }
            }

            @Volatile var metered: Boolean? = null
        }

    override fun onStart() {
        super.onStart()
        host.send(UiEvent.Visible(true))
        network.seen = false
        network.metered = null
        getSystemService(ConnectivityManager::class.java)?.registerDefaultNetworkCallback(network)
    }

    override fun onStop() {
        getSystemService(ConnectivityManager::class.java)?.let { runCatching { it.unregisterNetworkCallback(network) } }
        host.send(UiEvent.Visible(false))
        // Queued triage, draft saves and attachment saves still reach the servers.
        DailJobService.flush(this)
        super.onStop()
    }

    private companion object {
        /** Copies of picked files, one at a time, off the main thread. */
        val io: java.util.concurrent.ExecutorService =
            java.util.concurrent.Executors.newSingleThreadExecutor {
                Thread(
                    it,
                    "dail-import",
                ).apply { isDaemon = true }
            }

        const val PICKING = "picking"

        /** [scanning] for the next activity of this process (never saved in a bundle). */
        @Volatile var scanOpen = false
        const val ASKED_NOTIFICATIONS = "asked_notifications"
        const val HALF = 0.5f
        const val TRANSPARENT = android.graphics.Color.TRANSPARENT
    }
}

/**
 * A `dail://pair` link's text as the presenter's `pair_link` event, or `null` for any other data.
 * Only a prefix test: reading the link (what it may contain, which server) is Rust's.
 */
fun pairLink(data: String?): UiEvent.PairLink? {
    if (data == null || !data.startsWith(PAIR_PREFIX, ignoreCase = true)) return null
    val rest = data.substring(PAIR_PREFIX.length)
    return if (rest.isEmpty() || rest[0] in "?/#") UiEvent.PairLink(data) else null
}

private const val PAIR_PREFIX = "dail://pair"

/**
 * A `mailto:` link or a share as the presenter's `share` event, or `null` for any other intent.
 * Kotlin only reads the extras: which URIs may be attached is Rust's decision.
 */
fun shared(intent: Intent): UiEvent.Share? {
    val action = intent.action
    val mailto = intent.data?.takeIf { it.scheme.equals("mailto", ignoreCase = true) }?.toString()
    if (action !in setOf(Intent.ACTION_SEND, Intent.ACTION_SEND_MULTIPLE) && mailto == null) return null
    val files =
        when (action) {
            Intent.ACTION_SEND -> listOfNotNull(stream(intent))
            Intent.ACTION_SEND_MULTIPLE -> streams(intent)
            else -> emptyList()
        }
    return UiEvent.Share(
        mailto = mailto,
        to = intent.getStringArrayExtra(Intent.EXTRA_EMAIL)?.toList().orEmpty(),
        subject = intent.getStringExtra(Intent.EXTRA_SUBJECT),
        text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString(),
        files = files.map(Uri::toString),
    )
}

private fun stream(intent: Intent): Uri? =
    if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.TIRAMISU) {
        intent.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
    } else {
        @Suppress("DEPRECATION")
        intent.getParcelableExtra(Intent.EXTRA_STREAM)
    }

private fun streams(intent: Intent): List<Uri> =
    if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.TIRAMISU) {
        intent.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
    } else {
        @Suppress("DEPRECATION")
        intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM).orEmpty()
    }
