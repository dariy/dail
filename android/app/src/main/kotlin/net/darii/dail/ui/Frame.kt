package net.darii.dail.ui

import androidx.compose.runtime.Immutable
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject

/**
 * The screen models of `app_mobile::frame`, by hand. The contract fixtures, decoded strictly,
 * keep them in step with Rust (`FrameContractTest`). Every type is `@Immutable` (FLOW-15): a frame
 * is never changed once decoded, so Compose skips the rows and blocks equal to the last frame's
 * (action IDs stay while on screen, FLOW-6).
 */
val contract = Json { explicitNulls = false }

/** The latest frame's texts for what Kotlin composes itself: English template to the language. */
@Volatile
var labels: Map<String, String> = emptyMap()

/** The text of an English [template], placeholders filled from [args]. */
fun tr(
    template: String,
    vararg args: Pair<String, Any>,
): String = args.fold(labels[template] ?: template) { text, (name, value) -> text.replace("{$name}", value.toString()) }

typealias ActionId = Int

@Immutable
@Serializable
data class Answer(
    val frame: Frame,
    val externals: List<External> = emptyList(),
)

@Immutable
@Serializable
data class Frame(
    val revision: Long,
    val labels: Map<String, String> = emptyMap(),
    val layout: Layout,
    @SerialName("top_bar") val topBar: TopBar,
    val drawer: Drawer? = null,
    val list: ThreadList? = null,
    val reader: Reader? = null,
    val composer: Composer? = null,
    val settings: SettingsPage? = null,
    val setup: SetupSheet? = null,
    val bulk: Bulk? = null,
    val fab: Button? = null,
    val banner: Banner? = null,
    val snackbar: Snackbar? = null,
    val theme: FrameTheme? = null,
    val about: About? = null,
    val palette: PaletteSheet? = null,
    val result: ResultView? = null,
    val link: LinkSheet? = null,
    val preview: Preview? = null,
    /** TCH-4: a list of actions on one thing (a folder's, after a long press in the drawer), as a bottom sheet. */
    val menu: ActionSheet? = null,
    val back: Boolean,
    /** FLOW-7: when to send `tick`, in ms (at least 50), or null; each frame replaces the last one's wait. */
    @SerialName("next_tick_ms") val nextTickMs: Long? = null,
)

@Serializable
enum class WindowClass {
    @SerialName("compact")
    Compact,

    @SerialName("medium")
    Medium,

    @SerialName("expanded")
    Expanded,
}

@Serializable
enum class PaneKind {
    @SerialName("drawer")
    Drawer,

    @SerialName("list")
    List,

    @SerialName("reader")
    Reader,

    @SerialName("composer")
    Composer,

    @SerialName("settings")
    Settings,
}

@Immutable
@Serializable
data class Layout(
    @SerialName("class") val windowClass: WindowClass,
    val panes: List<PaneKind>,
    /** A pane drawn as a page over the panes and the top bar, from the right (MISC-18). */
    val page: PaneKind? = null,
)

@Immutable
@Serializable
data class Button(
    val icon: String? = null,
    val label: String,
    val action: ActionId,
)

@Immutable
@Serializable
data class TopBar(
    val title: String,
    val subtitle: String? = null,
    val navigation: Button? = null,
    val actions: List<Button>,
    /** What does not fit as an icon: a ⋯ menu of text labels (TCH-2). */
    val overflow: List<Button>,
)

@Immutable
@Serializable
data class Drawer(
    val modal: Boolean,
    val rail: Boolean,
    val style: Button? = null,
    @SerialName("all_inboxes") val allInboxes: DrawerItem? = null,
    val accounts: List<DrawerAccount>,
    val footer: List<DrawerItem>,
)

@Immutable
@Serializable
data class DrawerAccount(
    val name: String,
    val email: String,
    val tag: Int? = null,
    val fold: Fold? = null,
    val mailboxes: List<DrawerItem>,
)

@Immutable
@Serializable
data class Fold(
    val collapsed: Boolean,
    val action: ActionId,
    val a11y: String,
)

@Immutable
@Serializable
data class DrawerItem(
    val label: String,
    val depth: Int = 0,
    val fold: Fold? = null,
    val icon: String,
    val unread: Int,
    val selected: Boolean,
    val action: ActionId,
    /** TCH-4: opens the folder's actions; only on a real mailbox. */
    @SerialName("long_press") val longPress: ActionId? = null,
    val a11y: String,
)

/** A list of actions on one thing (TCH-4): its name as plain text, the actions in order, and its dismissal. */
@Immutable
@Serializable
data class ActionSheet(
    val title: String,
    val items: List<Button>,
    val close: Button,
)

