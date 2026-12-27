package io.github.brpjerry.coversync.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ProvideTextStyle
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.hideFromAccessibility
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import coil3.compose.AsyncImage
import io.github.brpjerry.coversync.Album
import io.github.brpjerry.coversync.Now
import io.github.brpjerry.coversync.PlayerModel
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.cover
import kotlinx.coroutines.delay

/** What plays, along the bottom. It opens Now playing. */
@Composable
fun PlayerBar(player: PlayerModel, now: Now, modifier: Modifier = Modifier) = Surface(
    { player.open(true) },
    modifier.widthIn(max = 560.dp).fillMaxWidth(),
    shape = RoundedCornerShape(14.dp),
    color = MaterialTheme.colorScheme.surfaceContainerHigh,
    border = edge,
    shadowElevation = 6.dp,
) {
    val album by player.album.collectAsStateWithLifecycle()
    val waiting by player.waiting.collectAsStateWithLifecycle()
    val position by position(player, now)
    val accent = tones(album?.color).accent
    Row(
        Modifier
            .drawBehind {
                val line = 2.dp.toPx()
                val played = if (now.duration > 0) position.toFloat() / now.duration else 0f
                drawRect(accent, topLeft = Offset(0f, size.height - line), size = Size(size.width * played, line))
            }
            .padding(start = 8.dp, top = 8.dp, end = 4.dp, bottom = 8.dp),
        Arrangement.spacedBy(12.dp),
        Alignment.CenterVertically,
    ) {
        SmallCover(album, 44.dp)
        Column(Modifier.weight(1f)) {
            Text(now.track.title, fontSize = 14.sp, lineHeight = 19.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(
                if (waiting) WAITING else now.track.artist,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        }
        Row {
            IconButton(player::previous) { Icon(painterResource(R.drawable.ic_previous), "Previous", Modifier.size(22.dp)) }
            IconButton(player::toggle) { PlayIcon(now.playing, 24.dp) }
            IconButton(player::next) { Icon(painterResource(R.drawable.ic_next), "Next", Modifier.size(22.dp)) }
        }
    }
}

/** What the mini player takes of the page's bottom, with Android's own bar. The page leaves that clear. */
val LocalPlayerRoom = compositionLocalOf { 0.dp }

/** The mini player along the bottom of any [page], and Now playing over it once that's open. [onAlbum] opens an album from there. */
@Composable
fun WithPlayer(player: PlayerModel, onAlbum: (Album) -> Unit, page: @Composable () -> Unit) = Box {
    val now by player.now.collectAsStateWithLifecycle()
    val open by player.open.collectAsStateWithLifecycle()
    var height by remember { mutableIntStateOf(0) }
    // The search's keyboard goes.
    val focus = LocalFocusManager.current
    LaunchedEffect(open) { if (open) focus.clearFocus() }

    val room = if (now == null) 0.dp else with(LocalDensity.current) { height.toDp() }
    CompositionLocalProvider(LocalPlayerRoom provides room) {
        Box(if (open) Modifier.semantics { hideFromAccessibility() } else Modifier) { page() }
    }
    ProvideTextStyle(LocalTextStyle.current.copy(letterSpacing = 0.sp)) {
        now?.let {
            Box(
                Modifier.align(Alignment.BottomCenter).fillMaxWidth().onSizeChanged { size -> height = size.height }
                    .background(Brush.verticalGradient(0f to Color.Transparent, 0.4f to MaterialTheme.colorScheme.background))
                    // It stays behind the keyboard, which leaves little room as it is.
                    .windowInsetsPadding(WindowInsets.systemBars.union(WindowInsets.displayCutout).only(WindowInsetsSides.Bottom + WindowInsetsSides.Horizontal))
                    .padding(start = 12.dp, top = 12.dp, end = 12.dp, bottom = 8.dp),
                Alignment.Center,
            ) {
                PlayerBar(player, it)
            }
        }
        AnimatedVisibility(open, enter = slideInVertically { it }, exit = slideOutVertically { it }) { PlayingScreen(player, onAlbum) }
    }
}

const val WAITING = "Waiting for the server"

@Composable
fun PlayIcon(playing: Boolean, size: Dp, words: String? = if (playing) "Pause" else "Play") =
    Icon(painterResource(if (playing) R.drawable.ic_pause else R.drawable.ic_play), words, Modifier.size(size))

/** An album's cover, small, or a disc if it has none or the Library no longer has the album. */
@Composable
fun SmallCover(album: Album?, size: Dp) {
    val tones = tones(album?.color)
    Box(Modifier.size(size).clip(RoundedCornerShape(8.dp)).background(tones.shade), Alignment.Center) {
        val cover = album?.cover()
        if (cover == null) Icon(painterResource(R.drawable.ic_disc), null, Modifier.size(size / 2), tones.accent.copy(alpha = 0.5f))
        // Scaled to this size, as the grid's picture drawn this small looks jagged.
        else AsyncImage(cover, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
    }
}

/** Follows how far into the track it is, in steps that a bar this fine can show. */
@Composable
fun position(player: PlayerModel, now: Now, step: Long = 500) = produceState(player.position(), now) {
    do {
        value = player.position()
        delay(step)
    } while (now.playing)
}

/** Marks what plays, as the web UI's bars do. They're still: moving ones redraw the screen all the time. */
@Composable
fun PlayingMark(color: Color, modifier: Modifier = Modifier) = Row(
    modifier.height(14.dp).semantics { contentDescription = "Current track" },
    Arrangement.spacedBy(2.5.dp),
    Alignment.Bottom,
) {
    for (height in listOf(0.6f, 1f, 0.4f)) {
        Box(Modifier.width(3.dp).fillMaxHeight(height).background(color, RoundedCornerShape(2.dp)))
    }
}

/** [PlayingMark] on a cover. */
@Composable
fun PlayingBadge(size: Dp, modifier: Modifier = Modifier) =
    Box(modifier.size(size).background(Color.Black.copy(alpha = 0.75f), RoundedCornerShape(8.dp)), Alignment.Center) { PlayingMark(Color.White) }
