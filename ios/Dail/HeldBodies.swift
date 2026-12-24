import Foundation

/// The body blocks the app holds, by key (FLOW-15), as Kotlin's `HeldBodies.kt`. A frame carries an
/// expanded body's blocks only in the first frame that names its `body_key`; later frames name the
/// key, and `take` fills the blocks in. A key names one exact list of blocks, their action IDs
/// included, and is never given again, so blocks held under a key are always the ones to draw.
/// Holds the keys of the frame on screen and the `spare` most recently used others. Used on
/// dail-ui only.
final class HeldBodies {
    private static let spare = 8
    /// By key.
    private var held: [String: [DocBlock]] = [:]
    /// The keys, least recently used first.
    private var order: [String] = []

    /// Keeps the blocks `frame` carries and fills in those it names only; `missing` when it names
    /// a key the app does not hold.
    func take(_ frame: Frame) -> (frame: Frame, missing: Bool) {
        guard var reader = frame.reader else {
            trim(onScreen: [])
            return (frame, false)
        }
        var missing = false
        var onScreen = Set<String>()
        for index in reader.messages.indices {
            guard let key = reader.messages[index].bodyKey else { continue }
            onScreen.insert(key)
            if let body = reader.messages[index].body {
                held[key] = body
            } else if let kept = held[key] {
                reader.messages[index].body = kept
            } else {
                missing = true
                continue
            }
            order.removeAll { $0 == key }
            order.append(key)
        }
        trim(onScreen: onScreen)
        var out = frame
        out.reader = reader
        return (out, missing)
    }

    /// Drops all but the keys `onScreen` and the `spare` most recently used others.
    private func trim(onScreen: Set<String>) {
        let others = order.filter { !onScreen.contains($0) }
        let drop = Set(others.prefix(max(0, others.count - Self.spare)))
        guard !drop.isEmpty else { return }
        order.removeAll { drop.contains($0) }
        drop.forEach { held[$0] = nil }
    }
}
