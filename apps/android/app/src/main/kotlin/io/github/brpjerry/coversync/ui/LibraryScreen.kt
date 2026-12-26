package io.github.brpjerry.coversync.ui

import android.text.format.DateUtils
import android.view.accessibility.AccessibilityManager
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.getSystemService
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.brpjerry.coversync.Album
import io.github.brpjerry.coversync.Check
import io.github.brpjerry.coversync.LibraryModel
import io.github.brpjerry.coversync.MainModel
import io.github.brpjerry.coversync.PlayerModel
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.Shown
import io.github.brpjerry.coversync.Trouble
import io.github.brpjerry.coversync.albums
import io.github.brpjerry.coversync.count
import io.github.brpjerry.coversync.valueLabel
import io.github.brpjerry.coversync.words
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.drop

/** The search bar's height, and the room above and below it. */
private val BAR = 48.dp
private val BAR_ROOM = 8.dp

/** The Library's albums. [cover] is put on each album's cover, for it to grow into the album's page. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun LibraryScreen(
    model: MainModel,
    library: LibraryModel,
    grid: LazyGridState,
    player: PlayerModel,
    cover: @Composable (String) -> Modifier,
    onOpen: (Album) -> Unit,
    onMenu: () -> Unit,
    onSync: () -> Unit,
) {
    val shown by library.shown.collectAsStateWithLifecycle()
    val playing = player.now.collectAsStateWithLifecycle().value?.playing == true
    val current by player.album.collectAsStateWithLifecycle()
    val loaded by library.loaded.collectAsStateWithLifecycle()
    val here by library.here.collectAsStateWithLifecycle()
    val filters by library.filters.collectAsStateWithLifecycle()
    val storageAllowed by model.storageAllowed.collectAsStateWithLifecycle()

    // Another search, sort or filter starts at the top again.
    LaunchedEffect(Unit) {
        snapshotFlow { Triple(library.query.text.toString(), filters, shown?.sort) }.drop(1).collect { grid.scrollToItem(0) }
    }

    // The keyboard goes once the results are looked through.
    val focus = LocalFocusManager.current
    LaunchedEffect(grid.isScrollInProgress) { if (grid.isScrollInProgress) focus.clearFocus() }

    val insets = WindowInsets.safeDrawing.asPaddingValues()
    val direction = LocalLayoutDirection.current
    val sides = PaddingValues(
        start = insets.calculateStartPadding(direction) + 16.dp,
        end = insets.calculateEndPadding(direction) + 16.dp,
    )
    val phones = phonesWide(LocalWindowInfo.current.containerDpSize.width)
    val choice = columnChoice(phones)
    val columns = (library.columns.collectAsStateWithLifecycle().value * phones).roundToInt().coerceIn(choice)
    // Smaller albums stand closer, with smaller text: from 14 dp and sp down to 10 and 12.
    val dense = columns / phones
    val gap = (18 - 2 * dense).dp
    val needs = shown?.catalog?.appearance?.filters.orEmpty().any { it.id == "attention" && !filters[it.id].isNullOrEmpty() }

    // The search row makes room for the albums, unless it's in use. TalkBack finds only what's in sight.
    var focused by remember { mutableStateOf(false) }
    val density = LocalDensity.current
    val accessibility = LocalContext.current.getSystemService<AccessibilityManager>()!!
    val stays = { focused || library.query.text.isNotEmpty() || !grid.canScrollBackward }
    val row = remember(density) {
        Leaving(with(density) { (BAR + BAR_ROOM * 2).toPx() }) { stays() || accessibility.isTouchExplorationEnabled }
    }
    LaunchedEffect(row) { snapshotFlow(stays).collectLatest { if (it) row.settle(0f) } }

    val top = insets.calculateTopPadding() + BAR + BAR_ROOM * 2
    val content = with(density) { Offset(sides.calculateLeftPadding(direction).toPx(), top.toPx()) }
    Box(Modifier.fillMaxSize()) {
        LazyVerticalGrid(
            GridCells.Fixed(columns),
            Modifier.fillMaxSize().nestedScroll(row)
                .pinched(grid, columns, choice, content) { library.setColumns(it / phones) },
            grid,
            PaddingValues(
                start = sides.calculateStartPadding(direction),
                end = sides.calculateEndPadding(direction),
                top = top,
                bottom = maxOf(insets.calculateBottomPadding(), LocalPlayerRoom.current) + 24.dp,
            ),
            verticalArrangement = Arrangement.spacedBy(gap + 8.dp),
            horizontalArrangement = Arrangement.spacedBy(gap),
        ) {
            item(span = { GridItemSpan(maxLineSpan) }, contentType = "controls") {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    shown?.let { Controls(library, it) }
                    if (!storageAllowed) StorageNotice(onSync)
                    TroubleLine(library, onSync)
                }
            }
            val now = shown
            if (now == null) {
                if (loaded) item(span = { GridItemSpan(maxLineSpan) }) { Waiting(library) }
            } else if (now.albums.isEmpty()) {
                item(span = { GridItemSpan(maxLineSpan) }) { Nothing(library, now) }
            }
            items(now?.albums.orEmpty(), key = { it.id }, contentType = { ALBUM }) { album ->
                val plays = playing && album.id == current?.id
                AlbumCard(album, here[album.id] ?: 0, needs, plays, dense, gap, cover(album.id)) { onOpen(album) }
            }
        }

        val background = MaterialTheme.colorScheme.background
        Row(
            Modifier.fillMaxWidth()
                // What's left of it is behind the status bar.
                .graphicsLayer { translationY = -row.gone * (BAR + BAR_ROOM * 2).toPx() }
                .background(Brush.verticalGradient(0.86f to background, 1f to Color.Transparent))
                .graphicsLayer { alpha = 1 - row.gone }
                .onFocusChanged { focused = it.hasFocus }
                .padding(sides)
                .padding(top = insets.calculateTopPadding() + BAR_ROOM, bottom = BAR_ROOM * 2),
            Arrangement.spacedBy(10.dp),
        ) {
            RoundButton(R.drawable.ic_menu, "Menu", onMenu)
            SearchField(library.query, "Search", Modifier.weight(1f))
            SyncButton(model, onSync)
        }
    }
}

/** Whether something keeps this phone from syncing that the Sync page can solve. */
@Composable
fun needsLook(model: MainModel): Boolean {
    val storageAllowed by model.storageAllowed.collectAsStateWithLifecycle()
    val emptied by model.emptied.collectAsStateWithLifecycle()
    val cardOut by model.cardOut.collectAsStateWithLifecycle()
    val check by model.check.collectAsStateWithLifecycle()
    return !storageAllowed || cardOut || emptied || check is Check.Failed || check == Check.Refused
}

