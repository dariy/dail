import AVFoundation
import Foundation
import UIKit
import UniformTypeIdentifiers

/// What the app shows: opening, a frame, or why the session could not open.
enum Screen {
    case opening
    case ready(Frame, FrameTheme?)
    case failed(String)
}

/// The session as Swift sees it, as Kotlin's `Host.kt`: every `open`, `event` and `frame` call
/// runs on one serial queue, "dail-ui", and the frames they return are published on the main
/// actor for SwiftUI to draw. `FramePump` keeps one frame job queued at most and lets events go
/// first; only the newest screen is posted to main. Each frame arms the one `tick` it asks for
/// (`next_tick_ms`, FLOW-7). Swift decides nothing: it sends what the user did.
final class Host: ObservableObject {
    @Published private(set) var screen: Screen = .opening
    /// The QR code scanner is on screen (SRV-QR3): `RootView` covers the frame with it.
    @Published var scanning = false
    private let ui: DispatchQueue
    private let pump: FramePump
    /// The screens for main, newest only.
    private var screens: Newest<Screen>!
    /// Written on `ui` only; `blob` and `attach` read it from their own threads.
    private let opened = Locked<Int32>(0)
    private var handle: Int32 {
        get { opened.get() }
        set { opened.set(newValue) }
    }
    /// Events that came before the session opened (a link that launched the app), sent once it
    /// has. Touched on `ui` only.
    private var waiting: [UiEvent] = []
    private var listener: Listener?
    /// The theme of the last frame that carried one (frames carry it only when it changes).
    private var theme: FrameTheme?
    /// The body blocks the frames carried, by key (FLOW-15). Touched on `ui` only.
    private let bodies = HeldBodies()
    /// The `tick` the newest frame armed (FLOW-7). Touched on `ui` only.
    private var tick: DispatchWorkItem?

    #if DEMO
    /// The memory backend over the `media` fixture: `basic` plus a photo and PDFs (app-ios's `demo` feature).
    static let backend: JSON = .object(["memory": .string("media")])
    #else
    static let backend: JSON = .string("live")
    #endif

    /// `blob` calls run here, one at a time, never on main or dail-ui (they block).
    private let blobs = DispatchQueue(label: "dail-blob", qos: .userInitiated)

    init() {
        let ui = DispatchQueue(label: "dail-ui", qos: .userInteractive)
        self.ui = ui
        pump = FramePump(queue: ui)
        screens = Newest(post: { DispatchQueue.main.async(execute: $0) }, deliver: { [weak self] in self?.screen = $0 })
    }

    /// A `BlobRequest`'s bytes (`Native.blob`), or nil. Blocks the caller: call it off the main
    /// thread (a `CATiledLayer`'s draw, a task).
    func blob(_ request: JSON) -> Data? {
        blobs.sync {
            let handle = self.handle
            guard handle > 0 else { return nil }
            return Native.blob(handle: handle, request: request.text)
        }
    }

