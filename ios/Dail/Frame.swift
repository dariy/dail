import Foundation

// The screen models of `app_mobile::frame`, by hand, as Kotlin's `ui/Frame.kt`. `DailTests` decodes
// every contract fixture and checks that nothing in it was dropped, so a change in Rust that Swift
// does not follow fails CI. Snake-case keys are spelled out in `CodingKeys`: a key strategy would
// also rename the keys of the theme's maps.

typealias ActionId = Int

/// Any JSON value: what Swift passes back verbatim (notification acts) or never reads.
enum JSON: Codable, Equatable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([JSON])
    case object([String: JSON])

    init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer()
        if value.decodeNil() {
            self = .null
        } else if let bool = try? value.decode(Bool.self) {
            self = .bool(bool)
        } else if let number = try? value.decode(Double.self) {
            self = .number(number)
        } else if let string = try? value.decode(String.self) {
            self = .string(string)
        } else if let array = try? value.decode([JSON].self) {
            self = .array(array)
        } else {
            self = .object(try value.decode([String: JSON].self))
        }
    }

    func encode(to encoder: Encoder) throws {
        var value = encoder.singleValueContainer()
        switch self {
        case .null: try value.encodeNil()
        case let .bool(bool): try value.encode(bool)
        case let .number(number): try value.encode(number)
        case let .string(string): try value.encode(string)
        case let .array(array): try value.encode(array)
        case let .object(object): try value.encode(object)
        }
    }

    /// The value as compact JSON text.
    var text: String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return (try? encoder.encode(self)).map { String(decoding: $0, as: UTF8.self) } ?? "null"
    }
}

/// What `event` and `frame` answer.
struct Answer: Codable {
    let frame: Frame
    let externals: [External]?
}

/// The latest frame's texts for what Swift composes itself: English template to the language.
var frameLabels: [String: String] = [:]

/// The text of an English `template`, placeholders filled from `args`.
func tr(_ template: String, _ args: [String: String] = [:]) -> String {
    args.reduce(frameLabels[template] ?? template) { $0.replacingOccurrences(of: "{\($1.key)}", with: $1.value) }
}

struct Frame: Codable {
    let revision: Int64
    let labels: [String: String]?
    let layout: FrameLayout
    let topBar: TopBar
    let drawer: Drawer?
    let list: ThreadList?
    /// `var`: `HeldBodies` fills in the bodies a frame names only (FLOW-15).
    var reader: Reader?
    let composer: Composer?
    let settings: SettingsPage?
    let setup: SetupSheet?
    let bulk: Bulk?
    let fab: ActionButton?
    let banner: Banner?
    let snackbar: Snackbar?
    let theme: FrameTheme?
    let about: About?
    let palette: PaletteSheet?
    let result: ResultView?
    let link: LinkSheet?
    let preview: AttachmentPreview?
    /// TCH-4: a list of actions on one thing (a folder's, after a long press in the drawer); drawn by IOS-6.
    let menu: MenuSheet?
    let back: Bool
    /// FLOW-7: when to send `tick`, in ms (at least 50), or nil; each frame replaces the last one's wait.
    let nextTickMs: Int?

    enum CodingKeys: String, CodingKey {
        case revision, labels, layout, drawer, list, reader, composer, settings, setup, bulk, fab, banner, snackbar
        case theme, about, palette, result, link, preview, menu, back
        case topBar = "top_bar"
        case nextTickMs = "next_tick_ms"
    }
}

enum WindowClass: String, Codable { case compact, medium, expanded }

enum PaneKind: String, Codable { case drawer, list, reader, composer, settings }

struct FrameLayout: Codable {
    let windowClass: WindowClass
    let panes: [PaneKind]
    /// A pane drawn as a page over the panes and the top bar, from the right (MISC-18).
    let page: PaneKind?

    enum CodingKeys: String, CodingKey {
        case panes, page
        case windowClass = "class"
    }
}

struct ActionButton: Codable, Equatable {
    let icon: String?
    let label: String
    let action: ActionId
}

struct TopBar: Codable {
    let title: String
    let subtitle: String?
    let navigation: ActionButton?
    let actions: [ActionButton]
    /// TCH-2: what does not fit as an icon, a ⋯ menu of text labels (drawn by IOS-6).
    let overflow: [ActionButton]
}