/** To the Sync page, with a sync's progress around it, or a dot when something there needs a look. */
@Composable
private fun SyncButton(model: MainModel, onClick: () -> Unit) {
    val running by model.running.collectAsStateWithLifecycle()
    val words = running?.words(LocalContext.current)
    val dot = needsLook(model)
    Box {
        RoundButton(R.drawable.ic_sync, words?.title ?: if (dot) "Sync, needs attention" else "Sync", onClick)
        val ring = Modifier.size(BAR)
        when {
            words == null -> if (dot) Dot(Modifier.align(Alignment.TopEnd))
            words.fraction == null -> CircularProgressIndicator(ring.clearAndSetSemantics {}, strokeWidth = 2.5.dp)
            else -> CircularProgressIndicator({ words.fraction }, ring.clearAndSetSemantics {}, strokeWidth = 2.5.dp)
        }
    }
}

/** The sort, the filters and what they leave. */
@Composable
private fun Controls(library: LibraryModel, shown: Shown) {
    val filters by library.filters.collectAsStateWithLifecycle()
    var sorting by remember { mutableStateOf(false) }
    var filtering by rememberSaveable { mutableStateOf(false) }
    val tags = shown.catalog.appearance.filters
    val picked = tags.flatMap { tag -> filters[tag.id].orEmpty().map { tag to it } }

    FlowRow(Modifier, Arrangement.spacedBy(8.dp), Arrangement.spacedBy(4.dp), Alignment.CenterVertically) {
        shown.sort?.let { sort ->
            Box {
                Pill({ sorting = true }, Modifier.semantics { contentDescription = "Sort by ${sort.label}" }) {
                    PillIcon(R.drawable.ic_sort)
                    PillText(sort.label)
                }
                DropdownMenu(sorting, { sorting = false }) {
                    for (other in shown.catalog.appearance.sorts) {
                        DropdownMenuItem(
                            { Text(other.label) },
                            {
                                sorting = false
                                library.sortBy(other.id)
                            },
                            trailingIcon = { if (other == sort) Icon(painterResource(R.drawable.ic_check), "In use", Modifier.size(20.dp)) },
                        )
                    }
                }
            }
        }
        if (tags.isNotEmpty()) {
            Pill({ filtering = true }) {
                PillIcon(R.drawable.ic_filter)
                PillText("Filter")
            }
        }
        for ((tag, value) in picked) {
            val label = valueLabel(value)
            Pill(
                { library.toggle(tag.id, value) },
                Modifier.semantics { contentDescription = "Remove ${tag.label}: $label" },
                on = true,
            ) {
                PillText(if (value.isEmpty()) "${tag.label}: $label" else label, Modifier.weight(1f, fill = false))
                PillIcon(R.drawable.ic_close, 14)
            }
        }
        if (picked.size > 1) TextButton(library::clearFilters) { Text("Clear all") }
    }
    val all = shown.catalog.albums.size
    Note(if (shown.albums.size == all) albums(all) else "${count(shown.albums.size.toULong())} of ${albums(all)}")

    if (filtering) FilterSheet(library) { filtering = false }
}

