@file:OptIn(UnstableApi::class)

package io.github.brpjerry.coversync

import android.content.Context
import android.net.Uri
import android.util.AtomicFile
import androidx.annotation.OptIn
import androidx.core.content.edit
import androidx.core.net.toUri
import androidx.core.util.writeText
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.source.ShuffleOrder
import java.io.IOException
import kotlin.random.Random
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable

/** A track in the queue, with what the lock screen shows of it. */
@Serializable
data class Queued(
    val track: Long,
    val title: String,
    val artist: String,
    val album: String,
    val duration: Long,
    /** Its album's cover, as a [coverUri]. */
    val cover: String? = null,
)

fun Album.queued(track: Track) =
    Queued(track.id, track.title, track.artist, title, track.duration, coverVersion?.let { coverUri(id, it).toString() })

/** Where the player gets a cover: from [Library], by the album and its cover's version. */
fun coverUri(album: String, version: String): Uri =
    Uri.Builder().scheme("cover").appendPath(album).appendPath(version).build()

/** For the player. Where its sound is gets decided as it's opened ([TrackSource]). */
fun Queued.item(): MediaItem = MediaItem.Builder()
    .setMediaId("$track")
    .setUri("track:$track")
    .setMediaMetadata(
        MediaMetadata.Builder()
            .setTitle(title)
            .setArtist(artist)
            .setAlbumTitle(album)
            .setDurationMs(duration)
            .setArtworkUri(cover?.toUri())
            .build(),
    )
    .build()

fun MediaItem.queued() = Queued(
    track = mediaId.toLong(),
    title = "${mediaMetadata.title}",
    artist = "${mediaMetadata.artist}",
    album = "${mediaMetadata.albumTitle}",
    duration = mediaMetadata.durationMs ?: 0,
    cover = mediaMetadata.artworkUri?.toString(),
)

/** The queue, and the place in it, for the next start. It's in [Library]'s folder, to go with the pairing. */
class QueueStore(context: Context) {
    @Serializable
    data class Tracks(
        val tracks: List<Queued>,
        /** The order they play in, as places in [tracks]. None if it's their own. */
        val shuffled: List<Int>? = null,
    )

    data class Place(val index: Int, val position: Long, val repeat: Int)

    private val file = AtomicFile(context.filesDir.resolve("library/queue.json"))
    private val prefs = context.getSharedPreferences("queue", Context.MODE_PRIVATE)
    private val now = MutableStateFlow<Tracks?>(file.read())

    init {
        var written = now.value
        // Whoever changes it may be gone before it's written.
        CoroutineScope(SupervisorJob() + Dispatchers.IO).launch {
            now.collect {
                if (it != written) write(it)
                written = it
            }
        }
    }

    /** None if it's empty. */
    var tracks: Tracks? by now::value

    var place: Place
        get() = Place(prefs.getInt(INDEX, 0), prefs.getLong(POSITION, 0), prefs.getInt(REPEAT, 0))
        set(place) = prefs.edit {
            putInt(INDEX, place.index)
            putLong(POSITION, place.position)
            putInt(REPEAT, place.repeat)
        }

    private fun write(tracks: Tracks?) {
        try {
            if (tracks == null) file.delete() else file.writeText(json.encodeToString(tracks))
        } catch (_: IOException) {
            // The phone is full: the next start has an older queue.
        }
    }

    private companion object {
        const val INDEX = "index"
        const val POSITION = "position"
        const val REPEAT = "repeat"
    }
}

/**
 * The order a shuffled queue plays in. Media3's own starts anywhere, so what's
 * before the current track in it isn't played, and it puts added tracks
 * anywhere. This one starts with the current track, and added ones come last.
 */
class Shuffled(val order: List<Int> = emptyList()) : ShuffleOrder {
    private val places = IntArray(order.size).also { order.forEachIndexed { place, index -> it[index] = place } }

    override fun getLength() = order.size
    override fun getNextIndex(index: Int) = order.getOrElse(places[index] + 1) { C.INDEX_UNSET }
    override fun getPreviousIndex(index: Int) = order.getOrElse(places[index] - 1) { C.INDEX_UNSET }
    override fun getFirstIndex() = order.firstOrNull() ?: C.INDEX_UNSET
    override fun getLastIndex() = order.lastOrNull() ?: C.INDEX_UNSET

    override fun cloneAndSet(insertionCount: Int, startIndex: Int) = from(startIndex, insertionCount)
    override fun cloneAndInsert(insertionIndex: Int, insertionCount: Int) =
        Shuffled(order.map { if (it >= insertionIndex) it + insertionCount else it } + List(insertionCount) { insertionIndex + it })

    override fun cloneAndRemove(indexFrom: Int, indexToExclusive: Int) = Shuffled(
        order.filter { it !in indexFrom until indexToExclusive }
            .map { if (it >= indexToExclusive) it - (indexToExclusive - indexFrom) else it },
    )

    override fun cloneAndClear() = Shuffled()

    /** With the [count] tracks after [index] right behind it. */
    fun next(index: Int, count: Int): Shuffled {
        val next = List(count) { index + 1 + it }
        val others = order - next.toSet()
        val place = others.indexOf(index) + 1
        return Shuffled(others.take(place) + next + others.drop(place))
    }

    companion object {
        /** [count] tracks at random, but the one at [index] first, if there's one. */
        fun from(index: Int, count: Int, random: Random = Random): Shuffled {
            val (first, others) = (0 until count).partition { it == index }
            return Shuffled(first + others.shuffled(random))
        }
    }
}