struct Drawer: Codable {
    let modal: Bool
    let rail: Bool
    let style: ActionButton?
    let allInboxes: DrawerItem?
    let accounts: [DrawerAccount]
    let footer: [DrawerItem]

    enum CodingKeys: String, CodingKey {
        case modal, rail, style, accounts, footer
        case allInboxes = "all_inboxes"
    }
}

struct DrawerAccount: Codable {
    let name: String
    let email: String
    let tag: Int?
    let fold: Fold?
    let mailboxes: [DrawerItem]
}

struct Fold: Codable {
    let collapsed: Bool
    let action: ActionId
    let a11y: String
}

struct DrawerItem: Codable {
    let label: String
    let depth: Int
    let fold: Fold?
    let icon: String
    let unread: Int
    let selected: Bool
    let action: ActionId
    /// TCH-4: opens the folder's actions (`Frame.menu`); only on a real mailbox.
    let longPress: ActionId?
    let a11y: String

    enum CodingKeys: String, CodingKey {
        case label, depth, fold, icon, unread, selected, action, a11y
        case longPress = "long_press"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        label = try c.decode(String.self, forKey: .label)
        // Absent at the top level of the folder tree (MISC-10).
        depth = try c.decodeIfPresent(Int.self, forKey: .depth) ?? 0
        fold = try c.decodeIfPresent(Fold.self, forKey: .fold)
        icon = try c.decode(String.self, forKey: .icon)
        unread = try c.decode(Int.self, forKey: .unread)
        selected = try c.decode(Bool.self, forKey: .selected)
        action = try c.decode(ActionId.self, forKey: .action)
        longPress = try c.decodeIfPresent(ActionId.self, forKey: .longPress)
        a11y = try c.decode(String.self, forKey: .a11y)
    }
}

enum Density: String, Codable { case cozy, compact, preview }

struct ThreadList: Codable {
    let title: String
    let total: Int
    let offset: Int
    let density: Density
    let checked: Int
    let refreshing: Bool
    let rows: [Row]
    let server: String?
    let empty: String?
    /// A tap on the empty list opens the mailboxes (no mailbox open yet).
    let emptyAction: ActionId?

    enum CodingKeys: String, CodingKey {
        case title, total, offset, density, checked, refreshing, rows, server, empty
        case emptyAction = "empty_action"
    }
}

struct Row: Codable {
    let thread: String
    let action: ActionId
    let longPress: ActionId
    let swipeStart: ActionId
    let swipeEnd: ActionId
    let sender: String
    let subject: String
    let snippet: String
    let date: String
    let unread: Bool
    let starred: Bool
    /// Pinned to the top (MISC-4); absent when not.
    let pinned: Bool?
    let attachments: Bool
    let messages: Int
    let tag: Int?
    let selected: Bool
    let checked: Bool
    let marks: RowMarks?
    let a11y: String

    enum CodingKeys: String, CodingKey {
        case thread, action, sender, subject, snippet, date, unread, starred, pinned, attachments, messages, tag
        case selected, checked, marks, a11y
        case longPress = "long_press"
        case swipeStart = "swipe_start"
        case swipeEnd = "swipe_end"
    }
}

/// A piece of text cut where the search words are.
struct Piece: Codable {
    let text: String
    let hit: Bool?
}

struct RowMarks: Codable {
    let subject: [Piece]
    let snippet: [Piece]
}

struct Bulk: Codable {
    let title: String
    let actions: [ActionButton]
    /// TCH-2: what does not fit as an icon, a ⋯ menu of text labels (drawn by IOS-6).
    let overflow: [ActionButton]
    let close: ActionButton
}

struct Reader: Codable {
    let thread: String
    let subject: String
    let close: ActionButton
    let maximize: ActionButton?
    let actions: [ActionButton]
    /// TCH-2: what does not fit as an icon, a ⋯ menu of text labels (drawn by IOS-6).
    let overflow: [ActionButton]
    let previous: Neighbour?
    let next: Neighbour?
    /// MISC-57: a short pull past the top syncs and reads the bodies again.
    let refresh: ActionButton
    let refreshing: Bool
    let position: String?
    var messages: [ReaderMessage]
}

/// A conversation beside the open one in the list, and its peek (MISC-18).
struct Neighbour: Codable {
    let open: ActionButton
    let sender: String
    let subject: String
    let date: String
}

