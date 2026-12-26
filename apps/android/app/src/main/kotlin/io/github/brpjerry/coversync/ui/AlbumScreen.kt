package io.github.brpjerry.coversync.ui

import android.os.Build
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ColorMatrix
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import coil3.compose.AsyncImage
import io.github.brpjerry.coversync.Album
import io.github.brpjerry.coversync.Entry
import io.github.brpjerry.coversync.Files
import io.github.brpjerry.coversync.Now
import io.github.brpjerry.coversync.PlayerModel
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.Track
import io.github.brpjerry.coversync.cover
import io.github.brpjerry.coversync.discs
import io.github.brpjerry.coversync.duration
import io.github.brpjerry.coversync.longDuration
import io.github.brpjerry.coversync.quality
import io.github.brpjerry.coversync.span
import io.github.brpjerry.coversync.tracks
import io.github.brpjerry.coversync.unplacedWords
import io.github.brpjerry.coversync.words

/** Digits as wide as each other, for columns of them. */
val NUMBERS
    @Composable get() = LocalTextStyle.current.copy(fontFeatureSettings = "tnum")

/** An album and its tracks. [cover] is put on its cover, which grows out of the grid's. */
@Composable
fun AlbumScreen(album: Album, files: Files, player: PlayerModel, cover: Modifier, onBack: () -> Unit) {
    val insets = WindowInsets.safeDrawing.asPaddingValues()
    val direction = LocalLayoutDirection.current
    val width = LocalWindowInfo.current.containerDpSize.width
    val wide = width >= 560.dp
    val side = if (wide) maxOf(28.dp, (width - 880.dp) / 2) else 20.dp
    val line = Modifier.padding(
        start = maxOf(insets.calculateStartPadding(direction) + 12.dp, side),
        end = maxOf(insets.calculateEndPadding(direction) + 12.dp, side),
    )
    val discs = remember(album) { album.discs() }
    val here = album.tracks.count { it.id in files.tracks }
    val now by player.now.collectAsStateWithLifecycle()
    val list = rememberLazyListState()
    var coverHeight by remember { mutableIntStateOf(Int.MAX_VALUE) }
    val scrolled by remember {
        derivedStateOf { list.firstVisibleItemIndex > 0 || list.firstVisibleItemScrollOffset > coverHeight }
    }

    Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
        LazyColumn(state = list, contentPadding = PaddingValues(bottom = maxOf(insets.calculateBottomPadding(), LocalPlayerRoom.current) + 32.dp)) {
            item {
                Box {
                    Backdrop(album)
                    Hero(
                        album, here, wide,
                        cover.onSizeChanged { coverHeight = it.height },
                        line.padding(top = insets.calculateTopPadding() + 68.dp, bottom = 14.dp),
                    )
                }
            }
            item {
                val current = album.tracks.any { it.id == now?.track?.track }
                AlbumActions(player, album, current, playing = current && now?.playing == true, line.padding(bottom = 10.dp))
            }
            for (disc in discs) {
                if (discs.size > 1) item { DiscHeading(disc.label, line) }
                items(disc.rows) { row ->
                    when (row) {
                        is Entry.Song -> TrackRow(album, row, away = here > 0 && row.track.id !in files.tracks, player, now, line)
                        is Entry.Missing -> MissingRow(
                            span(row.from, row.to),
                            if (row.from == row.to) "Missing" else "${tracks(row.to - row.from + 1)} missing",
                            line,
                        )
                    }
                }
                if (disc.rows.isEmpty()) item { MissingRow("–", "Missing disc", line) }
            }
            album.incomplete?.unplacedWords()?.let { item { MissingRow("–", "Missing $it", line) } }
        }
        TopBar(album.title, scrolled, insets, onBack)
    }
}

