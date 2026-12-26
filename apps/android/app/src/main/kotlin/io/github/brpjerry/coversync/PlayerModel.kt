@file:OptIn(UnstableApi::class)

package io.github.brpjerry.coversync

import android.app.Application
import android.content.ComponentName
import android.os.Bundle
import androidx.annotation.OptIn
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import androidx.media3.common.C
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.common.util.Util
import androidx.media3.session.MediaController
import androidx.media3.session.SessionToken
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.flow.transformLatest
import kotlinx.coroutines.guava.await
import kotlinx.coroutines.launch

/** The current track, and how it's doing. */
data class Now(
    val track: Queued,
    /** Its place in the player's list. */
    val index: Int,
    /** Whether it plays or is about to, so that the button pauses it. */
    val playing: Boolean,
    val buffering: Boolean,
    /** As of its last change. A seek is one, also while it's stopped. */
    val position: Long,
    val duration: Long,
    val shuffle: Boolean,
    val repeat: Int,
)

/** A track in the order it plays, and its [index] in the player's list. The [key] is its own even if it's there twice. */
data class Upcoming(val index: Int, val key: String, val track: Queued)

/** What plays, and what can be done with it. The player itself is in [PlaybackService]. */
class PlayerModel(app: Application) : AndroidViewModel(app) {
    private val connecting =
        MediaController.Builder(app, SessionToken(app, ComponentName(app, PlaybackService::class.java))).buildAsync()
    private var player: MediaController? = null
    private val _now = MutableStateFlow<Now?>(null)
    private val _queue = MutableStateFlow<List<Upcoming>>(emptyList())
    private val _open = MutableStateFlow(false)
    private val _visits = MutableSharedFlow<Album>(extraBufferCapacity = 1)

    /** None if the queue is empty. */
    val now: StateFlow<Now?> = _now.asStateFlow()
    val queue: StateFlow<List<Upcoming>> = _queue.asStateFlow()

    /** Whether the Now playing screen is open. */
    val open: StateFlow<Boolean> = _open.asStateFlow()

    /** Albums to show the page of. */
    val visits: SharedFlow<Album> = _visits.asSharedFlow()

    /** The current track's album, unless the Library no longer has it. */
    val album: StateFlow<Album?> = combine(app.library.catalog, _now.map { it?.track?.track }.distinctUntilChanged()) { catalog, id ->
        catalog?.albums?.find { album -> album.tracks.any { it.id == id } }
    }.flowOn(Dispatchers.Default).stateIn(viewModelScope, SharingStarted.Eagerly, null)

    /** Whether it has been out of sound for longer than a file or a good connection takes. */
    @kotlin.OptIn(ExperimentalCoroutinesApi::class)
    val waiting: StateFlow<Boolean> = _now.map { it != null && it.playing && it.buffering }.distinctUntilChanged()
        .transformLatest {
            if (it) delay(2.seconds)
            emit(it)
        }
        .stateIn(viewModelScope, SharingStarted.Eagerly, false)

    init {
        use {
            this@PlayerModel.player = this
            addListener(object : Player.Listener {
                override fun onEvents(player: Player, events: Player.Events) = look(events)
            })
            look(events = null)
        }
    }

    private val Application.library get() = (this as App).library

    private fun MediaController.look(events: Player.Events?) {
        _now.value = currentMediaItem?.queued()?.let {
            Now(
                track = it,
                index = currentMediaItemIndex,
                playing = !Util.shouldShowPlayButton(this),
                buffering = playbackState == Player.STATE_BUFFERING,
                position = currentPosition,
                duration = duration.takeIf { known -> known != C.TIME_UNSET } ?: it.duration,
                shuffle = shuffleModeEnabled,
                repeat = repeatMode,
            )
        }
        if (_now.value == null) _open.value = false
        if (events?.containsAny(Player.EVENT_TIMELINE_CHANGED, Player.EVENT_SHUFFLE_MODE_ENABLED_CHANGED) != false) {
            val seen = HashMap<String, Int>()
            _queue.value = generateSequence(currentTimeline.getFirstWindowIndex(shuffleModeEnabled).takeIf { it != C.INDEX_UNSET }) { index ->
                currentTimeline.getNextWindowIndex(index, Player.REPEAT_MODE_OFF, shuffleModeEnabled).takeIf { it != C.INDEX_UNSET }
            }.map { index ->
                val item = getMediaItemAt(index)
                Upcoming(index, "${item.mediaId}/${seen.merge(item.mediaId, 1, Int::plus)}", item.queued())
            }.toList()
        }
    }

    /** With the player, once it's there. */
    private fun use(work: MediaController.() -> Unit) {
        viewModelScope.launch { connecting.await().work() }
    }

    override fun onCleared() = MediaController.releaseFuture(connecting)

    /** How far into the current track it is, in milliseconds. */
    fun position(): Long = player?.currentPosition ?: 0

    fun open(open: Boolean) {
        _open.value = open
    }

    /** Closes Now playing for an album's page. */
    fun visit(album: Album) {
        _open.value = false
        _visits.tryEmit(album)
    }

    /** Plays an album from [track], or all of it. */
    fun play(album: Album, track: Track? = null) = use {
        val items = album.tracks.map { album.queued(it).item() }
        // Without a track it's the first, or any if the queue is shuffled.
        if (track == null) setMediaItems(items) else setMediaItems(items, album.tracks.indexOf(track), 0)
        prepare()
        play()
    }

    fun playNext(album: Album, tracks: List<Track>) = use {
        val next = json.encodeToString(tracks.map { album.queued(it) })
        sendCustomCommand(PlaybackService.NEXT, Bundle().apply { putString(PlaybackService.TRACKS, next) })
    }

    fun add(album: Album, tracks: List<Track>) = use { addMediaItems(tracks.map { album.queued(it).item() }) }

    fun toggle() = use { Util.handlePlayPauseButtonAction(this) }

    fun previous() = use { seekToPrevious() }

    fun next() = use { seekToNext() }

    /** Goes there within the track. By its index, as it works before the track is opened, too. */
    fun seekTo(position: Long) = use { seekTo(currentMediaItemIndex, position) }

    /** Plays the track at [index]. */
    fun jumpTo(index: Int) = use {
        seekToDefaultPosition(index)
        prepare()
        play()
    }

    fun move(from: Int, to: Int) = use { moveMediaItem(from, to) }

    fun remove(index: Int) = use { removeMediaItem(index) }

    fun shuffle() = use { shuffleModeEnabled = !shuffleModeEnabled }

    /** Off, the queue, one track. */
    fun repeat() = use {
        repeatMode = when (repeatMode) {
            Player.REPEAT_MODE_OFF -> Player.REPEAT_MODE_ALL
            Player.REPEAT_MODE_ALL -> Player.REPEAT_MODE_ONE
            else -> Player.REPEAT_MODE_OFF
        }
    }
}
