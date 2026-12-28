package net.darii.dail.ui

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.add
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import kotlinx.serialization.json.putJsonObject

/** A text field of the composer, the palette or the account setup (`app_mobile::Field`). */
@Serializable
enum class Field(
    val wire: String,
) {
    @SerialName("to")
    To("to"),

    @SerialName("cc")
    Cc("cc"),

    @SerialName("bcc")
    Bcc("bcc"),

    @SerialName("subject")
    Subject("subject"),

    @SerialName("body")
    Body("body"),

    @SerialName("query")
    Query("query"),

    @SerialName("email")
    Email("email"),

    @SerialName("name")
    Name("name"),

    @SerialName("imap")
    Imap("imap"),

    @SerialName("smtp")
    Smtp("smtp"),

    @SerialName("password")
    Password("password"),

    @SerialName("server")
    Server("server"),

    @SerialName("code")
    Code("code"),

    @SerialName("signature")
    Signature("signature"),
}

/**
 * One event for the presenter (`app_mobile::UiEvent`): `{"event": …, "args": {…}}`. Kotlin
 * never builds a command; it returns the action IDs of the frame it shows.
 */
sealed interface UiEvent {
    fun json(): JsonObject

    data class Configure(
        val widthDp: Int,
        val heightDp: Int,
        val dark: Boolean,
        val fontScale: Float,
        val locale: String?,
        val keyboard: Boolean,
    ) : UiEvent {
        override fun json() =
            event("configure") {
                put("width_dp", widthDp)
                put("height_dp", heightDp)
                put("dark", dark)
                put("font_scale", fontScale)
                locale?.let { put("locale", it) }
                put("keyboard", keyboard)
            }
    }

    data class Visible(
        val visible: Boolean,
    ) : UiEvent {
        override fun json() = event("visible") { put("visible", visible) }
    }

    data class Tap(
        val action: ActionId,
    ) : UiEvent {
        override fun json() = event("tap") { put("action", action) }
    }

    data class LongPress(
        val action: ActionId,
    ) : UiEvent {
        override fun json() = event("long_press") { put("action", action) }
    }

    data class Swipe(
        val action: ActionId,
    ) : UiEvent {
        override fun json() = event("swipe") { put("action", action) }
    }

    /** A pinch on the message ended: fingers apart (`zoomIn`) or together (MISC-6). */
    data class Pinch(
        val zoomIn: Boolean,
    ) : UiEvent {
        override fun json() = event("pinch") { put("zoom_in", zoomIn) }
    }

    data class Scrolled(
        val first: Int,
        val count: Int,
    ) : UiEvent {
        override fun json() =
            event("scrolled") {
                put("first", first)
                put("count", count)
            }
    }

    data object Back : UiEvent {
        override fun json() = event("back")
    }

    data object Refresh : UiEvent {
        override fun json() = event("refresh")
    }

    data object Online : UiEvent {
        override fun json() = event("online")
    }

    /** The default network's metered state (STORE-8): prefetch and backfill wait while metered. */
    data class Network(
        val metered: Boolean,
    ) : UiEvent {
        override fun json() = event("network") { put("metered", metered) }
    }

    /** A tap on a notification: its `open`, passed back verbatim. */
    data class Notification(
        val act: JsonObject,
    ) : UiEvent {
        override fun json() = event("notification") { put("act", act) }
    }

    /** A hardware key no text field took, as Android reports it; Rust maps it to a chord. */
    data class KeyDown(
        val code: Int,
        val unicode: Int,
        val ctrl: Boolean,
        val shift: Boolean,
        val alt: Boolean,
        val meta: Boolean,
    ) : UiEvent {
        override fun json() =
            event("key_down") {
                put("code", code)
                put("unicode", unicode)
                put("ctrl", ctrl)
                put("shift", shift)
                put("alt", alt)
                put("meta", meta)
            }
    }

    data class Text(
        val field: Field,
        val text: String,
    ) : UiEvent {
        override fun json() =
            event("text") {
                put("field", field.wire)
                put("text", text)
            }
    }

    data class Blur(
        val field: Field,
    ) : UiEvent {
        override fun json() = event("blur") { put("field", field.wire) }
    }

    data class Key(
        val chord: String,
    ) : UiEvent {
        override fun json() = event("key") { put("chord", chord) }
    }

    data object Tick : UiEvent {
        override fun json() = event("tick")
    }

    /** A frame named a body's key whose blocks the app does not hold (FLOW-15): the next frame carries them. */
    data object MissingBodies : UiEvent {
        override fun json() = event("missing_bodies")
    }

    /** A `mailto:` link or a share from another app; Rust decides what the draft gets. */
    data class Share(
        val mailto: String?,
        val to: List<String>,
        val subject: String?,
        val text: String?,
        val files: List<String>,
    ) : UiEvent {
        override fun json() =
            event("share") {
                mailto?.let { put("mailto", it) }
                if (to.isNotEmpty()) putJsonArray("to") { to.forEach { add(it) } }
                subject?.let { put("subject", it) }
                text?.let { put("text", it) }
                if (files.isNotEmpty()) putJsonArray("files") { files.forEach { add(it) } }
            }
    }

    /** A `dail://pair` link from outside the app (the deep link, the scanner); Rust reads it. */
    data class PairLink(
        val uri: String,
    ) : UiEvent {
        override fun json() = event("pair_link") { put("uri", uri) }
    }

    /** The in-app scanner's first decoded QR code, as decoded (SRV-QR3); Rust reads it. */
    data class Scanned(
        val text: String,
    ) : UiEvent {
        override fun json() = event("scanned") { put("text", text) }
    }

    /** The user closed the scanner without a code. */
    data object ScanCancelled : UiEvent {
        override fun json() = event("scan_cancelled")
    }

    /** The scanner could not run; Rust says why in the snackbar. */
    data class ScanFailed(
        val reason: ScanFailure,
    ) : UiEvent {
        override fun json() = event("scan_failed") { put("reason", reason.wire) }
    }
}

/** Why the scanner could not run (`app_mobile::event::ScanFailure`). */
enum class ScanFailure(
    val wire: String,
) {
    /** The camera permission was refused (now or for good). */
    Denied("denied"),

    /** The device has no camera. */
    NoCamera("no_camera"),

    /** The camera did not start. */
    Failed("failed"),
}

private fun event(
    name: String,
    args: (kotlinx.serialization.json.JsonObjectBuilder.() -> Unit)? = null,
) = buildJsonObject {
    put("event", name)
    if (args != null) putJsonObject("args", args)
}
