package net.darii.dail

import net.darii.dail.ui.DocBlock
import net.darii.dail.ui.Frame

/**
 * The body blocks the app holds, by key (FLOW-15). A frame carries an expanded body's blocks
 * only in the first frame that names its `body_key`; later frames name the key, and [take] fills
 * the blocks in. A key names one exact list of blocks, their action IDs included, and is never
 * given again, so blocks held under a key are always the ones to draw. Holds the keys of the
 * frame on screen and the [SPARE] most recently used others. Used on dail-ui only.
 */
class HeldBodies {
    /** By key, least recently used first. */
    private val held = LinkedHashMap<String, List<DocBlock>>(16, 0.75f, true)

    /** A frame with its bodies filled in; [missing] when it names a key the app does not hold. */
    data class Taken(
        val frame: Frame,
        val missing: Boolean,
    )

    /** Keeps the blocks [frame] carries and fills in those it names only. */
    fun take(frame: Frame): Taken {
        val reader = frame.reader
        if (reader == null) {
            trim(emptySet())
            return Taken(frame, false)
        }
        var missing = false
        val messages =
            reader.messages.map { message ->
                val key = message.bodyKey ?: return@map message
                val body = message.body
                if (body != null) {
                    held[key] = body
                    message
                } else {
                    val kept = held[key]
                    if (kept == null) missing = true
                    message.copy(body = kept)
                }
            }
        trim(reader.messages.mapNotNullTo(HashSet()) { it.bodyKey })
        return Taken(frame.copy(reader = reader.copy(messages = messages)), missing)
    }

    /** Drops all but the keys [onScreen] and the [SPARE] most recently used others. */
    private fun trim(onScreen: Set<String>) {
        val others = held.keys.filter { it !in onScreen }
        others.take(maxOf(0, others.size - SPARE)).forEach { held.remove(it) }
    }

    private companion object {
        const val SPARE = 8
    }
}
