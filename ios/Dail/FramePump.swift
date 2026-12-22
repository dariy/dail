import Foundation

/// The queue of "dail-ui" (FLOW-5), as Kotlin's `FramePump.kt`: events and frame jobs run on it,
/// one at a time.
///
/// A wake queues a frame job only when none is queued. The job clears its flag when it starts,
/// before it builds, so a wake during a build queues the next job and no change is missed. A frame
/// job that starts while an event is queued builds nothing: the event's answer carries a newer
/// frame. So a tap waits for the job that runs, never for a queue of frame jobs.
final class FramePump {
    private let schedule: (@escaping () -> Void) -> Void
    private let lock = NSLock()
    /// Touched under `lock` only.
    private var frameQueued = false
    /// Touched under `lock` only.
    private var eventsQueued = 0

    /// `schedule` runs a job on the serial queue (the tests run it by hand).
    init(schedule: @escaping (@escaping () -> Void) -> Void) {
        self.schedule = schedule
    }

    convenience init(queue: DispatchQueue) {
        self.init(schedule: { queue.async(execute: $0) })
    }

    /// A new frame is ready (from any thread): queues `build` unless a frame job is queued.
    func wake(_ build: @escaping () -> Void) {
        let queue = lock.withLock { () -> Bool in
            if frameQueued { return false }
            frameQueued = true
            return true
        }
        guard queue else { return }
        schedule { [self] in
            let events = lock.withLock { () -> Int in
                frameQueued = false
                return eventsQueued
            }
            if events == 0 { build() }
        }
    }

    /// Runs `send` on the queue, before any frame job that starts after it is queued.
    func event(_ send: @escaping () -> Void) {
        lock.withLock { eventsQueued += 1 }
        schedule { [self] in
            lock.withLock { eventsQueued -= 1 }
            send()
        }
    }
}

/// Hands only the newest value to `deliver` (FLOW-5): a value put while one waits for its post
/// replaces it, so the main queue draws the newest screen once instead of every screen in turn.
final class Newest<Value> {
    private let post: (@escaping () -> Void) -> Void
    private let deliver: (Value) -> Void
    private let lock = NSLock()
    /// Touched under `lock` only: the value whose post is queued.
    private var waiting: Value?

    /// `post` runs a job on the queue that delivers (the main queue; the tests run it by hand).
    init(post: @escaping (@escaping () -> Void) -> Void, deliver: @escaping (Value) -> Void) {
        self.post = post
        self.deliver = deliver
    }

    /// From any thread.
    func put(_ value: Value) {
        let idle = lock.withLock { () -> Bool in
            let idle = waiting == nil
            waiting = value
            return idle
        }
        guard idle else { return }
        post { [self] in
            let value = lock.withLock { () -> Value? in
                let value = waiting
                waiting = nil
                return value
            }
            if let value { deliver(value) }
        }
    }
}

/// A value read and written from several threads.
final class Locked<Value> {
    private let lock = NSLock()
    private var value: Value

    init(_ value: Value) {
        self.value = value
    }

    func get() -> Value {
        lock.withLock { value }
    }

    func set(_ value: Value) {
        lock.withLock { self.value = value }
    }
}
