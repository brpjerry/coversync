package io.github.brpjerry.coversync.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.brpjerry.coversync.Album
import io.github.brpjerry.coversync.PlayerModel
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.Track

/** Plays an album, or puts it in the queue. [current] is whether a track of it is the current one, [playing] whether that plays. */
@Composable
fun AlbumActions(player: PlayerModel, album: Album, current: Boolean, playing: Boolean, modifier: Modifier) =
    FlowRow(modifier, Arrangement.spacedBy(8.dp), Arrangement.spacedBy(4.dp)) {
        Pill({ if (current) player.toggle() else player.play(album) }, on = true) {
            PlayIcon(playing, 16.withText, words = null)
            Words(if (playing) "Pause" else "Play")
        }
        Pill({ player.playNext(album, album.tracks) }) { Words("Play next") }
        Pill({ player.add(album, album.tracks) }) { Words("Add to queue") }
    }

@Composable
private fun Words(text: String) = Text(text, fontSize = 14.sp, fontWeight = FontWeight.Medium)

/** What else can be done with a track. */
@Composable
fun TrackMenu(player: PlayerModel, album: Album, track: Track) {
    var open by remember { mutableStateOf(false) }
    // Its dots line up with the page's edge.
    Box(Modifier.offset(x = 12.dp)) {
        IconButton({ open = true }, Modifier.size(40.dp)) {
            Icon(painterResource(R.drawable.ic_more), "More for ${track.title}", Modifier.size(18.dp), MaterialTheme.colorScheme.outline)
        }
        DropdownMenu(open, { open = false }) {
            for ((words, act) in listOf("Play next" to player::playNext, "Add to queue" to player::add)) {
                DropdownMenuItem(
                    { Text(words) },
                    {
                        open = false
                        act(album, listOf(track))
                    },
                )
            }
        }
    }
}
