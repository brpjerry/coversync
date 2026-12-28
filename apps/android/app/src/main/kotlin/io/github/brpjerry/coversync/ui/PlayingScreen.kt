package io.github.brpjerry.coversync.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.Crossfade
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.SliderState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.media3.common.Player
import io.github.brpjerry.coversync.Album
import io.github.brpjerry.coversync.Now
import io.github.brpjerry.coversync.PlayerModel
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.duration

/** The current track, its controls, and the queue in the cover's place. */
@Composable
fun PlayingScreen(player: PlayerModel, onAlbum: (Album) -> Unit) {
    val now = player.now.collectAsStateWithLifecycle().value ?: return
    val album by player.album.collectAsStateWithLifecycle()
    var queue by rememberSaveable { mutableStateOf(false) }
    val tones = tones(album?.color)
    val background = MaterialTheme.colorScheme.background
    val window = LocalWindowInfo.current.containerDpSize

    BackHandler { if (queue) queue = false else player.open(false) }

    val picture = @Composable { modifier: Modifier ->
        Crossfade(queue, modifier) { shown ->
            if (shown) {
                QueueList(player, now, tones.accent)
            } else {
                Box(Modifier.fillMaxSize(), Alignment.Center) {
                    album?.let { CoverImage(it, corner = 18.dp, large = true) } ?: SmallCover(null, 200.dp)
                }
            }
        }
    }
    val top = @Composable {
        Row(Modifier.fillMaxWidth(), Arrangement.SpaceBetween) {
            RoundButton(R.drawable.ic_down, "Close", { player.open(false) })
            RoundButton(
                R.drawable.ic_queue, "Queue", { queue = !queue },
                Modifier.semantics { stateDescription = if (queue) "Shown" else "Hidden" },
                contentColor = if (queue) tones.accent else MaterialTheme.colorScheme.onSurface,
            )
        }
    }
    Surface(Modifier.fillMaxSize(), color = background) {
        Box(Modifier.background(Brush.verticalGradient(0f to tones.shade, 0.7f to background)).safeDrawingPadding()) {
            if (window.width > window.height) {
                Row(Modifier.fillMaxSize().padding(horizontal = 20.dp, vertical = 12.dp), Arrangement.spacedBy(28.dp)) {
                    picture(Modifier.weight(0.8f))
                    Column(Modifier.weight(1f)) {
                        top()
                        Column(Modifier.weight(1f).verticalScroll(rememberScrollState()), Arrangement.Center) {
                            Controls(player, now, album, tones, onAlbum)
                        }
                    }
                }
            } else {
                Column(Modifier.fillMaxSize().padding(horizontal = 20.dp, vertical = 8.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    top()
                    picture(Modifier.weight(1f).padding(vertical = 16.dp))
                    Column(Modifier.widthIn(max = 560.dp)) { Controls(player, now, album, tones, onAlbum) }
                }
            }
        }
    }
}

@Composable
private fun ColumnScope.Controls(player: PlayerModel, now: Now, album: Album?, tones: Tones, onAlbum: (Album) -> Unit) {
    val colors = MaterialTheme.colorScheme
    val waiting by player.waiting.collectAsStateWithLifecycle()
    Text(now.track.title, fontSize = 22.sp, lineHeight = 28.sp, fontWeight = FontWeight.Bold, maxLines = 2, overflow = TextOverflow.Ellipsis)
    Text(now.track.artist, color = colors.onSurface.copy(alpha = 0.85f), fontSize = 16.sp, lineHeight = 22.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    Text(
        now.track.album,
        if (album != null) Modifier.clickable(onClickLabel = "Open the album") { onAlbum(album) } else Modifier,
        color = colors.onSurfaceVariant, fontSize = 14.sp, lineHeight = 20.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
    )
    SeekBar(player, now, tones.accent, waiting)
    Row(Modifier.fillMaxWidth().padding(top = 4.dp, bottom = 8.dp), Arrangement.SpaceBetween, Alignment.CenterVertically) {
        Mode(R.drawable.ic_shuffle, "Shuffle", if (now.shuffle) "On" else "Off", now.shuffle, tones.accent, player::shuffle)
        IconButton(player::previous, Modifier.size(56.dp)) { Icon(painterResource(R.drawable.ic_previous), "Previous", Modifier.size(28.dp)) }
        Surface(player::toggle, Modifier.size(68.dp), shape = CircleShape, color = colors.onBackground, contentColor = colors.background) {
            Box(contentAlignment = Alignment.Center) { PlayIcon(now.playing, 30.dp) }
        }
        IconButton(player::next, Modifier.size(56.dp)) { Icon(painterResource(R.drawable.ic_next), "Next", Modifier.size(28.dp)) }
        val one = now.repeat == Player.REPEAT_MODE_ONE
        val repeats = now.repeat != Player.REPEAT_MODE_OFF
        Mode(
            if (one) R.drawable.ic_repeat_one else R.drawable.ic_repeat,
            "Repeat",
            if (one) "This track" else if (repeats) "The queue" else "Off",
            repeats, tones.accent, player::repeat,
        )
    }
}

@Composable
private fun Mode(icon: Int, name: String, state: String, on: Boolean, accent: Color, onClick: () -> Unit) =
    IconButton(onClick, Modifier.size(48.dp).semantics { stateDescription = state }) {
        Icon(painterResource(icon), name, Modifier.size(22.dp), if (on) accent else MaterialTheme.colorScheme.outline)
    }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun SeekBar(player: PlayerModel, now: Now, accent: Color, waiting: Boolean) {
    val position by position(player, now, step = 250)
    // Where the thumb is held.
    var held by remember { mutableStateOf<Float?>(null) }
    val length = now.duration.coerceAtLeast(1).toFloat()
    val at = held ?: position.toFloat()
    val colors = SliderDefaults.colors(
        thumbColor = accent, activeTrackColor = accent, inactiveTrackColor = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.16f),
    )
    val slider = remember(length) { SliderState(at.coerceAtMost(length), trackRange = 0f..length) }
    slider.value = at.coerceAtMost(length)
    Slider(
        slider,
        { held = it },
        Modifier.fillMaxWidth().height(36.dp).padding(top = 6.dp).semantics { contentDescription = "Position" },
        onValueChangeFinished = {
            held?.let { player.seekTo(it.toLong()) }
            held = null
        },
        colors = colors,
        thumb = { Box(Modifier.size(14.dp).background(accent, CircleShape)) },
        track = { SliderDefaults.Track(it, Modifier.height(4.dp), colors = colors, drawStopIndicator = null, thumbTrackGapSize = 0.dp) },
    )
    Row(Modifier.fillMaxWidth(), Arrangement.SpaceBetween) {
        val style = NUMBERS
        val color = MaterialTheme.colorScheme.onSurfaceVariant
        Text(duration(at.toLong()), color = color, fontSize = 13.sp, style = style)
        if (waiting) Text(WAITING, color = color, fontSize = 13.sp)
        Text(duration(now.duration), color = color, fontSize = 13.sp, style = style)
    }
}