/** The way back, with the album's title once its own scrolls away. */
@Composable
private fun TopBar(title: String, scrolled: Boolean, insets: PaddingValues, onBack: () -> Unit) {
    val shown by animateFloatAsState(if (scrolled) 1f else 0f)
    val direction = LocalLayoutDirection.current
    Row(
        Modifier.fillMaxWidth()
            .background(MaterialTheme.colorScheme.background.copy(alpha = 0.96f * shown))
            .padding(
                start = insets.calculateStartPadding(direction) + 12.dp,
                top = insets.calculateTopPadding() + 8.dp,
                end = insets.calculateEndPadding(direction) + 20.dp,
                bottom = 8.dp,
            ),
        Arrangement.spacedBy(12.dp),
        Alignment.CenterVertically,
    ) {
        RoundButton(
            R.drawable.ic_back, "Back", onBack,
            color = Color.Black.copy(alpha = 0.35f), contentColor = Color.White, border = null,
        )
        if (shown > 0f) {
            Text(title, Modifier.alpha(shown), fontSize = 17.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

/** The cover's colors, blurred and fading into the page. */
@Composable
private fun Backdrop(album: Album) {
    val background = MaterialTheme.colorScheme.background
    val saturated = remember { ColorFilter.colorMatrix(ColorMatrix().apply { setToSaturation(1.4f) }) }
    Box(Modifier.fillMaxWidth().height(440.dp).clipToBounds().background(tones(album.color).shade)) {
        // Android 11 can't blur: there it's the album's color alone.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            AsyncImage(
                album.cover(), null,
                Modifier.fillMaxSize().scale(1.3f).blur(48.dp).alpha(0.55f),
                contentScale = ContentScale.Crop, colorFilter = saturated,
            )
        }
        Box(Modifier.fillMaxSize().background(Brush.verticalGradient(0.2f to Color.Transparent, 1f to background)))
    }
}

/** The cover and what the album is, beside it where there's room. */
@Composable
private fun Hero(album: Album, here: Int, wide: Boolean, cover: Modifier, modifier: Modifier) {
    if (wide) {
        Row(modifier.fillMaxWidth(), Arrangement.spacedBy(28.dp), Alignment.Bottom) {
            CoverImage(album, Modifier.width(232.dp).then(cover), corner = 18.dp, large = true)
            Facts(album, here, Modifier.weight(1f))
        }
    } else {
        Column(modifier.fillMaxWidth(), Arrangement.spacedBy(24.dp)) {
            CoverImage(album, Modifier.fillMaxWidth(0.72f).then(cover), corner = 18.dp, large = true)
            Facts(album, here)
        }
    }
}

@Composable
private fun Facts(album: Album, here: Int, modifier: Modifier = Modifier) = Column(modifier) {
    val colors = MaterialTheme.colorScheme
    val tones = tones(album.color)
    Text(
        album.tracks.firstOrNull()?.quality() ?: album.format,
        color = tones.accent, fontSize = 13.sp, fontWeight = FontWeight.SemiBold,
    )
    Text(
        album.title,
        Modifier.padding(top = 4.dp).semantics { heading() },
        fontSize = 28.sp, lineHeight = 32.sp, fontWeight = FontWeight.Bold, letterSpacing = (-0.02).em,
        style = LocalTextStyle.current.copy(lineBreak = LineBreak.Heading),
    )
    Text(album.artist, Modifier.padding(top = 4.dp), color = colors.onSurface.copy(alpha = 0.85f), fontSize = 18.sp, lineHeight = 24.sp, fontWeight = FontWeight.Medium)
    Text(
        listOfNotNull(album.year?.toString(), album.genre, tracks(album.tracks.size), longDuration(album.duration))
            // Each on one line.
            .joinToString("  ·  ") { it.replace(' ', '\u00A0') },
        Modifier.padding(top = 8.dp),
        color = colors.onSurfaceVariant, fontSize = 14.sp, lineHeight = 20.sp,
    )
    if (here < album.tracks.size) {
        Fact(hereWords(here, album.tracks.size), colors.onSurfaceVariant) { HereMark(here, album.tracks.size, tones.accent, it) }
    }
    album.incomplete?.let {
        Fact(it.words(), warning) { modifier -> Icon(painterResource(R.drawable.ic_alert), null, modifier, warning) }
    }
}

@Composable
private fun Fact(text: String, color: Color, icon: @Composable (Modifier) -> Unit) = Row(
    Modifier.padding(top = 10.dp),
    Arrangement.spacedBy(8.dp),
) {
    icon(Modifier.padding(top = 1.dp).size(18.withText))
    Text(text, color = color, fontSize = 14.sp, lineHeight = 20.sp)
}

@Composable
private fun DiscHeading(label: String, modifier: Modifier) = Text(
    label,
    modifier.padding(top = 20.dp, bottom = 6.dp).semantics { heading() },
    color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 14.sp, fontWeight = FontWeight.SemiBold,
)

@Composable
private fun TrackRow(album: Album, row: Entry.Song, away: Boolean, player: PlayerModel, now: Now?, modifier: Modifier) {
    val colors = MaterialTheme.colorScheme
    val track: Track = row.track
    val current = track.id == now?.track?.track
    val accent = tones(album.color).accent
    Line(
        "${row.number}",
        Modifier.clickable(onClickLabel = if (current && now.playing) "Pause" else "Play") {
            if (current) player.toggle() else player.play(album, track)
        }.then(modifier),
        mark = accent.takeIf { current && now.playing },
    ) {
        Column(Modifier.weight(1f)) {
            Text(track.title, color = if (current) accent else colors.onBackground, fontSize = 16.sp, lineHeight = 21.sp, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis)
            if (track.artist != album.artist) {
                Text(track.artist, color = colors.onSurfaceVariant, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        if (away) Icon(painterResource(R.drawable.ic_cloud), "Not on this phone", Modifier.size(18.withText), colors.outline)
        Text(duration(track.duration), color = colors.outline, fontSize = 14.sp, style = NUMBERS)
        TrackMenu(player, album, track)
    }
}

@Composable
private fun MissingRow(number: String, text: String, modifier: Modifier) = Line(number, modifier) {
    Text(text, color = MaterialTheme.colorScheme.outline, fontSize = 15.sp)
}

@Composable
private fun Line(number: String, modifier: Modifier, mark: Color? = null, content: @Composable RowScope.() -> Unit) = Row(
    modifier.fillMaxWidth().defaultMinSize(minHeight = 52.dp).padding(vertical = 8.dp),
    Arrangement.spacedBy(12.dp),
    Alignment.CenterVertically,
) {
    if (mark != null) {
        Box(Modifier.widthIn(min = 28.dp), Alignment.Center) { PlayingMark(mark) }
    } else {
        Text(
            number,
            Modifier.widthIn(min = 28.dp),
            color = MaterialTheme.colorScheme.outline, fontSize = 14.sp, textAlign = TextAlign.Center, style = NUMBERS,
        )
    }
    content()
}
