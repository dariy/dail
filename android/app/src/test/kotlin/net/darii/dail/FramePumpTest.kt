package net.darii.dail

import org.junit.Assert.assertEquals
import org.junit.Test
import java.util.concurrent.Executor

/** The frame pump over a queue the test runs by hand and a fake frame source (FLOW-5). */
class FramePumpTest {
    /** The dail-ui thread, one job at a time, when the test says so. */
    private class Queue : Executor {
        val jobs = ArrayDeque<Runnable>()

        override fun execute(command: Runnable) {
            jobs.addLast(command)
        }

        fun runAll() {
            while (jobs.isNotEmpty()) jobs.removeFirst().run()
        }
    }

    private val queue = Queue()
    private val drawn = mutableListOf<String>()
    private var revision = 0
    private val pump = FramePump(queue) { drawn += "frame ${++revision}" }

    @Test
    fun aBurstOfWakesQueuesOneFrameJob() {
        repeat(20) { pump.wake() }
        assertEquals(1, queue.jobs.size)
        queue.runAll()
        assertEquals(listOf("frame 1"), drawn)
    }

    @Test
    fun aWakeDuringABuildQueuesTheNextJob() {
        var woke = false
        lateinit var nested: FramePump
        nested =
            FramePump(queue) {
                drawn += "frame ${++revision}"
                // A change lands while this frame is built: it must get a frame of its own.
                if (!woke) {
                    woke = true
                    repeat(3) { nested.wake() }
                }
            }
        nested.wake()
        queue.runAll()
        assertEquals(listOf("frame 1", "frame 2"), drawn)
    }

    @Test
    fun aWakeAfterAJobRanQueuesAnother() {
        pump.wake()
        queue.runAll()
        pump.wake()
        queue.runAll()
        assertEquals(listOf("frame 1", "frame 2"), drawn)
    }

    @Test
    fun anEventGoesBeforeAQueuedFrameJob() {
        pump.wake()
        pump.event { drawn += "tap" }
        queue.runAll()
        // The frame job queued before the tap builds nothing: the tap's answer is the newer frame.
        assertEquals(listOf("tap"), drawn)
        pump.wake()
        queue.runAll()
        assertEquals(listOf("tap", "frame 1"), drawn)
    }

    @Test
    fun eventsRunInTheOrderTheyCame() {
        pump.event { drawn += "one" }
        pump.wake()
        pump.event { drawn += "two" }
        pump.event { drawn += "three" }
        queue.runAll()
        assertEquals(listOf("one", "two", "three"), drawn)
    }

    @Test
    fun aWakeAfterAnEventStillDraws() {
        pump.event { drawn += "tap" }
        queue.runAll()
        pump.wake()
        queue.runAll()
        assertEquals(listOf("tap", "frame 1"), drawn)
    }
}
