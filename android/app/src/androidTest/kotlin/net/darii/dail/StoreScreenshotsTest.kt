package net.darii.dail

import android.graphics.Rect
import android.os.ParcelFileDescriptor
import android.util.Log
import android.view.WindowInsets
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.filters.SdkSuppress
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.runner.lifecycle.ActivityLifecycleMonitorRegistry
import androidx.test.runner.lifecycle.Stage
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The captures the store listing's screenshots are made of (STORE-18): the same screens in every store language, each
 * over that language's mail (the demo build with `-Pdail.fixture=listing`), written to
 * `/data/local/tmp/store/<language>/<n>.png`. `cargo xtask store` puts them in their devices; which capture goes on
 * which slide is the table in `xtask/src/store.rs`.
 *
 * The screens are reached by commands through the debug bridge, as an agent reaches them; only the message's full
 * width, which is the presenter's own, is a tap. The system bars are hidden, so a capture is dail and nothing else, as
 * large as the window `store-screenshots.yml` sets for a phone and a tablet.
 *
 * Off unless the runner gets `-e store true`, so CI's emulator job does not run it.
 */
@RunWith(AndroidJUnit4::class)
@SdkSuppress(minSdkVersion = 30)
class StoreScreenshotsTest {
    /** A store language: its folder, its number in dail, and its person with their two accounts. */
    private class Listing(
        val folder: String,
        val language: Int,
        val name: String,
        val me: String,
        val studio: String,
    )

    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val app = instrumentation.targetContext.packageName

    /** Runs [command] without a shell: it is split on spaces. */
    private fun shell(command: String): String {
        val output = instrumentation.uiAutomation.executeShellCommand(command)
        return ParcelFileDescriptor.AutoCloseInputStream(output).bufferedReader().readText()
    }

    /** A debug bridge answer. [arg] is JSON without spaces but in its strings, where they go as escapes. */
    private fun bridge(
        method: String,
        arg: String? = null,
    ): JSONObject {
        val escaped = arg?.map { if (it in '!'..'~') it.toString() else "\\u%04x".format(it.code) }?.joinToString("")
        return JSONObject(
            shell("content call --uri content://$app.debug --method $method" + (escaped?.let { " --arg $it" } ?: ""))
                .substringAfter("result=")
                .trim()
                .removeSuffix("}]"),
        )
    }

    /** Runs a command as `cli` and returns its receipt's `data`. */
    private fun exec(
        name: String,
        vararg args: Pair<String, Any>,
    ): JSONObject {
        val command = JSONObject().put("cmd", name)
        if (args.isNotEmpty()) command.put("args", JSONObject(args.toMap()))
        val answer = bridge("exec", command.toString())
        val receipt = answer.optJSONObject("receipt") ?: error("refused: $command -> $answer")
        return receipt.optJSONObject("data") ?: JSONObject()
    }

    private fun setting(
        key: String,
        value: Int,
    ) = exec("set_setting", "key" to key, "value" to value)

    private fun frame(): JSONObject = bridge("frame")

    private fun awaitThat(
        what: String,
        seconds: Int = 30,
        holds: () -> Boolean,
    ) {
        val deadline = System.currentTimeMillis() + seconds * 1000L
        while (!holds()) {
            check(System.currentTimeMillis() < deadline) { "never true: $what; frame: ${frame().toString().take(600)}" }
            Thread.sleep(200)
        }
    }

    private fun objects(array: JSONArray): List<JSONObject> = (0 until array.length()).map(array::getJSONObject)

    /** The accounts' IDs by address. */
    private fun accounts(): Map<String, String> {
        val accounts = bridge("state").getJSONObject("accounts")
        return accounts.keys().asSequence().associateBy { accounts.getJSONObject(it).getString("email") }
    }

    private fun inbox(email: String): String {
        val boxes = exec("list_mailboxes", "account" to accounts().getValue(email)).getJSONArray("mailboxes")
        return objects(boxes).first { it.optString("role") == "inbox" }.getString("id")
    }

    /** The conversations of [mailbox], newest first. */
    private fun threads(mailbox: String): List<String> =
        objects(exec("list_threads", "mailbox" to mailbox).getJSONArray("threads")).map { it.getString("id") }