@Serializable
enum class Density {
    @SerialName("cozy")
    Cozy,

    @SerialName("compact")
    Compact,

    @SerialName("preview")
    Preview,
}

@Immutable
@Serializable
data class ThreadList(
    val title: String,
    val total: Int,
    val offset: Int,
    val density: Density,
    val checked: Int,
    val refreshing: Boolean,
    val rows: List<Row>,
    val server: String? = null,
    val empty: String? = null,
    @SerialName("empty_action") val emptyAction: ActionId? = null,
)

@Immutable
@Serializable
data class Row(
    val thread: String,
    val action: ActionId,
    @SerialName("long_press") val longPress: ActionId,
    @SerialName("swipe_start") val swipeStart: ActionId,
    @SerialName("swipe_end") val swipeEnd: ActionId,
    val sender: String,
    val subject: String,
    val snippet: String,
    val date: String,
    val unread: Boolean,
    val starred: Boolean,
    val pinned: Boolean = false,
    val attachments: Boolean,
    val messages: Int,
    val tag: Int? = null,
    val selected: Boolean,
    val checked: Boolean,
    val marks: RowMarks? = null,
    val a11y: String,
)

/** A piece of text cut where the search words are. */
@Immutable
@Serializable
data class Piece(
    val text: String,
    val hit: Boolean = false,
)

@Immutable
@Serializable
data class RowMarks(
    val subject: List<Piece>,
    val snippet: List<Piece>,
)

@Immutable
@Serializable
data class Bulk(
    val title: String,
    val actions: List<Button>,
    /** What does not fit as an icon: a ⋯ menu of text labels (TCH-2). */
    val overflow: List<Button>,
    val close: Button,
)

@Immutable
@Serializable
data class Reader(
    val thread: String,
    val subject: String,
    val close: Button,
    val maximize: Button? = null,
    val actions: List<Button>,
    /** What does not fit as an icon: a ⋯ menu of text labels (TCH-2). */
    val overflow: List<Button>,
    val previous: Neighbour? = null,
    val next: Neighbour? = null,
    /** A short pull past the top: syncs and reads the bodies again (MISC-57). */
    val refresh: Button,
    val refreshing: Boolean = false,
    val position: String? = null,
    val messages: List<ReaderMessage>,
)

/** A conversation beside the open one in the list, and its peek (MISC-18). */
@Immutable
@Serializable
data class Neighbour(
    val open: Button,
    val sender: String,
    val subject: String,
    val date: String,
)

@Immutable
@Serializable
data class ReaderMessage(
    val message: String,
    val from: String,
    val to: String,
    val date: String,
    val expanded: Boolean,
    val toggle: ActionId,
    val snippet: String,
    // FLOW-15: the key of the body's blocks; `body` comes only in the first frame that names it
    // (`HeldBodies` fills it in for the others).
    @SerialName("body_key") val bodyKey: String? = null,
    val body: List<DocBlock>? = null,
    val status: String? = null,
    // FLOW-16: expanded with its body not drawn: a placeholder of one fixed height holds `status`.
    val placeholder: Boolean = false,
    val attachments: List<Attachment>,
    @SerialName("save_all") val saveAll: Button? = null,
    val images: ImagesBar? = null,
    val links: List<Button>,
    // MISC-44: this message's own actions (reply, forward, read, star, trash; a draft's edit, discard).
    val actions: List<Button> = emptyList(),
)

@Immutable
@Serializable
data class ImagesBar(
    val shown: Boolean,
    val text: String,
    val toggle: Button,
)

/** A picture carried in the message: `blob`'s `inline` request. */
@Immutable
@Serializable
data class InlineImage(
    val blob: String,
    val cid: String,
)

@Serializable
enum class PreviewKind {
    @SerialName("image")
    Image,

    @SerialName("text")
    Text,

    @SerialName("pdf")
    Pdf,

    @SerialName("none")
    None,
}

/** A received attachment shown in the app; other apps get it only through Save. */
@Immutable
@Serializable
data class Preview(
    val name: String,
    val detail: String,
    val kind: PreviewKind,
    val blob: String,
    val part: Int,
    val note: String? = null,
    val failed: String? = null,
    val save: Button,
    val close: Button,
)

/** A block of a message body (`app_mobile::frame::DocBlock`), by its `type`. */
@Immutable
@Serializable
sealed interface DocBlock {
    @Immutable
    @Serializable
    @SerialName("paragraph")
    data class Paragraph(
        val spans: List<DocSpan>,
    ) : DocBlock

    @Immutable
    @Serializable
    @SerialName("heading")
    data class Heading(
        val level: Int,
        val spans: List<DocSpan>,
    ) : DocBlock