    /// Opens the session on dail-ui, once, with the profile in Application Support.
    func open() {
        ui.async { [self] in
            guard handle == 0 else { return }
            let files = FileManager.default
            guard let support = try? files.url(
                for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
            else { return publish(.failed("no Application Support directory")) }
            let profile = support.appendingPathComponent("profiles/default", isDirectory: true)
            let outgoing = support.appendingPathComponent("outgoing", isDirectory: true)
            try? files.createDirectory(at: profile, withIntermediateDirectories: true)
            try? files.createDirectory(at: outgoing, withIntermediateDirectories: true)
            let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
            let config: JSON = .object([
                "profile_dir": .string(profile.path),
                "cache_dir": .string(files.temporaryDirectory.path),
                "outgoing_dir": .string(outgoing.path),
                "backend": Self.backend,
                "lang": .string(Locale.preferredLanguages.first ?? "en"),
                "version": .string(version ?? ""),
            ])
            let listener = Listener(
                onWake: { [weak self] in self?.wake() },
                onAlert: { _ in }
            )
            let answer = (try? JSONDecoder().decode(JSON.self, from: Data(Native.open(config: config.text, listener: listener).utf8))) ?? .null
            guard case let .object(fields) = answer, case let .number(opened)? = fields["handle"] else {
                return publish(.failed(Self.error(answer)))
            }
            self.listener = listener
            handle = Int32(opened)
            take(Native.frame(handle: handle))
            let queued = waiting
            waiting = []
            queued.forEach { take(Native.event(handle: handle, event: $0.json.text)) }
        }
    }

    /// Sends one event on dail-ui, before any frame job queued but not started.
    func send(_ event: UiEvent) {
        pump.event { [self] in
            guard handle > 0 else { return }
            take(Native.event(handle: handle, event: event.json.text))
        }
    }

    /// Sends one event on dail-ui, or keeps it until the session has opened (an event that must
    /// not be lost, like a `dail://pair` link that launched the app).
    func sendWhenOpen(_ event: UiEvent) {
        pump.event { [self] in
            guard handle > 0 else { return waiting.append(event) }
            take(Native.event(handle: handle, event: event.json.text))
        }
    }

    /// A new frame is ready (called on a runtime thread): one frame job is queued at most.
    private func wake() {
        pump.wake { [self] in
            guard handle > 0 else { return }
            take(Native.frame(handle: handle))
        }
    }

    private func take(_ json: String) {
        let data = Data(json.utf8)
        guard let answer = try? JSONDecoder().decode(Answer.self, from: data) else {
            let value = (try? JSONDecoder().decode(JSON.self, from: data)) ?? .string(json)
            return publish(.failed(Self.error(value)))
        }
        frameLabels = answer.frame.labels ?? [:]
        if let theme = answer.frame.theme { self.theme = theme }
        arm(answer.frame.nextTickMs)
        let taken = bodies.take(answer.frame)
        publish(.ready(taken.frame, theme))
        // A body this app does not hold (a frame was lost): the answer carries it (FLOW-15).
        if taken.missing { send(.missingBodies) }
        let externals = answer.externals ?? []
        if !externals.isEmpty {
            DispatchQueue.main.async { externals.forEach(self.perform) }
        }
    }

    /// FLOW-7: one `tick` once the frame's `next_tick_ms` has passed, when something on screen
    /// changes with the clock (a countdown, the snackbar's end, an age). Each frame cancels the
    /// wait the last one armed. On `ui`, like `take`, so a cancelled tick never runs.
    private func arm(_ ms: Int?) {
        tick?.cancel()
        tick = nil
        guard let ms else { return }
        let item = DispatchWorkItem { [weak self] in self?.send(.tick) }
        tick = item
        ui.asyncAfter(deadline: .now() + .milliseconds(ms), execute: item)
    }

    private func publish(_ screen: Screen) {
        screens.put(screen)
    }

    /// What only the host can do; the rest waits for later items (schedules).
    @MainActor
    private func perform(_ external: External) {
        switch external.external {
        case "save_files":
            if let blob = external.args?.blob, let files = external.args?.files, !files.isEmpty { save(blob: blob, files: files) }
        case "copy":
            if let text = external.args?.text { UIPasteboard.general.string = text }
        case "open_url":
            // Only after the user confirmed the link sheet, which showed the full target.
            if let url = external.args?.url.flatMap(URL.init(string:)) { UIApplication.shared.open(url) }
        case "haptic":
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
        case "pick_files":
            if let draft = external.args?.draft { pick(draft: draft) }
        case "scan_qr":
            scan()
        case "system_settings":
            if let url = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(url) }
        default:
            break
        }
    }

