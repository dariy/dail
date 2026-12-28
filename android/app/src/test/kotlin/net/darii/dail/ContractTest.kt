package net.darii.dail

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import net.darii.dail.ui.External
import net.darii.dail.ui.Field
import net.darii.dail.ui.Frame
import net.darii.dail.ui.ScanFailure
import net.darii.dail.ui.UiEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/** The contract fixtures `app-mobile`'s tests write (`crates/app-mobile/tests/it/contract.rs`). */
class ContractTest {
    private val strict = Json { explicitNulls = false }

    private fun fixtures(kind: String): Map<String, String> {
        val dir = File(checkNotNull(javaClass.classLoader?.getResource("contract/$kind")).toURI())
        return dir
            .listFiles()
            .orEmpty()
            .filter { it.extension == "json" }
            .associate { it.nameWithoutExtension to it.readText() }
    }

    @Test
    fun everyFrameDecodesStrictly() {
        val frames = fixtures("frames")
        assertTrue(frames.isNotEmpty())
        frames.forEach { (name, json) ->
            val frame = strict.decodeFromString(Frame.serializer(), json)
            assertTrue(name, frame.revision > 0)
        }
    }

    @Test
    fun framesSayWhenToTick() {
        // FLOW-7: the milliseconds until the screen changes with the clock, or null.
        val frames = fixtures("frames")
        val tick = { name: String -> strict.decodeFromString(Frame.serializer(), frames.getValue(name)).nextTickMs }
        assertEquals(null, tick("no_accounts"))
        // FLOW-16: that thread's body is still loading, so its next moment is Loading… at 300 ms.
        assertEquals(300L, tick("thread_360x800"))
        frames.keys.forEach { name -> tick(name)?.let { assertTrue(name, it >= 50) } }
    }

    @Test
    fun phoneBarsOverflowIntoAMenu() {
        // TCH-2: four icons on a phone, the rest under the ⋯ menu.
        val frames = fixtures("frames")
        val bulk = checkNotNull(strict.decodeFromString(Frame.serializer(), frames.getValue("bulk_360x800")).bulk)
        assertEquals(4, bulk.actions.size)
        assertTrue(bulk.overflow.isNotEmpty())
        val reader = checkNotNull(strict.decodeFromString(Frame.serializer(), frames.getValue("thread_360x800")).reader)
        assertEquals(4, reader.actions.size)
        assertTrue(reader.overflow.all { it.label.isNotEmpty() })
    }

    @Test
    fun aLongPressedFolderOpensItsActions() {
        // TCH-4: every folder of the drawer has a long press; the sheet lists the folder's actions.
        val frames = fixtures("frames")
        val drawer = checkNotNull(strict.decodeFromString(Frame.serializer(), frames.getValue("drawer_360x800")).drawer)
        assertTrue(drawer.accounts.flatMap { it.mailboxes }.all { it.longPress != null })
        assertTrue(drawer.footer.all { it.longPress == null })
        val menu = checkNotNull(strict.decodeFromString(Frame.serializer(), frames.getValue("folder_menu")).menu)
        assertEquals("Work", menu.title)
        assertTrue(menu.items.isNotEmpty())
        assertTrue(menu.items.all { it.icon != null && it.label.isNotEmpty() })
    }

    @Test
    fun messageCardsCarryArchiveAndTrashAsActions() {
        // A card has no swipes (the reader's drag closes the message): its long press lists them.
        val frame = strict.decodeFromString(Frame.serializer(), fixtures("frames").getValue("thread_360x800"))
        val cards = checkNotNull(frame.reader).messages
        assertTrue(cards.isNotEmpty())
        cards.forEach { card ->
            val icons = card.actions.map { it.icon }
            assertEquals(icons.indexOf("archive") + 1, icons.indexOf("delete"))
        }
    }