@Composable
private fun PillIcon(icon: Int, size: Int = 18) = Icon(painterResource(icon), null, Modifier.size(size.withText))

@Composable
private fun PillText(text: String, modifier: Modifier = Modifier) = Text(
    text, modifier,
    fontSize = 14.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis,
)

@Composable
private fun StorageNotice(onSync: () -> Unit) = Surface(
    onSync,
    shape = MaterialTheme.shapes.large,
    color = MaterialTheme.colorScheme.surfaceContainer,
    border = edge,
) {
    Column(Modifier.fillMaxWidth().padding(16.dp), Arrangement.spacedBy(4.dp)) {
        Text("Get the music on this phone", fontWeight = FontWeight.SemiBold)
        Note("Allow access to your files, and Coversync can sync your library here.")
    }
}

/** Since when the copy is as it is, while the server can't be asked. */
@Composable
private fun TroubleLine(library: LibraryModel, onSync: () -> Unit) {
    val trouble by library.trouble.collectAsStateWithLifecycle()
    val at by library.refreshedAt.collectAsStateWithLifecycle()
    val context = LocalContext.current
    if (trouble == null || at == 0L) return
    val why = when (trouble!!) {
        Trouble.OFFLINE -> "Offline."
        Trouble.SERVER -> "Can't reach the server."
        Trouble.REFUSED -> "This phone was removed from the server."
    }
    val day = if (DateUtils.isToday(at)) 0 else DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_ABBREV_MONTH
    val time = DateUtils.formatDateTime(context, at, DateUtils.FORMAT_SHOW_TIME or day)
    val refused = trouble == Trouble.REFUSED
    Row(
        if (refused) Modifier.clickable(role = Role.Button, onClick = onSync) else Modifier,
        Arrangement.spacedBy(8.dp),
        Alignment.CenterVertically,
    ) {
        val color = if (refused) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant
        Icon(painterResource(R.drawable.ic_cloud_off), null, Modifier.size(18.withText), color)
        Text("$why Last updated $time", style = MaterialTheme.typography.bodyMedium, color = color)
    }
}

/** Before the first answer from the server. */
@Composable
private fun Waiting(library: LibraryModel) {
    val trouble by library.trouble.collectAsStateWithLifecycle()
    when (trouble) {
        null -> Box(Modifier.fillMaxWidth().padding(top = 120.dp), Alignment.Center) { CircularProgressIndicator() }
        Trouble.OFFLINE -> Message("You're offline", "Your albums show up here once this phone has reached the server.")
        Trouble.SERVER -> Message("Can't reach the server", "Your albums show up here once this phone has reached it.")
        Trouble.REFUSED -> Message("This phone was removed from the server", "Pair it again in Sync.")
    }
}