    @Immutable
    @Serializable
    @SerialName("list")
    data class Items(
        val ordered: Boolean,
        val start: Int,
        val items: List<List<DocBlock>>,
    ) : DocBlock

    @Immutable
    @Serializable
    @SerialName("quote")
    data class Quote(
        val blocks: List<DocBlock>,
    ) : DocBlock

    @Immutable
    @Serializable
    @SerialName("preformatted")
    data class Preformatted(
        val lines: List<String>,
    ) : DocBlock

    @Immutable
    @Serializable
    @SerialName("table")
    data class Table(
        val rows: List<List<DocCell>>,
    ) : DocBlock

    @Serializable
    @SerialName("rule")
    data object Rule : DocBlock

    @Immutable
    @Serializable
    @SerialName("fold")
    data class Fold(
        val label: String,
        val expanded: Boolean,
        val toggle: ActionId,
        val blocks: List<DocBlock>,
    ) : DocBlock
}

@Immutable
@Serializable
data class DocCell(
    val header: Boolean = false,
    val spans: List<DocSpan>,
)

@Immutable
@Serializable
data class DocSpan(
    val text: String,
    val bold: Boolean = false,
    val italic: Boolean = false,
    val code: Boolean = false,
    val strike: Boolean = false,
    val hit: Boolean = false,
    val link: ActionId? = null,
    val image: InlineImage? = null,
    /** A link's marker (MISC-28): its number in *Links*, drawn raised; the span has no text. */
    val note: Int? = null,
)

/** A tapped link's full target, before it opens. */
@Immutable
@Serializable
data class LinkSheet(
    val url: String,
    val open: Button,
    val copy: Button,
    val close: Button,
)

@Immutable
@Serializable
data class Attachment(
    val part: Int,
    val name: String,
    val mime: String,
    val size: String,
    val open: ActionId,
    val save: ActionId,
)

@Immutable
@Serializable
data class SettingsPage(
    val section: String,
    val tabs: List<Choice>,
    val sections: List<SettingsEntry>,
    val groups: List<SettingsGroup>,
    /** Under *Appearance*: sample list rows in the chosen density (MISC-25). */
    val preview: ListPreview? = null,
)

/** Sample rows of the message list (MISC-25): no one's mail, drawn as the list draws its rows. */
@Immutable
@Serializable
data class ListPreview(
    val title: String,
    val density: Density,
    val rows: List<Row>,
)

@Immutable
@Serializable
data class SettingsEntry(
    val icon: String,
    val label: String,
    val hint: String? = null,
    val folded: Boolean,
    val action: ActionId,
)

@Immutable
@Serializable
data class SettingsGroup(
    val title: String,
    val hint: String? = null,
    val rows: List<SettingRow>,
)

@Immutable
@Serializable
data class SettingRow(
    val label: String,
    val value: String,
    val hint: String? = null,
    val choices: List<Choice>,
    val actions: List<Button>,
)

/** The kind of a setup field (`app_mobile::frame::InputKind`): keyboard and autofill. */
@Serializable
enum class InputKind {
    @SerialName("email")
    Email,

    @SerialName("name")
    Name,

    @SerialName("server")
    Server,

    @SerialName("password")
    Password,

    @SerialName("code")
    Code,

    @SerialName("multiline")
    Multiline,
}

@Immutable
@Serializable
data class SetupField(
    val field: Field,
    val label: String,
    val hint: String,
    val input: InputKind,
    val value: TextValue,
)

@Immutable
@Serializable
data class PresetChoice(
    val label: String,
    val hint: String,
    val selected: Boolean,
    val action: ActionId,
)

@Immutable
@Serializable
data class SetupSheet(
    val title: String,
    val step: String,
    val presets: List<PresetChoice>,
    val fields: List<SetupField>,
    val note: String? = null,
    val error: String? = null,
    /** A caution above the fields: a pairing that a `dail://pair` link opened (SRV-QR2). */
    val warning: String? = null,
    val fingerprints: List<Fingerprint> = emptyList(),
    val busy: Boolean,
    val actions: List<Button>,
    val back: Button,
)

/** A certificate fingerprint to compare: its label and its lines of grouped hex digits. */
@Immutable
@Serializable
data class Fingerprint(
    val label: String,
    val lines: List<String>,
)

@Immutable
@Serializable
data class TextValue(
    val text: String,
    val version: Long,
)

@Immutable
@Serializable
data class Chip(
    val label: String,
    val remove: ActionId,
)

@Immutable
@Serializable
data class Recipients(
    val field: Field,
    val label: String,
    val chips: List<Chip>,
    val input: TextValue,
    val suggestions: List<Button>,
)