    /**
     * Leaves [emails], addresses of [listing]'s person, as the only accounts, connected and with their mail; returns
     * the inbox of the first, open.
     */
    private fun only(
        listing: Listing,
        vararg emails: String,
    ): String {
        val before = accounts()
        for (email in emails) {
            // The demo has opened the first one by itself, without a name and untested.
            if (email !in before) exec("add_account", "preset" to "hostinger", "email" to email, "password" to "demo")
            val id = accounts().getValue(email)
            exec("update_account", "id" to id, "display_name" to listing.name)
            if (!connected(email)) exec("test_account", "id" to id)
        }
        for (id in before.filterKeys { it !in emails }.values) {
            exec("remove_account", "id" to id, "confirm" to true)
        }
        exec("sync_now")
        for (email in emails) {
            val mail = if (email == listing.me) MAIL else STUDIO_MAIL
            awaitThat("$email connected, with its mail", seconds = 60) {
                runCatching { connected(email) && threads(inbox(email)).size == mail }.getOrDefault(false)
            }
        }
        return inbox(emails.first()).also { exec("open_mailbox", "id" to it) }
    }

    private fun connected(email: String): Boolean {
        val account = bridge("state").getJSONObject("accounts").getJSONObject(accounts().getValue(email))
        return account.getJSONObject("status").getString("state") == "verified"
    }

    /** Hides the system bars, again before each capture: a text field that wants a keyboard brings one back. */
    private fun hideBars() =
        instrumentation.runOnMainSync {
            ActivityLifecycleMonitorRegistry
                .getInstance()
                .getActivitiesInStage(Stage.RESUMED)
                .forEach { it.window.insetsController?.hide(WindowInsets.Type.ime() or WindowInsets.Type.systemBars()) }
        }

    /** Waits until [holds] is true of the drawn frame, no snackbar is left and the screen has come to rest. */
    private fun settled(
        what: String,
        holds: (JSONObject) -> Boolean,
    ) {
        awaitThat(what) { frame().let { holds(it) && it.optJSONObject("snackbar") == null } }
        hideBars()
        // The frame is drawn; its slide and fade, and Compose's own snackbar timeout, take a little more.
        Thread.sleep(SETTLE_MS)
    }

    /** The settled screen as `<dir>/<n>.png`. */
    private fun shoot(
        dir: String,
        n: Int,
        what: String,
        holds: (JSONObject) -> Boolean,
    ) {
        settled(what, holds)
        shell("screencap -p $dir/$n.png")
        Log.i(TAG, "shot $dir/$n.png: $what")
    }

    /** Taps the control called [label]. */
    private fun tap(label: String) {
        fun find(info: AccessibilityNodeInfo): AccessibilityNodeInfo? {
            if (info.contentDescription?.toString() == label) return info
            return (0 until info.childCount).firstNotNullOfOrNull { i -> info.getChild(i)?.let(::find) }
        }
        val at = Rect()
        awaitThat("$label on screen") {
            val control = instrumentation.uiAutomation.rootInActiveWindow?.let(::find)
            control?.getBoundsInScreen(at)
            control != null
        }
        shell("input tap ${at.centerX()} ${at.centerY()}")
    }

    /** Gives the open message the whole window, or the panes back. The tap is repeated: a busy emulator can lose one. */
    private fun maximize(whole: Boolean) =
        awaitThat(if (whole) "the message alone" else "the message among the panes") {
            val frame = frame()
            val done = (frame.optJSONObject("list") == null) == whole
            if (!done) {
                tap(frame.getJSONObject("reader").getJSONObject("maximize").getString("label"))
                Thread.sleep(TAPPED_MS)
            }
            done
        }

    /** Whether [frame] shows a message with its body. */
    private fun opened(frame: JSONObject): Boolean {
        val message = frame.optJSONObject("reader")?.optJSONArray("messages")?.optJSONObject(0)
        return message?.has("body_key") == true
    }

    /** The settings' accounts, both of them connected. */
    private fun shootAccounts(
        listing: Listing,
        dir: String,
        n: Int,
    ) {
        only(listing, listing.me, listing.studio)
        exec("open_settings", "section" to "accounts")
        shoot(dir, n, "the accounts") { f -> f.optJSONObject("settings")?.optString("section") == "accounts" }
        exec("close_settings")
        only(listing, listing.me)
    }

