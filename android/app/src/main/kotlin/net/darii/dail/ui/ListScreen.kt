package net.darii.dail.ui

import androidx.compose.animation.core.animate
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlin.math.sign

/**
 * The thread list: `total` items, of which the frame carries a window (`offset`, `rows`); the
 * others are placeholders until the window moves there. Kotlin reports what is visible
 * (`scrolled`) and the presenter sends the rows around it.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ListPane(
    list: ThreadList,
    send: (UiEvent) -> Unit,
) {
    PullToRefreshBox(
        isRefreshing = list.refreshing,
        onRefresh = { send(UiEvent.Refresh) },
        modifier = Modifier.fillMaxSize(),
    ) {
        if (list.total == 0) {
            EmptyList(list.server ?: list.empty, list.emptyAction?.let { action -> { send(UiEvent.Tap(action)) } })
            return@PullToRefreshBox
        }
        val state = rememberLazyListState()
        ReportScrolling(state, send)
        LazyColumn(Modifier.fillMaxSize(), state = state) {
            list.server?.let { server ->
                item(key = "server") {
                    Text(
                        server,
                        Modifier.fillMaxWidth().padding(
                            start = Keylines.TEXT_START,
                            end = Keylines.END,
                            top = 6.dp,
                            bottom = 6.dp,
                        ),
                        style = MaterialTheme.typography.labelSmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
            items(
                count = list.total,
                key = { index -> list.rows.getOrNull(index - list.offset)?.thread ?: "placeholder-$index" },
            ) { index ->
                val thread = list.rows.getOrNull(index - list.offset)
                if (thread == null) {
                    Placeholder(list.density)
                } else {
                    SwipeRow(thread, send) { ThreadRow(thread, list.density, send) }
                }
                HorizontalDivider()
            }
        }
    }
}

/** Sends `scrolled` whenever the first visible row or the number of visible rows changes. */
@Composable
private fun ReportScrolling(
    state: LazyListState,
    send: (UiEvent) -> Unit,
) {
    LaunchedEffect(state) {
        snapshotFlow { state.firstVisibleItemIndex to state.layoutInfo.visibleItemsInfo.size }
            .distinctUntilChanged()
            .collect { (first, count) -> send(UiEvent.Scrolled(first, count)) }
    }
}

/**
 * The list's empty state, scrollable so that pull to refresh still works. With [onTap] (no
 * mailbox open yet) a tap anywhere on it opens the mailboxes.
 */