@Immutable
@Serializable
data class Choice(
    val label: String,
    val selected: Boolean,
    val action: ActionId,
)

@Immutable
@Serializable
data class QuoteFold(
    val label: String,
    val header: List<String>,
    val expanded: Boolean,
    val toggle: ActionId,
)

@Immutable
@Serializable
data class Composer(
    val draft: String,
    val title: String,
    val status: String,
    val editable: Boolean,
    val from: String,
    @SerialName("from_choices") val fromChoices: List<Choice>,
    val recipients: List<Recipients>,
    val subject: TextValue,
    val body: TextValue,
    val quote: QuoteFold? = null,
    val attachments: List<OutgoingFile>,
    val problems: List<String>,
    val actions: List<Button>,
)

@Immutable
@Serializable
data class OutgoingFile(
    val name: String,
    val detail: String,
    val failed: Boolean,
    val remove: ActionId? = null,
)

@Immutable
@Serializable
data class Banner(
    val text: String,
    val hint: String? = null,
    val action: Button? = null,
    val dismiss: Button? = null,
    val info: Boolean = false,
)

@Immutable
@Serializable
data class Snackbar(
    val text: String,
    val action: Button? = null,
)

/** What only the host can do (`app_mobile::External`). */
@Immutable
@Serializable
data class External(
    val external: String,
    val args: ExternalArgs? = null,
)

/** The arguments of an [External]; each external fills the ones it has. */
@Immutable
@Serializable
data class ExternalArgs(
    val draft: String? = null,
    val uris: List<String> = emptyList(),
    val url: String? = null,
    val text: String? = null,
    val blob: String? = null,
    val files: List<SaveFile> = emptyList(),
    val sync: Int? = null,
    @SerialName("interval_mins") val intervalMins: Int? = null,
    val screen: String? = null,
)

/** One attachment to save; the name was made safe by the host. */
@Immutable
@Serializable
data class SaveFile(
    val part: Int,
    val name: String,
    val mime: String,
)

/** `app_theme`'s tokens (`app_mobile::theme`): colour roles as `#RRGGBBAA`, styles in sp. */
@Immutable
@Serializable
data class FrameTheme(
    val id: String,
    val name: String,
    val dark: Boolean,
    val content: Map<String, String>,
    val chrome: Map<String, String>,
    val tags: List<String>,
    @SerialName("type_scale") val typeScale: Map<String, TextStyleToken>,
    val metrics: JsonObject,
    val icons: Map<String, String>,
)

@Immutable
@Serializable
data class TextStyleToken(
    val face: String,
    val size: Float,
    @SerialName("line_height") val lineHeight: Float,
    val weight: Int,
    val tracking: Float,
)

@Immutable
@Serializable
data class About(
    val title: String,
    val text: String,
    val pages: List<AboutPage>,
    val privacy: AboutLink,
    /** The open page: drawn instead of the list. */
    val page: Licence? = null,
)

/** A row of the About screen: tapping it opens the work's licence page. */
@Immutable
@Serializable
data class AboutPage(
    val label: String,
    val action: ActionId,
)

/** A link on the About screen (STORE-19): the privacy policy. */
@Immutable
@Serializable
data class AboutLink(
    val label: String,
    val url: String,
)

@Immutable
@Serializable
data class Licence(
    val name: String,
    val text: String,
)

@Immutable
@Serializable
data class PaletteSheet(
    val prompt: String? = null,
    val hint: String,
    val query: TextValue,
    val sections: List<PaletteSection>,
    val close: Button,
)

@Immutable
@Serializable
data class PaletteSection(
    val title: String,
    val rows: List<PaletteRow>,
)

@Immutable
@Serializable
data class PaletteRow(
    val title: String,
    val detail: String,
    val keys: String? = null,
    val action: ActionId,
)

/**
 * A query's result, read-only: a view (`sections`), or its raw JSON (`lines`) after *Raw data*
 * (MISC-22). Email content in it is untrusted data.
 */
@Immutable
@Serializable
data class ResultView(
    val title: String,
    val note: String,
    val sections: List<ResultSection> = emptyList(),
    val lines: List<String> = emptyList(),
    val raw: Button,
    val close: Button,
)

@Immutable
@Serializable
data class ResultSection(
    val title: String? = null,
    val fields: List<ResultField> = emptyList(),
    val rows: List<ResultRow> = emptyList(),
)

@Immutable
@Serializable
data class ResultField(
    val label: String,
    val value: String,
)

/** A result's row; a tap on one with an `action` opens its thread or mailbox. */
@Immutable
@Serializable
data class ResultRow(
    val title: String,
    val detail: String? = null,
    val meta: String? = null,
    val marks: List<String> = emptyList(),
    val action: Int? = null,
)