/** No albums, and why. */
@Composable
private fun Nothing(library: LibraryModel, shown: Shown) {
    val filters by library.filters.collectAsStateWithLifecycle()
    val filtered = shown.catalog.appearance.filters.any { filters[it.id].orEmpty().isNotEmpty() }
    val query = library.query.text.trim()
    when {
        shown.catalog.albums.isEmpty() -> Message("Your library is empty", "Albums you import on the server show up here.")
        !filtered -> Message("Nothing matches “$query”", "Try an artist, album title, genre, or year.")
        else -> {
            Message(
                "No albums match these filters",
                if (query.isEmpty()) "Try removing some filters." else "No albums with these filters match “$query”.",
            ) { Pill(library::clearFilters) { PillText("Clear filters") } }
        }
    }
}

@Composable
private fun Message(title: String, text: String, action: @Composable () -> Unit = {}) = Column(
    Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 72.dp),
    Arrangement.spacedBy(8.dp),
    Alignment.CenterHorizontally,
) {
    Text(title, style = MaterialTheme.typography.titleLarge, textAlign = TextAlign.Center)
    Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
    action()
}

@Composable
private fun AlbumCard(
    album: Album, here: Int, needs: Boolean, playing: Boolean, dense: Float, gap: Dp, cover: Modifier, onClick: () -> Unit,
) = Column(
    Modifier.clickable(remember { MutableInteractionSource() }, indication = null, role = Role.Button, onClick = onClick),
) {
    val scale = LocalDensity.current.fontScale
    Box {
        CoverImage(album, cover, corner = gap)
        val inset = gap - 6.dp
        val badge = (34 - 3 * dense).dp
        if (needs) album.needs()?.let { NeedsBadge(it, dense * scale < 3.5f, Modifier.align(Alignment.TopStart).padding(inset)) }
        if (playing) PlayingBadge(badge, Modifier.align(Alignment.BottomStart).padding(inset))
        if (here < album.tracks.size) {
            HereBadge(here, album.tracks.size, Modifier.align(Alignment.BottomEnd).padding(inset), badge)
        }
    }
    // Large text gets a second line, or little of it would be left.
    val lines = if (scale > 1.3f) 2 else 1
    val size = 16 - dense
    val tight = dense > 3.5f
    Text(
        album.title,
        Modifier.padding(start = 2.dp, top = (12 - dense).dp),
        fontSize = size.sp, lineHeight = (size + 5).sp, fontWeight = FontWeight.SemiBold,
        maxLines = lines, overflow = TextOverflow.Ellipsis,
    )
    val year = SpanStyle(MaterialTheme.colorScheme.outline)
    Text(
        buildAnnotatedString {
            append(album.artist)
            // Of a year there'd be a digit or two.
            if (album.year != null && !tight) withStyle(year) { append(" · ${album.year}") }
        },
        Modifier.padding(start = 2.dp),
        fontSize = (size - 1).sp, lineHeight = (size + 4).sp, color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = if (tight) 1 else lines, overflow = TextOverflow.Ellipsis,
    )
}

/** What an album lacks: the tag if it's one, else how many, and tracks. */
private fun Album.needs(): String? {
    val missing = attention?.missing.orEmpty().size
    val tag = filterValues["attention"].orEmpty().firstOrNull().takeIf { missing == 1 }
    return listOfNotNull(tag ?: "$missing missing".takeIf { missing > 0 }, "Incomplete".takeIf { incomplete != null })
        .joinToString(" · ").ifEmpty { null }
}

@Composable
private fun NeedsBadge(text: String, inWords: Boolean, modifier: Modifier) = Row(
    modifier.clip(CircleShape).background(Color(0xE6141006)).padding(start = 6.dp, end = if (inWords) 9.dp else 6.dp)
        .padding(vertical = if (inWords) 3.dp else 6.dp),
    Arrangement.spacedBy(5.dp),
    Alignment.CenterVertically,
) {
    val color = Color(0xFFFBCA74)
    Icon(painterResource(R.drawable.ic_alert), text.takeIf { !inWords }, Modifier.size(14.dp), color)
    if (inWords) {
        Text(text, color = color, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}
