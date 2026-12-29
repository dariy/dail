package net.darii.dail

import android.graphics.Rect
import android.os.Bundle
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.util.Log
import android.view.InputDevice
import android.view.MotionEvent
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
 * `/data/local/tmp/store/<language>/<n>.png`. `cargo xtask store` sets them on their paper, in the order of the
 * captions in `packaging/store/listing.json`.
 *
 * The screens are reached by commands through the debug bridge, as an agent reaches them. Only what dail shows for a
 * touch alone is touched: a swipe under way, the undo it offers, and a send's countdown. The system bars are hidden, so
 * a capture is dail and nothing else, as large as the window `store-screenshots.yml` sets for a phone and a tablet.
 *
 * Off unless the runner gets `-e store true`, so CI's emulator job does not run it.
 */
@RunWith(AndroidJUnit4::class)
@SdkSuppress(minSdkVersion = 30)
class StoreScreenshotsTest {
    /** A store language: its folder, its number in dail, its person's two accounts, and what they type. */
    private class Listing(
        val folder: String,
        val language: Int,
        val me: String,
        val studio: String,
        val reply: String,
        val query: String,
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

    /** Leaves [emails] as the only accounts, with their mail; returns the inbox of the first, open. */
    private fun only(vararg emails: String): String {
        val before = accounts()
        for (email in emails.filter { it !in before }) {
            exec("add_account", "preset" to "hostinger", "email" to email, "password" to "demo")
        }
        for (id in before.filterKeys { it !in emails }.values) {
            exec("remove_account", "id" to id, "confirm" to true)
        }
        exec("sync_now")
        for (email in emails) {
            val mail = if (email == emails.first()) MAIL else STUDIO_MAIL
            awaitThat("the mail of $email", seconds = 60) {
                runCatching { threads(inbox(email)).size == mail }.getOrDefault(false)
            }
        }
        return inbox(emails.first()).also { exec("open_mailbox", "id" to it) }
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
        capture(dir, n, what)
    }

    private fun capture(
        dir: String,
        n: Int,
        what: String,
    ) {
        shell("screencap -p $dir/$n.png")
        Log.i(TAG, "shot $dir/$n.png: $what")
    }

    /** The first node on screen that [matches], with its bounds. */
    private fun node(matches: (AccessibilityNodeInfo) -> Boolean): Pair<AccessibilityNodeInfo, Rect>? {
        fun find(info: AccessibilityNodeInfo): AccessibilityNodeInfo? {
            if (matches(info)) return info
            return (0 until info.childCount).firstNotNullOfOrNull { i -> info.getChild(i)?.let(::find) }
        }
        val found = instrumentation.uiAutomation.rootInActiveWindow?.let(::find) ?: return null
        return found to Rect().also(found::getBoundsInScreen)
    }

    private fun awaitNode(
        what: String,
        matches: (AccessibilityNodeInfo) -> Boolean,
    ): Pair<AccessibilityNodeInfo, Rect> {
        var found: Pair<AccessibilityNodeInfo, Rect>? = null
        awaitThat("$what on screen") { node(matches).also { found = it } != null }
        return checkNotNull(found)
    }

    /** The row of the list that shows the conversation at [index]. */
    private fun row(index: Int): Rect {
        val label = objects(frame().getJSONObject("list").getJSONArray("rows"))[index].getString("a11y")
        return awaitNode("the row $label") { it.contentDescription?.toString() == label }.second
    }

    /** A finger, down since [start]. */
    private fun touch(
        action: Int,
        x: Float,
        y: Float,
        start: Long,
    ) {
        val event = MotionEvent.obtain(start, SystemClock.uptimeMillis(), action, x, y, 0)
        event.source = InputDevice.SOURCE_TOUCHSCREEN
        instrumentation.uiAutomation.injectInputEvent(event, true)
        event.recycle()
    }

    /** Drags [row] by [share] of its width, runs [held] with the finger down, then takes it [back] or lets go. */
    private fun drag(
        row: Rect,
        share: Float,
        back: Boolean,
        held: () -> Unit = {},
    ) {
        val start = SystemClock.uptimeMillis()
        val from = row.exactCenterX()
        val y = row.exactCenterY()
        val steps = 20

        fun move(to: Float) {
            touch(MotionEvent.ACTION_MOVE, to, y, start)
            Thread.sleep(16)
        }
        touch(MotionEvent.ACTION_DOWN, from, y, start)
        val far = row.width() * share
        for (step in 1..steps) move(from + far * step / steps)
        held()
        if (back) {
            for (step in steps downTo 0) move(from + far * step / steps)
        }
        touch(MotionEvent.ACTION_UP, if (back) from else from + far, y, start)
    }

    /** One conversation swiped away, its undo offered, and the next one under the thumb. */
    private fun swipes(
        dir: String,
        n: Int,
        inbox: String,
    ) {
        repeat(TRIES) { attempt ->
            val before = threads(inbox).size
            drag(row(SWIPED), share = -0.5f, back = false)
            awaitThat("one archived") { threads(inbox).size < before }
            // The offer lasts 6 s: no settling here, and once more if the emulator was slower.
            hideBars()
            var offered = false
            drag(row(DRAGGED), share = -0.24f, back = true) {
                capture(dir, n, "a swipe and its undo")
                offered = frame().optJSONObject("snackbar") != null
            }
            exec("undo")
            awaitThat("the archive undone") { threads(inbox).size == before }
            if (offered) return
            Log.i(TAG, "the undo offer was gone at try ${attempt + 1}")
        }
        error("no capture with the undo offer in $TRIES tries")
    }

    /** A reply to the conversation [thread], in the composer; returns its draft. */
    private fun reply(
        thread: String,
        text: String,
    ): String {
        val message = objects(exec("get_thread", "id" to thread).getJSONArray("messages")).last().getString("id")
        val draft = exec("reply", "message" to message, "body" to text).getString("id")
        exec("open_composer", "id" to draft)
        awaitThat("the reply open") { frame().optJSONObject("composer")?.optString("draft") == draft }
        return draft
    }

    /** Send tapped on the open reply, then its countdown with the undo over the conversation it answers. */
    private fun sends(
        dir: String,
        n: Int,
    ) {
        val actions = objects(frame().getJSONObject("composer").getJSONArray("actions"))
        val label = actions.first { it.optString("icon") == "send" }.getString("label")
        Thread.sleep(SETTLE_MS)
        val (_, send) = awaitNode(label) { it.contentDescription?.toString() == label }
        shell("input tap ${send.centerX()} ${send.centerY()}")
        awaitThat("the countdown") { frame().optJSONObject("snackbar")?.optJSONObject("action") != null }
        exec("close_composer")
        hideBars()
        Thread.sleep(COUNTDOWN_MS)
        capture(dir, n, "a send's countdown")
    }

    /** Whether [frame] shows a message with its body. */
    private fun opened(frame: JSONObject): Boolean {
        val message = frame.optJSONObject("reader")?.optJSONArray("messages")?.optJSONObject(0)
        return message?.has("body_key") == true
    }

    private fun phone(
        listing: Listing,
        dir: String,
    ) {
        val inbox = only(listing.me)
        val mail = threads(inbox)
        val listed = { f: JSONObject -> f.optJSONObject("reader") == null && f.optJSONObject("composer") == null }

        shoot(dir, 1, "the inbox", listed)

        exec("open_thread", "id" to mail[ORDER])
        shoot(dir, 2, "the order, its pictures hidden", ::opened)
        exec("close_thread")

        setting("theme", DARK)
        exec("open_thread", "id" to mail[LETTER])
        shoot(dir, 3, "the letter at night", ::opened)
        exec("close_thread")
        setting("theme", LIGHT)

        // The conversations read so far leave none marked as the current one.
        exec("select_threads", "ids" to JSONArray())
        settled("the inbox again", listed)
        swipes(dir, 4, inbox)

        exec("open_thread", "id" to mail[FERRY])
        val draft = reply(mail[FERRY], listing.reply)
        sends(dir, 5)
        exec("cancel_send", "id" to draft)
        exec("discard_draft", "id" to draft)
        exec("close_thread")

        only(listing.me, listing.studio)
        exec("open_unified_inbox")
        shoot(dir, 6, "both accounts") { f -> (f.optJSONObject("list")?.optInt("total") ?: 0) > mail.size }
        only(listing.me)

        exec("open_palette")
        val (query, _) = awaitNode("the palette's query") { it.isEditable }
        val text = Bundle()
        text.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, listing.query)
        query.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, text)
        shoot(dir, 7, "the palette") { f ->
            f.optJSONObject("palette")?.optJSONObject("query")?.optString("text") == listing.query
        }
        exec("close_palette")
    }

    private fun tablet(
        listing: Listing,
        dir: String,
    ) {
        val inbox = only(listing.me)
        val mail = threads(inbox)

        exec("open_thread", "id" to mail[ORDER])
        shoot(dir, 1, "the inbox and the order", ::opened)
        exec("close_thread")

        setting("theme", DARK)
        exec("open_thread", "id" to mail[LETTER])
        shoot(dir, 2, "the inbox and the letter at night", ::opened)
        exec("close_thread")
        setting("theme", LIGHT)

        only(listing.me, listing.studio)
        exec("open_unified_inbox")
        val draft = reply(mail[FERRY], listing.reply)
        shoot(dir, 3, "both accounts and a reply") { f -> f.optJSONObject("composer") != null }
        exec("close_composer")
        exec("discard_draft", "id" to draft)
        only(listing.me)

        exec("open_settings", "section" to "appearance")
        shoot(dir, 4, "the appearance") { f -> f.optJSONObject("settings")?.optString("section") == "appearance" }
        exec("close_settings")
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
                    me = "nora@hale.example",
                    studio = "nora@northlight.example",
                    reply = "Saturday it is. I’ll bring the thermos and the good cookies.",
                    query = "mark",
                ),
                Listing(
                    folder = "es-ES",
                    language = 3,
                    me = "lucia@vega.example",
                    studio = "lucia@estudio-norte.example",
                    reply = "Pues el sábado. Llevo el termo y las galletas buenas.",
                    query = "marcar",
                ),
                Listing(
                    folder = "fr-FR",
                    language = 2,
                    me = "claire@morel.example",
                    studio = "claire@atelier-nord.example",
                    reply = "Va pour samedi. J’apporte le thermos et les bons biscuits.",
                    query = "marquer",
                ),
                Listing(
                    folder = "it-IT",
                    language = 8,
                    me = "giulia@ferri.example",
                    studio = "giulia@studio-nord.example",
                    reply = "Vada per sabato. Porto il thermos e i biscotti buoni.",
                    query = "segna",
                ),
                Listing(
                    folder = "pt-BR",
                    language = 5,
                    me = "marina@duarte.example",
                    studio = "marina@estudio-norte.example",
                    reply = "Sábado, então. Levo a garrafa térmica e os biscoitos bons.",
                    query = "marcar",
                ),
                Listing(
                    folder = "pt-PT",
                    language = 6,
                    me = "ines@carvalho.example",
                    studio = "ines@atelier-norte.example",
                    reply = "Sábado, então. Levo o termo e as bolachas boas.",
                    query = "marcar",
                ),
                Listing(
                    folder = "ro",
                    language = 4,
                    me = "ioana@munteanu.example",
                    studio = "ioana@atelier-nord.example",
                    reply = "Rămâne pe sâmbătă. Aduc termosul și biscuiții buni.",
                    query = "marc",
                ),
            )

        /** How many conversations the fixture's inboxes hold: the person's own, the studio's. */
        const val MAIL = 8
        const val STUDIO_MAIL = 4

        /** Places in the person's inbox, newest first. */
        const val LETTER = 0
        const val FERRY = 1
        const val ORDER = 2
        const val SWIPED = 4
        const val DRAGGED = 2

        const val LIGHT = 1
        const val DARK = 2
        const val STORE = "/data/local/tmp/store"
        const val SETTLE_MS = 1_500L

        /** For the composer to leave and the countdown to have begun. */
        const val COUNTDOWN_MS = 1_000L
        const val TRIES = 3
        const val TAG = "StoreScreenshots"
    }
}
