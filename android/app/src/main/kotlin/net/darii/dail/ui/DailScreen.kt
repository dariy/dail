package net.darii.dail.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.PlainTooltip
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Snackbar
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TooltipBox
import androidx.compose.material3.TooltipDefaults
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarColors
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.rememberTooltipState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import net.darii.dail.R
import net.darii.dail.Screen

/**
 * Draws a frame as it is: the top bar, the panes the layout names, the banner, the snackbar and
 * the floating button, under the modal drawer of small windows. The screens of Wave 4 A3–A6
 * replace the plain panes.
 */
@Composable
fun DailScreen(
    screen: Screen,
    send: (UiEvent) -> Unit,
    onRestart: () -> Unit = {},
    onCopyDiagnostics: (String) -> Unit = {},
) {
    when (screen) {
        Screen.Opening -> {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
        }

        is Screen.Failed -> {
            FailedScreen(onRestart) { onCopyDiagnostics(screen.error) }
        }

        is Screen.Ready -> {
            FrameScreen(screen.frame, send)
        }
    }
}

@Composable
private fun FrameScreen(
    frame: Frame,
    send: (UiEvent) -> Unit,
) {
    BackHandler(enabled = frame.back) { send(UiEvent.Back) }
    val page = frame.reader?.takeIf { frame.layout.page == PaneKind.Reader }
    // What takes the panes' place shows over the page, which waits under it (MISC-18).
    val covered =
        frame.about != null ||
            frame.setup != null ||
            frame.palette != null ||
            frame.result != null ||
            frame.preview != null ||
            frame.drawer?.modal == true
    val onPage = page != null && !covered
    Box(Modifier.fillMaxSize()) {
        // Under the page the list keeps its place, hidden from TalkBack.
        val under = if (onPage) Modifier.clearAndSetSemantics {} else Modifier
        Box(under) { ModalDrawer(frame.drawer, send) { FrameScaffold(frame, send, snackbar = !onPage) } }
        ReaderPage(page, covered, overList = frame.layout.panes == listOf(PaneKind.List), send)
        // Over the page: the undo of what was just done there.
        if (onPage) {
            frame.snackbar?.let {
                FrameSnackbar(it, send, Modifier.align(Alignment.BottomCenter).navigationBarsPadding())
            }
        }
    }
    frame.link?.let { LinkDialog(it, send) }
    frame.menu?.let { ActionSheetView(it, send) }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FrameScaffold(
    frame: Frame,
    send: (UiEvent) -> Unit,
    snackbar: Boolean,
) {
    Scaffold(
        topBar = {
            frame.bulk?.let { bulk ->
                TopAppBar(
                    // One line: a title squeezed by the icons must not grow the bar a letter a line.
                    title = { Text(bulk.title, maxLines = 1, softWrap = false, overflow = TextOverflow.Ellipsis) },
                    navigationIcon = { ActionButton(bulk.close, send) },
                    actions = {
                        bulk.actions.forEach { ActionButton(it, send) }
                        OverflowMenu(bulk.overflow, send)
                    },
                )
                return@Scaffold
            }
            TopAppBar(
                title = {
                    Column {
                        Text(frame.topBar.title, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        // One line too: a second would push the title out of the bar.
                        frame.topBar.subtitle?.let {
                            Text(
                                it,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                style = MaterialTheme.typography.labelSmall,
                            )
                        }
                    }
                },
                navigationIcon = { frame.topBar.navigation?.let { ActionButton(it, send) } },
                actions = {
                    frame.topBar.actions.forEach { ActionButton(it, send) }
                    OverflowMenu(frame.topBar.overflow, send)
                },
                colors = chromeBar(LocalChrome.current),
            )
        },
        floatingActionButton = {
            frame.fab?.let { fab ->
                // A round icon button; its name is read by TalkBack and shown on long press (MISC-21).
                TooltipBox(
                    positionProvider = TooltipDefaults.rememberPlainTooltipPositionProvider(),
                    tooltip = { PlainTooltip { Text(fab.label) } },
                    state = rememberTooltipState(),
                ) {
                    FloatingActionButton(
                        onClick = { send(UiEvent.Tap(fab.action)) },
                        modifier = Modifier.semantics { contentDescription = fab.label },
                        shape = CircleShape,
                    ) {
                        val glyph = fab.icon?.let { LocalChrome.current.icons[it] }
                        if (glyph != null) Text(glyph, fontFamily = Symbols, fontSize = ICON_SIZE) else Text(fab.label)
                    }
                }
            }
        },
        // The bottom bar slot takes no insets: edge to edge, the snackbar would sit under a 3-button navigation bar,
        // and a tap on its Undo would land on the bar (STORE-9b).
        bottomBar = { if (snackbar) frame.snackbar?.let { FrameSnackbar(it, send, Modifier.navigationBarsPadding()) } },
    ) { padding ->
        frame.about?.let { about ->
            AboutScreen(about, send, Modifier.padding(padding))
            return@Scaffold
        }
        frame.preview?.let { preview ->
            PreviewScreen(preview, send, Modifier.padding(padding))
            return@Scaffold
        }
        frame.result?.let { result ->
            ResultScreen(result, send, Modifier.padding(padding))
            return@Scaffold
        }
        frame.setup?.let { sheet ->
            SetupScreen(sheet, send, Modifier.padding(padding))
            return@Scaffold
        }
        frame.palette?.let { sheet ->
            PaletteScreen(sheet, send, Modifier.padding(padding))
            return@Scaffold
        }
        // The scaffold's insets are taken here, so a pane's `imePadding` adds only what the keyboard covers beyond
        // the navigation bar.
        Column(Modifier.padding(padding).consumeWindowInsets(padding).fillMaxSize()) {
            frame.banner?.let { BannerCard(it, send) }
            Row(Modifier.fillMaxSize()) {
                frame.layout.panes.forEach { pane ->
                    if (pane == PaneKind.Drawer) {
                        frame.drawer?.let { DrawerPane(it, send) }
                        return@forEach
                    }
                    Box(Modifier.weight(1f).fillMaxSize()) {
                        when (pane) {
                            PaneKind.Drawer -> Unit
                            PaneKind.List -> frame.list?.let { ListPane(it, send) }
                            PaneKind.Reader -> frame.reader?.let { ReaderPane(it, send) }
                            PaneKind.Composer -> frame.composer?.let { ComposerPane(it, send) }
                            PaneKind.Settings -> frame.settings?.let { SettingsPane(it, send) }
                        }
                    }
                }
            }
        }
    }
}

/** What just happened, with its undo. */
@Composable
private fun FrameSnackbar(
    snackbar: net.darii.dail.ui.Snackbar,
    send: (UiEvent) -> Unit,
    modifier: Modifier,
) {
    Snackbar(
        modifier.padding(12.dp),
        action = { snackbar.action?.let { ActionButton(it, send) } },
    ) { Text(snackbar.text) }
}

/** The first problem and its fix (`app_front::status`), or news (`info`): a new version. */
@Composable
private fun BannerCard(
    banner: Banner,
    send: (UiEvent) -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val fill = if (banner.info) colors.secondaryContainer else colors.errorContainer
    val ink = if (banner.info) colors.onSecondaryContainer else colors.onErrorContainer
    Surface(
        Modifier.fillMaxWidth().padding(8.dp),
        color = fill,
        contentColor = ink,
        shape = MaterialTheme.shapes.medium,
    ) {
        Row(Modifier.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
            if (!banner.info) Glyph("warning")
            Column(Modifier.weight(1f).padding(horizontal = 12.dp)) {
                Text(banner.text, fontWeight = FontWeight.SemiBold, color = ink)
                banner.hint?.let {
                    Text(
                        it,
                        style = MaterialTheme.typography.bodySmall,
                        color = ink,
                    )
                }
            }
            banner.dismiss?.let { ActionButton(it, send) }
            banner.action?.let { ActionButton(it, send) }
        }
    }
}

@Composable
internal fun ActionButton(
    button: Button,
    send: (UiEvent) -> Unit,
) {
    val glyph = button.icon?.let { LocalChrome.current.icons[it] }
    if (glyph == null) {
        // The surrounding content colour: the chrome's text in the top bar, not `primary`.
        val colors = ButtonDefaults.textButtonColors(contentColor = LocalContentColor.current)
        TextButton(onClick = { send(UiEvent.Tap(button.action)) }, colors = colors) { Text(button.label) }
        return
    }
    IconButton(
        onClick = { send(UiEvent.Tap(button.action)) },
        modifier = Modifier.semantics { contentDescription = button.label },
    ) {
        Text(glyph, fontFamily = Symbols, fontSize = ICON_SIZE)
    }
}

/**
 * A bar's `overflow` (TCH-2): a ⋯ button opening a menu of text labels, nothing when empty. The presenter decides
 * what overflows; this only draws it.
 */
@Composable
internal fun OverflowMenu(
    buttons: List<Button>,
    send: (UiEvent) -> Unit,
) {
    if (buttons.isEmpty()) return
    var open by remember { mutableStateOf(false) }
    val name = tr("More actions")
    Box {
        IconButton(onClick = { open = true }, modifier = Modifier.semantics { contentDescription = name }) {
            val glyph = LocalChrome.current.icons["more_horiz"]
            if (glyph != null) Text(glyph, fontFamily = Symbols, fontSize = ICON_SIZE) else Text("⋯")
        }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            buttons.forEach { button ->
                DropdownMenuItem(
                    text = { Text(button.label) },
                    leadingIcon = button.icon?.let { { Glyph(it) } },
                    onClick = {
                        open = false
                        send(UiEvent.Tap(button.action))
                    },
                )
            }
        }
    }
}

private val ICON_SIZE = 24.sp

/** The top bar in the theme's chrome group (dark in Dail Light, as on the desktop). */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun chromeBar(chrome: Chrome): TopAppBarColors {
    if (chrome.roles.isEmpty()) return TopAppBarDefaults.topAppBarColors()
    return TopAppBarDefaults.topAppBarColors(
        containerColor = chrome.role("base"),
        titleContentColor = chrome.role("text_strong"),
        navigationIconContentColor = chrome.role("text_strong"),
        actionIconContentColor = chrome.role("text_strong"),
    )
}

/**
 * The version, then a row per bundled work's licence, as the desktop's About. A tapped row's page replaces the
 * list; the top bar carries its name and Back.
 */
@Composable
private fun AboutScreen(
    about: About,
    send: (UiEvent) -> Unit,
    modifier: Modifier,
) {
    about.page?.let { page ->
        LazyColumn(modifier.fillMaxSize().padding(horizontal = 16.dp)) {
            item { Text(page.text, Modifier.padding(vertical = 8.dp), style = MaterialTheme.typography.labelSmall) }
        }
        return
    }
    LazyColumn(modifier.fillMaxSize()) {
        // The title is in the top bar beside its close: `× About dail (<version>)` (MISC-13).
        item { Text(about.text, Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) }
        items(about.pages, key = { it.label }) { page ->
            Text(
                page.label,
                Modifier
                    .fillMaxWidth()
                    .clickable { send(UiEvent.Tap(page.action)) }
                    .padding(horizontal = 16.dp, vertical = 14.dp),
                style = MaterialTheme.typography.bodyLarge,
            )
            HorizontalDivider()
        }
        item {
            // Our own page, in the browser (STORE-19).
            val uri = LocalUriHandler.current
            Text(
                about.privacy.label,
                Modifier
                    .fillMaxWidth()
                    .clickable { runCatching { uri.openUri(about.privacy.url) } }
                    .padding(horizontal = 16.dp, vertical = 14.dp),
                style = MaterialTheme.typography.bodyLarge,
            )
        }
    }
}

/**
 * Why nothing can be shown, and the two ways out (STORE-5): *Restart* and *Copy diagnostics*.
 * Its strings are Android resources, not frame labels, because Rust may be dead here.
 */
@Composable
private fun FailedScreen(
    onRestart: () -> Unit,
    onCopy: () -> Unit,
) {
    Box(Modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
        Column(horizontalAlignment = Alignment.CenterHorizontally) {
            Text(stringResource(R.string.failed_title), style = MaterialTheme.typography.titleLarge)
            Text(
                stringResource(R.string.failed_body),
                modifier = Modifier.padding(top = 12.dp, bottom = 24.dp),
                style = MaterialTheme.typography.bodyMedium,
            )
            Row {
                TextButton(onClick = onCopy) { Text(stringResource(R.string.failed_copy)) }
                androidx.compose.material3.Button(onClick = onRestart, modifier = Modifier.padding(start = 8.dp)) {
                    Text(stringResource(R.string.failed_restart))
                }
            }
        }
    }
}