struct ReaderMessage: Codable, Equatable {
    let message: String
    let from: String
    let to: String
    let date: String
    let expanded: Bool
    let toggle: ActionId
    let snippet: String
    /// FLOW-15: the key of the body's blocks; `body` comes only in the first frame that names it
    /// (`HeldBodies` fills it in for the others).
    let bodyKey: String?
    var body: [DocBlock]?
    let status: String?
    /// FLOW-16: expanded with its body not drawn: a placeholder of one fixed height holds
    /// `status` (absent means false).
    let placeholder: Bool?
    let attachments: [Attachment]
    let saveAll: ActionButton?
    let images: ImagesBar?
    let links: [ActionButton]
    /// MISC-44: this message's own actions (decoded; the iOS reader does not draw them yet).
    let actions: [ActionButton]

    enum CodingKeys: String, CodingKey {
        case message, from, to, date, expanded, toggle, snippet, body, status, placeholder, attachments, images, links,
            actions
        case saveAll = "save_all"
        case bodyKey = "body_key"
    }
}

struct ImagesBar: Codable, Equatable {
    let shown: Bool
    let text: String
    let toggle: ActionButton
}

/// A picture carried in the message: `blob`'s `inline` request.
struct InlineImage: Codable, Equatable {
    let blob: String
    let cid: String
}

enum PreviewKind: String, Codable { case image, text, pdf, none }

/// A received attachment shown in the app; other apps get it only through Save.
struct AttachmentPreview: Codable {
    let name: String
    let detail: String
    let kind: PreviewKind
    let blob: String
    let part: Int
    let note: String?
    let failed: String?
    let save: ActionButton
    let close: ActionButton
}

/// A block of a message body (`app_mobile::frame::DocBlock`), by its `type`.
indirect enum DocBlock: Codable, Equatable {
    case paragraph(spans: [DocSpan])
    case heading(level: Int, spans: [DocSpan])
    case list(ordered: Bool, start: Int, items: [[DocBlock]])
    case quote(blocks: [DocBlock])
    case preformatted(lines: [String])
    case table(rows: [[DocCell]])
    case rule
    case fold(label: String, expanded: Bool, toggle: ActionId, blocks: [DocBlock])

    enum CodingKeys: String, CodingKey {
        case type, spans, level, ordered, start, items, blocks, lines, rows, label, expanded, toggle
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "paragraph":
            self = .paragraph(spans: try c.decode([DocSpan].self, forKey: .spans))
        case "heading":
            self = .heading(
                level: try c.decode(Int.self, forKey: .level), spans: try c.decode([DocSpan].self, forKey: .spans))
        case "list":
            self = .list(
                ordered: try c.decode(Bool.self, forKey: .ordered),
                start: try c.decode(Int.self, forKey: .start),
                items: try c.decode([[DocBlock]].self, forKey: .items))
        case "quote":
            self = .quote(blocks: try c.decode([DocBlock].self, forKey: .blocks))
        case "preformatted":
            self = .preformatted(lines: try c.decode([String].self, forKey: .lines))
        case "table":
            self = .table(rows: try c.decode([[DocCell]].self, forKey: .rows))
        case "rule":
            self = .rule
        case "fold":
            self = .fold(
                label: try c.decode(String.self, forKey: .label),
                expanded: try c.decode(Bool.self, forKey: .expanded),
                toggle: try c.decode(ActionId.self, forKey: .toggle),
                blocks: try c.decode([DocBlock].self, forKey: .blocks))
        case let other:
            throw DecodingError.dataCorruptedError(
                forKey: .type, in: c, debugDescription: "unknown block type \(other)")
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case let .paragraph(spans):
            try c.encode("paragraph", forKey: .type)
            try c.encode(spans, forKey: .spans)
        case let .heading(level, spans):
            try c.encode("heading", forKey: .type)
            try c.encode(level, forKey: .level)
            try c.encode(spans, forKey: .spans)
        case let .list(ordered, start, items):
            try c.encode("list", forKey: .type)
            try c.encode(ordered, forKey: .ordered)
            try c.encode(start, forKey: .start)
            try c.encode(items, forKey: .items)
        case let .quote(blocks):
            try c.encode("quote", forKey: .type)
            try c.encode(blocks, forKey: .blocks)
        case let .preformatted(lines):
            try c.encode("preformatted", forKey: .type)
            try c.encode(lines, forKey: .lines)
        case let .table(rows):
            try c.encode("table", forKey: .type)
            try c.encode(rows, forKey: .rows)
        case .rule:
            try c.encode("rule", forKey: .type)
        case let .fold(label, expanded, toggle, blocks):
            try c.encode("fold", forKey: .type)
            try c.encode(label, forKey: .label)
            try c.encode(expanded, forKey: .expanded)
            try c.encode(toggle, forKey: .toggle)
            try c.encode(blocks, forKey: .blocks)
        }
    }
}

