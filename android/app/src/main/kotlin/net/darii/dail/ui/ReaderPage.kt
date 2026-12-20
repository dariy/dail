package net.darii.dail.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.systemGestures
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * The open message on a compact window: a page over the list and the top bar, below the status
 * bar (MISC-18). It slides in from the right. A drag to the right follows the finger, wherever it
 * starts: in the left edge zone (the system's back-gesture inset, or [EDGE]) always, elsewhere
 * unless the content takes it first (a wide block's own horizontal scroll). It is the page's only
 * swipe: a message card has none. A vertical drag is the body's scroll. Released past
 * [CLOSE_DISTANCE] (at most a quarter of the width, so a thumb in a bumper case gets there), or
 * flung right, it slides away and sends the reader's close
 * (`close_thread`); otherwise it springs back. A frame that drops it over the list (the ×, Back, a
 * thread that goes away) slides it out too; one that puts something else there removes it at once.
 * While a screen that takes the panes' place is up ([covered]: a preview, the palette, a result),
 * it waits off screen, in place. With the system's animations off it appears and goes without the
 * slide.
 */
@Composable
fun ReaderPage(
    reader: Reader?,
    covered: Boolean,
    overList: Boolean,
    send: (UiEvent) -> Unit,
) {
    val still = rememberStill()
    // The frame's reader, or the last one while the page slides out (as `rememberUpdatedState`).
    val kept = remember { mutableStateOf<Reader?>(null) }
    if (reader != null) kept.value = reader
    val shown = kept.value ?: return
    val current by rememberUpdatedState(shown)
    val sendNow by rememberUpdatedState(send)
    val opened by rememberUpdatedState(reader != null)
    val fling = with(LocalDensity.current) { FLING.toPx() }
    val far = with(LocalDensity.current) { CLOSE_DISTANCE.toPx() }
    BoxWithConstraints(Modifier.fillMaxSize().statusBarsPadding()) {
        val width = constraints.maxWidth.toFloat()
        val slide = remember { Animatable(if (still) 0f else width) }
        val scope = rememberCoroutineScope()
        val open = reader != null
        LaunchedEffect(open) {
            if (open) {
                if (still) slide.snapTo(0f) else slide.animateTo(0f, tween(OPEN_MS))
            } else {
                if (overList && !covered && !still) slide.animateTo(width, tween(CLOSE_MS))
                kept.value = null
            }
        }

        fun settle() {
            scope.launch { if (still) slide.snapTo(0f) else slide.animateTo(0f, spring()) }
        }

        fun release(velocity: Float) {
            scope.launch {
                if (slide.value > minOf(far, width / 4) || velocity > fling) {
                    if (!still) slide.animateTo(width, tween(CLOSE_MS))
                    sendNow(UiEvent.Tap(current.close.action))
                    // A close the presenter ignored (from a frame already replaced) must not leave
                    // the message open off screen: it comes back.
                    delay(STUCK_MS)
                    if (opened) settle()
                } else {
                    settle()
                }
            }
        }
        // The close drag. In the left edge zone (the system's back-gesture inset, or EDGE without
        // one) the page sees the drag before its content (the initial pass) and, once it is a drag
        // to the right, takes it. Elsewhere it sees it after its content (the main pass) and takes
        // it only if nothing there did: a wide block scrolls sideways under the finger instead.
        val zone = edgeZone(LocalDensity.current)
        val swipe =
            Modifier.pointerInput(width, zone) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                    var pass = if (down.position.x > zone) PointerEventPass.Main else PointerEventPass.Initial
                    val tracker = VelocityTracker()
                    var x = 0f
                    var dragging = false
                    var start = down.position
                    while (true) {
                        val event = awaitPointerEvent(pass)
                        val change = event.changes.firstOrNull { it.id == down.id }
                        if (change == null || event.changes.size > 1) {
                            // A second finger, or the finger gone without a release we saw.
                            if (dragging) settle()
                            return@awaitEachGesture
                        }
                        if (!change.pressed) {
                            if (dragging) release(tracker.calculateVelocity().x)
                            return@awaitEachGesture
                        }
                        if (!dragging) {
                            // The content took the drag (a block's scroll, a text selection).
                            if (change.isConsumed) return@awaitEachGesture
                            val moved = change.position - start
                            if (moved.getDistance() < viewConfiguration.touchSlop) continue
                            // A drag to the left or a vertical one is the content's.
                            if (moved.x <= 0f || abs(moved.y) > abs(moved.x)) return@awaitEachGesture
                            dragging = true
                            // From here the drag is the page's: before the body can scroll with it.
                            pass = PointerEventPass.Initial
                            tracker.resetTracking()
                            start = change.position
                        }
                        val dx = change.position.x - change.previousPosition.x
                        change.consume()
                        // The page moves under the finger: track it where the screen is still.
                        x += dx
                        tracker.addPosition(change.uptimeMillis, Offset(x, 0f))
                        scope.launch { slide.snapTo((slide.value + dx).coerceIn(0f, width)) }
                    }
                }
            }
        if (!covered) {
            Box(Modifier.fillMaxSize().graphicsLayer { alpha = 1f - slide.value / width }.background(SCRIM))
        }
        val hidden = if (covered) Modifier.clearAndSetSemantics {} else Modifier
        Surface(
            Modifier
                .offset { IntOffset(if (covered) width.roundToInt() else slide.value.roundToInt(), 0) }
                .fillMaxSize()
                .then(hidden)
                .then(swipe),
            shadowElevation = 8.dp,
        ) {
            Box(Modifier.navigationBarsPadding()) { ReaderPane(shown, send) }
        }
    }
}

private const val OPEN_MS = 250
private const val CLOSE_MS = 200
private const val STUCK_MS = 1000L
private val FLING = 800.dp

/** How far the page is dragged to close it (or a quarter of the width, if less). */
private val CLOSE_DISTANCE = 96.dp

/** The close drag's start zone without a system back-gesture inset (three-button navigation). */
private val EDGE = 32.dp

/** The left edge zone, in px: the system gestures' left inset, or [EDGE] without one. */
@Composable
private fun edgeZone(density: Density): Float {
    val inset = WindowInsets.systemGestures.getLeft(density, LocalLayoutDirection.current).toFloat()
    return if (inset > 0f) inset else with(density) { EDGE.toPx() }
}

private val SCRIM = Color.Black.copy(alpha = 0.32f)