@Composable
private fun EmptyList(
    text: String?,
    onTap: (() -> Unit)?,
) {
    val tap = onTap?.let { Modifier.clickable(onClick = it) } ?: Modifier
    Column(
        Modifier
            .fillMaxSize()
            .then(tap)
            .verticalScroll(rememberScrollState())
            .padding(start = Keylines.TEXT_START, end = Keylines.TEXT_START, top = 32.dp, bottom = 32.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Spacer(Modifier.height(96.dp))
        Glyph("inbox")
        Spacer(Modifier.height(8.dp))
        text?.let { Text(it, textAlign = TextAlign.Center, style = MaterialTheme.typography.bodyMedium) }
    }
}

/** One thread, in the frame's density: one line, two, or three with the snippet. */
@Composable
fun ThreadRow(
    row: Row,
    density: Density,
    send: (UiEvent) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = MaterialTheme.colorScheme
    val background =
        when {
            row.checked -> colors.secondaryContainer
            row.selected -> colors.primaryContainer
            else -> colors.surface
        }
    val weight = if (row.unread) FontWeight.SemiBold else FontWeight.Normal
    val subject = row.marks?.let { marked(it.subject) } ?: AnnotatedString(row.subject)
    val vertical = if (density == Density.Compact) 6.dp else 10.dp
    Row(
        modifier
            .combinedClickable(
                onClick = { send(UiEvent.Tap(row.action)) },
                onLongClick = { send(UiEvent.LongPress(row.longPress)) },
            ).fillMaxWidth()
            .background(background)
            .semantics(mergeDescendants = true) { contentDescription = row.a11y }
            .padding(end = Keylines.END, top = vertical, bottom = vertical),
        verticalAlignment = if (density == Density.Compact) Alignment.CenterVertically else Alignment.Top,
    ) {
        // The colour bar at the edge, the dot or check box centred in the icon column, the text on
        // the text keyline (MISC-20).
        Box(Modifier.width(Keylines.TEXT_START)) {
            Tag(row.tag)
            Box(
                Modifier
                    .padding(start = Keylines.ICON_START)
                    .size(Keylines.ICON_SIZE),
                contentAlignment = Alignment.Center,
            ) {
                if (row.checked) {
                    Glyph("check_box")
                } else if (row.unread) {
                    Box(Modifier.size(8.dp).background(colors.secondary, CircleShape))
                }
            }
        }
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(
                    row.sender + if (row.messages > 1) "  ${row.messages}" else "",
                    Modifier.weight(if (density == Density.Compact) 0.4f else 1f),
                    fontWeight = weight,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (density == Density.Compact) {
                    Text(
                        subject,
                        Modifier.weight(0.6f).padding(start = 8.dp),
                        fontWeight = weight,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Marks(row)
                Text(row.date, Modifier.padding(start = 8.dp), style = MaterialTheme.typography.labelSmall)
            }
            if (density != Density.Compact) {
                Text(subject, fontWeight = weight, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            if (density == Density.Preview && row.snippet.isNotEmpty()) {
                Text(
                    row.marks?.let { marked(it.snippet) } ?: AnnotatedString(row.snippet),
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.onSurfaceVariant,
                )
            }
        }
    }
}

/**
 * A row that swipes: towards the start edge (left) archives, towards the end edge (right)
 * trashes. The row follows the finger; once it is [SWIPE_DISTANCE] away (at most
 * [SWIPE_FRACTION] of the row) the action is armed: the background turns solid, its icon grows
 * and the phone ticks. Lifted while armed, the row slides out and the action runs, however the
 * finger slowed or twitched as it left the glass; dragged back under the line, it is disarmed.
 * A quick flick acts from [FLICK_DISTANCE] on. A short drag, as a thumb in a bumper case makes,
 * does: the swipe never needs the screen's edge (MISC-1 had the row's half and Material's
 * release velocity, which a slowing thumb read as a flick back and cancelled).
 *
 * The drag state is remembered across frames, but a row's action IDs are not forever: a row
 * keeps them while it stays on screen (FLOW-6), the presenter forgets them a few frames after it
 * leaves, and a row whose actions change (threads checked, another thread there) gets new ones.
 * So the callback reads the row of the current frame (MISC-1): with the row captured at the first
 * composition, a swipe could send an ID the presenter no longer knows, which does nothing.
 */
@Composable
private fun SwipeRow(
    row: Row,
    send: (UiEvent) -> Unit,
    content: @Composable () -> Unit,
) {
    val current by rememberUpdatedState(row)
    val sendNow by rememberUpdatedState(send)
    val haptics = LocalHapticFeedback.current
    val density = LocalDensity.current
    val still = rememberStill()
    // Set by the drag as it moves (release reads where the finger left it), then by the animations.
    var offset by remember { mutableFloatStateOf(0f) }
    var width by remember { mutableFloatStateOf(0f) }
    val threshold = with(density) { SWIPE_DISTANCE.toPx() }.coerceAtMost(width * SWIPE_FRACTION).coerceAtLeast(1f)
    val flick = with(density) { FLICK_DISTANCE.toPx() }
    val flickSpeed = with(density) { FLICK_SPEED.toPx() }
    val armed = abs(offset) >= threshold
    LaunchedEffect(armed) { if (armed) haptics.performHapticFeedback(HapticFeedbackType.GestureThresholdActivate) }

    suspend fun slide(to: Float) {
        if (still) {
            offset = to
        } else {
            animate(
                offset,
                to,
                animationSpec =
                    if (to ==
                        0f
                    ) {
                        spring()
                    } else {
                        tween(SLIDE_MS)
                    },
            ) { value, _ -> offset = value }
        }
    }

    suspend fun release(velocity: Float) {
        val x = offset
        val direction = sign(x)
        val acts = abs(x) >= threshold || (abs(x) >= flick && velocity * direction >= flickSpeed)
        if (!acts || x == 0f) {
            slide(0f)
            return
        }
        slide(direction * width)
        sendNow(UiEvent.Swipe(if (direction < 0) current.swipeStart else current.swipeEnd))
        // The next frame drops the row (and this coroutine with it); one that keeps it (a
        // refusal, a frame already replaced) brings it back.
        delay(STUCK_MS)
        slide(0f)
    }
    Box(
        Modifier
            .fillMaxWidth()
            .onSizeChanged { width = it.width.toFloat() }
            .draggable(
                orientation = Orientation.Horizontal,
                state = rememberDraggableState { dx -> offset += dx },
                onDragStopped = { velocity -> release(velocity) },
            ),
    ) {
        SwipeBackground(offset, armed, Modifier.matchParentSize())
        Box(Modifier.offset { IntOffset(offset.roundToInt(), 0) }) { content() }
    }
}

/** What a swipe does, under the row: its colour and icon, solid and larger once armed. */
@Composable
private fun SwipeBackground(
    offset: Float,
    armed: Boolean,
    modifier: Modifier,
) {
    val colors = MaterialTheme.colorScheme
    val (icon, color, alignment) =
        when {
            offset < 0f -> Triple("archive", colors.secondaryContainer, Alignment.CenterEnd)
            offset > 0f -> Triple("delete", colors.errorContainer, Alignment.CenterStart)
            else -> return
        }
    Box(
        modifier
            .background(if (armed) color else color.copy(alpha = 0.45f))
            .padding(horizontal = 24.dp),
        contentAlignment = alignment,
    ) {
        val scale = if (armed) ARMED_SCALE else 1f
        Box(
            Modifier.graphicsLayer {
                scaleX = scale
                scaleY = scale
            },
        ) { Glyph(icon) }
    }
}

/** The paper clip, the star and the pin. */
@Composable
private fun Marks(row: Row) {
    if (row.attachments) Box(Modifier.padding(start = 4.dp)) { Glyph("attach_file") }
    if (row.starred) Box(Modifier.padding(start = 4.dp)) { Glyph("star") }
    if (row.pinned) Box(Modifier.padding(start = 4.dp)) { Glyph("push_pin") }
}

/** The account's colour bar, with two accounts or more. */
@Composable
private fun Tag(tag: Int?) {
    val color = tag?.let { LocalChrome.current.tag(it) } ?: Color.Transparent
    Box(
        Modifier
            .size(TAG_WIDTH, TAG_HEIGHT)
            .background(color, RoundedCornerShape(2.dp)),
    )
}

/** A row outside the frame's window, until the window moves there. */
@Composable
private fun Placeholder(density: Density) {
    val height =
        when (density) {
            Density.Compact -> 36.dp
            Density.Cozy -> 60.dp
            Density.Preview -> 96.dp
        }
    Box(Modifier.fillMaxWidth().height(height).background(MaterialTheme.colorScheme.surface))
}

/** How far a row is dragged before its swipe is armed. */
private val SWIPE_DISTANCE = 72.dp

/** At most this share of the row's width arms it (a narrow pane). */
private const val SWIPE_FRACTION = 0.3f

/** A flick acts from this far... */
private val FLICK_DISTANCE = 24.dp

/** ...at this speed or faster, towards where it was going. */
private val FLICK_SPEED = 600.dp

private const val SLIDE_MS = 150

/** How long a row that acted waits off screen for the frame that drops it. */
private const val STUCK_MS = 1000L

/** The armed icon's size, against the resting one. */
private const val ARMED_SCALE = 1.25f

private val TAG_WIDTH = 3.dp
private val TAG_HEIGHT = 32.dp