struct DocCell: Codable, Equatable {
    let header: Bool?
    let spans: [DocSpan]
}

struct DocSpan: Codable, Equatable {
    let text: String
    let bold: Bool?
    let italic: Bool?
    let code: Bool?
    let strike: Bool?
    let hit: Bool?
    let link: ActionId?
    let image: InlineImage?
    /// A link's marker (MISC-28): its number in *Links*, drawn raised; the span has no text.
    let note: Int?
}

/// TCH-4: a list of actions on one thing: its name (plain text), the actions in order, its dismissal.
struct MenuSheet: Codable {
    let title: String
    let items: [ActionButton]
    let close: ActionButton
}

/// A tapped link's full target, before it opens.
struct LinkSheet: Codable {
    let url: String
    let open: ActionButton
    let copy: ActionButton
    let close: ActionButton
}

struct Attachment: Codable, Equatable {
    let part: Int
    let name: String
    let mime: String
    let size: String
    let open: ActionId
    let save: ActionId
}

struct SettingsPage: Codable {
    let section: String
    let tabs: [Choice]
    let sections: [SettingsEntry]
    let groups: [SettingsGroup]
    /// Under *Appearance*: sample list rows in the chosen density (MISC-25).
    let preview: ListPreview?
}

/// Sample rows of the message list (`app_mobile::frame::ListPreview`, MISC-25): no one's mail.
struct ListPreview: Codable {
    let title: String
    let density: Density
    let rows: [Row]
}

/// An entry of the settings root (`app_mobile::frame::SettingsEntry`, TCH-6).
struct SettingsEntry: Codable {
    let icon: String
    let label: String
    let hint: String?
    let folded: Bool
    let action: ActionId
}

struct SettingsGroup: Codable {
    let title: String
    let hint: String?
    let rows: [SettingRow]
}

struct SettingRow: Codable {
    let label: String
    let value: String
    let hint: String?
    let choices: [Choice]
    let actions: [ActionButton]
}

/// A text field of the composer, the palette or the account setup (`app_mobile::Field`).
enum Field: String, Codable {
    case to, cc, bcc, subject, body, query, email, name, imap, smtp, password, server, code, signature
}

/// The kind of a setup field (`app_mobile::frame::InputKind`): keyboard and autofill.
enum InputKind: String, Codable { case email, name, server, password, code, multiline }

struct SetupField: Codable {
    let field: Field
    let label: String
    let hint: String
    let input: InputKind
    let value: TextValue
}

struct PresetChoice: Codable {
    let label: String
    let hint: String
    let selected: Bool
    let action: ActionId
}

struct SetupSheet: Codable {
    let title: String
    let step: String
    let presets: [PresetChoice]
    let fields: [SetupField]
    let note: String?
    let error: String?
    /// A caution above the fields: a pairing that a `dail://pair` link opened (SRV-QR2).
    let warning: String?
    /// Fingerprints to compare (*Connect to a dail server*); absent elsewhere.
    let fingerprints: [Fingerprint]?
    let busy: Bool
    let actions: [ActionButton]
    let back: ActionButton
}

/// A certificate fingerprint to compare: its label and its lines of grouped hex digits.
struct Fingerprint: Codable {
    let label: String
    let lines: [String]
}

struct TextValue: Codable {
    let text: String
    let version: Int64
}

struct Chip: Codable {
    let label: String
    let remove: ActionId
}

struct Recipients: Codable {
    let field: Field
    let label: String
    let chips: [Chip]
    let input: TextValue
    let suggestions: [ActionButton]
}

struct Choice: Codable {
    let label: String
    let selected: Bool
    let action: ActionId
}

struct QuoteFold: Codable {
    let label: String
    let header: [String]
    let expanded: Bool
    let toggle: ActionId
}

