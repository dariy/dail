package net.darii.dail

import java.util.concurrent.Executor
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

/**
 * The queue of the "dail-ui" thread (FLOW-5): events and frame jobs run on [ui], one at a time.
 *
 * A wake queues a frame job only when none is queued. The job clears its flag when it starts,
 * before it builds, so a wake during a build queues the next job and no change is missed. A frame
 * job that starts while an event is queued builds nothing: the event's answer carries a newer
 * frame. So a tap waits for the job that runs, never for a queue of frame jobs.
 */
class FramePump(
    private val ui: Executor,
    private val build: () -> Unit,
) {
    private val frameQueued = AtomicBoolean(false)
    private val eventsQueued = AtomicInteger(0)

    /** A new frame is ready (from any thread). */
    fun wake() {
        if (!frameQueued.compareAndSet(false, true)) return
        ui.execute {
            frameQueued.set(false)
            if (eventsQueued.get() == 0) build()
        }
    }

    /** Runs [send] on [ui], before any frame job that starts after it is queued. */
    fun event(send: () -> Unit) {
        eventsQueued.incrementAndGet()
        ui.execute {
            eventsQueued.decrementAndGet()
            send()
        }
    }
}