    /// `scan_qr`: the scanner, after the camera permission, which is asked for here and only here.
    /// Refused or restricted, or no camera (the simulator): Rust's snackbar says why.
    @MainActor
    private func scan() {
        guard AVCaptureDevice.default(for: .video) != nil else { return send(.scanFailed(.noCamera)) }
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized:
            scanning = true
        case .notDetermined:
            AVCaptureDevice.requestAccess(for: .video) { granted in
                DispatchQueue.main.async {
                    if granted { self.scanning = true } else { self.send(.scanFailed(.denied)) }
                }
            }
        default:
            send(.scanFailed(.denied))
        }
    }

    /// The scanner ended: its text, a cancel or why it could not run goes to Rust as it came.
    @MainActor
    func scanEnded(_ end: ScanEnd) {
        guard scanning else { return }
        scanning = false
        switch end {
        case let .scanned(text):
            UINotificationFeedbackGenerator().notificationOccurred(.success)
            send(.scanned(text))
        case .cancelled: send(.scanCancelled)
        case let .failed(reason): send(.scanFailed(reason))
        }
    }

    /// *Save* and *Save all*: each attachment read with `blob`'s `attachment` request into a
    /// private temporary folder, then the system's exporter copies them where the user picks.
    /// The folder is removed when the exporter closes.
    @MainActor
    private func save(blob: String, files: [SaveFile]) {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("save-\(UUID().uuidString)", isDirectory: true)
        DispatchQueue.global(qos: .userInitiated).async { [self] in
            try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            let urls: [URL] = files.compactMap { file in
                let request: JSON = .object(["attachment": .object(["blob": .string(blob), "part": .number(Double(file.part))])])
                guard let data = self.blob(request) else { return nil }
                // the host made the name safe (app_io::mime::safe_file_name)
                let url = folder.appendingPathComponent(file.name)
                return (try? data.write(to: url, options: .completeFileProtection)) != nil ? url : nil
            }
            DispatchQueue.main.async {
                guard !urls.isEmpty, let root = Self.topController() else {
                    try? FileManager.default.removeItem(at: folder)
                    return
                }
                let picker = UIDocumentPickerViewController(forExporting: urls, asCopy: true)
                let cleanup = Cleanup(folder: folder)
                picker.delegate = cleanup
                objc_setAssociatedObject(picker, &Cleanup.key, cleanup, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
                root.present(picker, animated: true)
            }
        }
    }

    /// *Attach*: the system's document picker, several files. `asCopy` puts each picked file in
    /// the app's own sandbox, so no security-scoped URL has to outlive the picker. The host then
    /// copies each one into `outgoing` and attaches it to `draft` (`background`'s `import`; on a
    /// device of a dail server that uploads it), and the picker's copy is removed.
    @MainActor
    private func pick(draft: String) {
        guard let root = Self.topController() else { return }
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [UTType.item], asCopy: true)
        picker.allowsMultipleSelection = true
        let importer = Importer { [weak self] urls in self?.attach(urls, to: draft) }
        picker.delegate = importer
        objc_setAssociatedObject(picker, &Importer.key, importer, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        root.present(picker, animated: true)
    }

    /// Hands each picked file to the host, off the main thread (an import blocks while it copies).
    private func attach(_ urls: [URL], to draft: String) {
        DispatchQueue.global(qos: .userInitiated).async { [self] in
            let handle = self.handle
            for url in urls {
                if handle > 0 {
                    let task: JSON = .object([
                        "import": .object([
                            "draft": .string(draft),
                            "name": .string(url.lastPathComponent),
                            "source": .string(url.path),
                        ]),
                    ])
                    // A file that cannot be copied shows in the snackbar (the host says so).
                    _ = Native.background(handle: handle, task: task.text)
                }
                try? FileManager.default.removeItem(at: url)
            }
        }
    }

    @MainActor
    private static func topController() -> UIViewController? {
        let scene = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        var top = scene?.windows.first { $0.isKeyWindow }?.rootViewController
        while let presented = top?.presentedViewController { top = presented }
        return top
    }

    private static func error(_ answer: JSON) -> String {
        if case let .object(fields) = answer, case let .string(error)? = fields["error"] { return error }
        return answer.text
    }
}

/// Takes the files the document picker picked.
private final class Importer: NSObject, UIDocumentPickerDelegate {
    static var key: UInt8 = 0
    let picked: ([URL]) -> Void

    init(picked: @escaping ([URL]) -> Void) { self.picked = picked }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) { picked(urls) }
}

/// Removes the exported files' temporary folder when the exporter closes.
private final class Cleanup: NSObject, UIDocumentPickerDelegate {
    static var key: UInt8 = 0
    let folder: URL

    init(folder: URL) { self.folder = folder }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) { remove() }
    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) { remove() }

    private func remove() { try? FileManager.default.removeItem(at: folder) }
}