    @Test
    fun aBodyCrossesOnceAndIsHeldByKey() {
        // FLOW-15: the frame after the open names the body's key only; the app draws what it holds.
        val frames = fixtures("frames")
        val first = strict.decodeFromString(Frame.serializer(), frames.getValue("reader_html"))
        val next = strict.decodeFromString(Frame.serializer(), frames.getValue("reader_held"))
        val sent = checkNotNull(first.reader).messages[0]
        val named = checkNotNull(next.reader).messages[0]
        assertTrue(sent.body != null && sent.bodyKey != null)
        assertEquals(sent.bodyKey, named.bodyKey)
        assertEquals(null, named.body)
        val held = HeldBodies()
        assertEquals(false, held.take(first).missing)
        val drawn = held.take(next)
        assertEquals(false, drawn.missing)
        assertEquals(sent.body, checkNotNull(drawn.frame.reader).messages[0].body)
        // An app that never saw the first frame asks again.
        assertTrue(HeldBodies().take(next).missing)
    }

    @Test
    fun everyExternalDecodesStrictly() {
        fixtures("externals").forEach { (name, json) ->
            assertEquals(name, strict.decodeFromString(External.serializer(), json).external)
        }
    }

    @Test
    fun everyNotificationDecodesStrictly() {
        val notes = fixtures("notifications")
        assertEquals(setOf("new_mail", "not_sent", "push"), notes.keys)
        notes.forEach { (name, json) ->
            val note = strict.decodeFromString(Note.serializer(), json)
            assertEquals(name, if (note.tag == "push") "push" else note.channel)
            assertTrue(name, note.publicTitle.isNotEmpty())
        }
    }

    /** Kotlin's events, built as the app builds them, equal Rust's fixtures; a new one fails here. */
    @Test
    fun everyEventEncodesAsRustExpects() {
        val kotlin =
            mapOf(
                "back" to UiEvent.Back,
                "blur" to UiEvent.Blur(Field.To),
                "configure" to
                    UiEvent.Configure(360, 800, dark = true, fontScale = 1.25f, locale = "en-US", keyboard = false),
                "key" to UiEvent.Key("Ctrl+Z"),
                "key_down" to UiEvent.KeyDown(33, 101, ctrl = false, shift = false, alt = false, meta = false),
                "long_press" to UiEvent.LongPress(8),
                "missing_bodies" to UiEvent.MissingBodies,
                "refresh" to UiEvent.Refresh,
                "scan_cancelled" to UiEvent.ScanCancelled,
                "scan_failed" to UiEvent.ScanFailed(ScanFailure.Denied),
                "scanned" to UiEvent.Scanned("dail://pair?v=1&h=home.example&p=7443&c=ABCD2345&fp=5d41&n=Laptop"),
                "online" to UiEvent.Online,
                "network" to UiEvent.Network(true),
                "notification" to
                    UiEvent.Notification(
                        buildJsonObject {
                            put("act", "open_thread")
                            put("thread", "00000000-0000-0000-0000-000000000009")
                        },
                    ),
                "pair_link" to
                    UiEvent.PairLink("dail://pair?v=1&h=home.example&p=7443&c=ABCD2345&fp=5d41&n=Laptop"),
                "pinch" to UiEvent.Pinch(zoomIn = true),
                "scrolled" to UiEvent.Scrolled(first = 20, count = 12),
                "share" to
                    UiEvent.Share(
                        mailto = "mailto:bob@example.org?subject=Hi",
                        to = listOf("carol@example.org"),
                        subject = "Photos",
                        text = "Here",
                        files = listOf("content://com.example.files/a.pdf"),
                    ),
                "swipe" to UiEvent.Swipe(9),
                "tap" to UiEvent.Tap(7),
                "text" to UiEvent.Text(Field.Subject, "Lunch?"),
                "tick" to UiEvent.Tick,
                "visible" to UiEvent.Visible(true),
            )
        val rust = fixtures("events")
        assertEquals(rust.keys, kotlin.keys)
        rust.forEach { (name, json) ->
            assertEquals(name, strict.parseToJsonElement(json), kotlin.getValue(name).json())
        }
    }
}