    private fun phone(
        listing: Listing,
        dir: String,
    ) {
        val mail = threads(only(listing, listing.me))
        val listed = { f: JSONObject -> f.optJSONObject("reader") == null && f.optJSONObject("settings") == null }

        shoot(dir, 1, "the inbox", listed)
        exec("open_thread", "id" to mail[FERRY])
        shoot(dir, 3, "a letter", ::opened)
        exec("close_thread")

        setting("theme", DARK)
        exec("open_thread", "id" to mail[KEYS])
        shoot(dir, 2, "a private letter at night", ::opened)
        exec("close_thread")
        // The conversations read so far leave none marked as the current one.
        exec("select_threads", "ids" to JSONArray())
        shoot(dir, 5, "the inbox at night", listed)
        setting("theme", LIGHT)

        shootAccounts(listing, dir, 4)
    }

    private fun tablet(
        listing: Listing,
        dir: String,
    ) {
        val mail = threads(only(listing, listing.me))

        exec("open_thread", "id" to mail[ORDER])
        shoot(dir, 1, "the inbox and an order", ::opened)
        exec("open_thread", "id" to mail[FERRY])
        maximize(true)
        shoot(dir, 3, "a letter and nothing else", ::opened)
        maximize(false)
        exec("close_thread")

        setting("theme", DARK)
        exec("open_thread", "id" to mail[KEYS])
        shoot(dir, 2, "the inbox and a private letter at night", ::opened)
        exec("close_thread")
        setting("theme", LIGHT)

        // The sidebar as icons: with two accounts, some languages' words do not fit it.
        exec("toggle_sidebar")
        shootAccounts(listing, dir, 4)
        exec("toggle_sidebar")
    }

    @Test
    fun storeScreenshots() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue("only with -e store true", args.getString("store") == "true")
        shell("pm grant $app android.permission.POST_NOTIFICATIONS")
        shell("am start -W -n $app/net.darii.dail.MainActivity")
        awaitThat("the app's first frame", seconds = 60) {
            runCatching { frame().has("layout") }.getOrDefault(false)
        }
        val compact = frame().getJSONObject("layout").getString("class") == "compact"
        // No automatic mark-read: its snackbar would come up in the reader's shot, and the inbox keeps its unread rows.
        setting("mark_read_after_ms", 0)
        // Checks far enough apart that none runs while a screen is shot.
        setting("poll_secs", 300)
        setting("theme", LIGHT)
        shell("rm -rf $STORE")
        for (listing in LISTINGS) {
            val dir = "$STORE/${listing.folder}"
            shell("mkdir -p $dir")
            setting("language", listing.language)
            if (compact) phone(listing, dir) else tablet(listing, dir)
        }
    }

    private companion object {
        /** The accounts are those of `crates/app-testkit/fixtures/listing.json`. */
        val LISTINGS =
            listOf(
                Listing(
                    folder = "en-US",
                    language = 1,
                    name = "Nora Hale",
                    me = "nora@hale.example",
                    studio = "nora@northlight.example",
                ),
                Listing(
                    folder = "es-ES",
                    language = 3,
                    name = "Lucía Vega",
                    me = "lucia@vega.example",
                    studio = "lucia@estudio-norte.example",
                ),
                Listing(
                    folder = "fr-FR",
                    language = 2,
                    name = "Claire Morel",
                    me = "claire@morel.example",
                    studio = "claire@atelier-nord.example",
                ),
                Listing(
                    folder = "it-IT",
                    language = 8,
                    name = "Giulia Ferri",
                    me = "giulia@ferri.example",
                    studio = "giulia@studio-nord.example",
                ),
                Listing(
                    folder = "pt-BR",
                    language = 5,
                    name = "Marina Duarte",
                    me = "marina@duarte.example",
                    studio = "marina@estudio-norte.example",
                ),
                Listing(
                    folder = "pt-PT",
                    language = 6,
                    name = "Inês Carvalho",
                    me = "ines@carvalho.example",
                    studio = "ines@atelier-norte.example",
                ),
                Listing(
                    folder = "ro",
                    language = 4,
                    name = "Ioana Munteanu",
                    me = "ioana@munteanu.example",
                    studio = "ioana@atelier-nord.example",
                ),
            )

        /** How many conversations the fixture's inboxes hold: the person's own, the studio's. */
        const val MAIL = 8
        const val STUDIO_MAIL = 4

        /** Places in the person's inbox, newest first. */
        const val KEYS = 0
        const val FERRY = 1
        const val ORDER = 2

        const val LIGHT = 1
        const val DARK = 2
        const val STORE = "/data/local/tmp/store"
        const val SETTLE_MS = 1_500L

        /** For a tap to be drawn: a second one before that would take it back. */
        const val TAPPED_MS = 4_000L
        const val TAG = "StoreScreenshots"
    }
}