struct Composer: Codable {
    let draft: String
    let title: String
    let status: String
    let editable: Bool
    let from: String
    let fromChoices: [Choice]
    let recipients: [Recipients]
    let subject: TextValue
    let body: TextValue
    let quote: QuoteFold?
    let attachments: [OutgoingFile]
    let problems: [String]
    let actions: [ActionButton]

    enum CodingKeys: String, CodingKey {
        case draft, title, status, editable, from, recipients, subject, body, quote, attachments, problems, actions
        case fromChoices = "from_choices"
    }
}

struct OutgoingFile: Codable {
    let name: String
    let detail: String
    let failed: Bool
    let remove: ActionId?
}

struct Banner: Codable {
    let text: String
    let hint: String?
    let action: ActionButton?
    let dismiss: ActionButton?
    let info: Bool?
}

struct Snackbar: Codable {
    let text: String
    let action: ActionButton?
}

/// What only the host can do (`app_mobile::External`).
struct External: Codable {
    let external: String
    let args: ExternalArgs?
}

/// The arguments of an `External`; each external fills the ones it has.
struct ExternalArgs: Codable {
    let draft: String?
    let uris: [String]?
    let url: String?
    let text: String?
    let blob: String?
    let files: [SaveFile]?
    let sync: Int?
    let intervalMins: Int?
    let screen: String?

    enum CodingKeys: String, CodingKey {
        case draft, uris, url, text, blob, files, sync, screen
        case intervalMins = "interval_mins"
    }
}

/// One attachment to save; the name was made safe by the host.
struct SaveFile: Codable {
    let part: Int
    let name: String
    let mime: String
}

/// `app_theme`'s tokens (`app_mobile::theme`): colour roles as `#RRGGBBAA`, styles in points.
struct FrameTheme: Codable {
    let id: String
    let name: String
    let dark: Bool
    let content: [String: String]
    let chrome: [String: String]
    let tags: [String]
    let typeScale: [String: TextStyleToken]
    let metrics: [String: JSON]
    let icons: [String: String]

    enum CodingKeys: String, CodingKey {
        case id, name, dark, content, chrome, tags, metrics, icons
        case typeScale = "type_scale"
    }
}

struct TextStyleToken: Codable {
    let face: String
    let size: Double
    let lineHeight: Double
    let weight: Int
    let tracking: Double

    enum CodingKeys: String, CodingKey {
        case face, size, weight, tracking
        case lineHeight = "line_height"
    }
}

struct About: Codable {
    let title: String
    let text: String
    let pages: [AboutPage]
    /// The privacy policy (STORE-19).
    let privacy: AboutLink
    /// The open page: drawn instead of the list.
    let page: Licence?
}

struct AboutPage: Codable {
    let label: String
    let action: ActionId
}

struct AboutLink: Codable {
    let label: String
    let url: String
}

struct Licence: Codable {
    let name: String
    let text: String
}

struct PaletteSheet: Codable {
    let prompt: String?
    let hint: String
    let query: TextValue
    let sections: [PaletteSection]
    let close: ActionButton
}

struct PaletteSection: Codable {
    let title: String
    let rows: [PaletteRow]
}

struct PaletteRow: Codable {
    let title: String
    let detail: String
    let keys: String?
    let action: ActionId
}

/// A query's result, read-only: a view (`sections`), or its raw JSON (`lines`) after *Raw data*
/// (MISC-22). Email content in it is untrusted data.
struct ResultView: Codable {
    let title: String
    let note: String
    let sections: [ResultSection]?
    let lines: [String]?
    let raw: ActionButton
    let close: ActionButton
}

struct ResultSection: Codable {
    let title: String?
    let fields: [ResultField]?
    let rows: [ResultRow]?
}

struct ResultField: Codable {
    let label: String
    let value: String
}

/// A result's row; a tap on one with an `action` opens its thread or mailbox.
struct ResultRow: Codable {
    let title: String
    let detail: String?
    let meta: String?
    let marks: [String]?
    let action: ActionId?
}

/// A notification Rust decided on (`app_mobile::Notification`); `open` and the acts go back verbatim.
struct Note: Codable {
    let tag: String
    let channel: String
    let title: String
    let body: String
    let publicTitle: String
    let open: JSON?
    let actions: [NoteAction]?
    let group: String?
    let summary: Bool?

    enum CodingKeys: String, CodingKey {
        case tag, channel, title, body, open, actions, group, summary
        case publicTitle = "public_title"
    }
}

struct NoteAction: Codable {
    let label: String
    let act: JSON
}
