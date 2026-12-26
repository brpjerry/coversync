@file:OptIn(UnstableApi::class)

package io.github.brpjerry.coversync

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Bundle
import android.os.SystemClock
import android.widget.Toast
import androidx.annotation.OptIn
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.BitmapLoader
import androidx.media3.common.util.UnstableApi
import androidx.media3.common.util.Util
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.RenderersFactory
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import androidx.media3.extractor.ExtractorsFactory
import androidx.media3.extractor.flac.FlacExtractor
import androidx.media3.extractor.mp3.Mp3Extractor
import androidx.media3.extractor.mp4.Mp4Extractor
import androidx.media3.extractor.text.SubtitleParser
import androidx.media3.extractor.ts.AdtsExtractor
import androidx.media3.extractor.wav.WavExtractor
import androidx.media3.session.CacheBitmapLoader
import androidx.media3.session.DefaultMediaNotificationProvider
import androidx.media3.session.MediaButtonReceiver
import androidx.media3.session.MediaLibraryService
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSession.ConnectionResult
import androidx.media3.session.MediaSession.ControllerInfo
import androidx.media3.session.MediaSession.MediaItemsWithStartPosition
import androidx.media3.session.SessionCommand
import androidx.media3.session.SessionResult
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import java.io.IOException
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.guava.future
import kotlinx.coroutines.launch

/**
 * Plays the queue, with the app in sight or not. It's a library service only
 * for Android's media controls, which offer to go on after a restart by it:
 * there's nothing to browse.
 */
class PlaybackService : MediaLibraryService() {
    private val app get() = application as App
    private val library get() = app.library
    private val queue get() = app.queue
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val patience = Patience()
    private lateinit var player: ExoPlayer
    private lateinit var session: MediaLibrarySession

    override fun onCreate() {
        super.onCreate()
        setMediaNotificationProvider(DefaultMediaNotificationProvider(this).apply { setSmallIcon(R.drawable.ic_disc) })

        val sources = ProgressiveMediaSource.Factory({ TrackSource(library, app.store) }, EXTRACTORS)
            .setLoadErrorHandlingPolicy(patience)
        // Sound only: R8 then leaves the rest of the player out.
        val renderers = RenderersFactory { handler, _, listener, _, _ -> arrayOf(GaplessRenderer(this, handler, listener)) }
        val music = AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MUSIC).build()
        player = ExoPlayer.Builder(this, renderers, sources)
            .setAudioAttributes(music, /* handleAudioFocus = */ true)
            .setHandleAudioBecomingNoisy(true)
            .build()
        player.setShuffleOrder(Shuffled())
        player.addListener(ordering)
        player.addListener(recovering)
        restore()
        player.addListener(keeping)

        session = MediaLibrarySession.Builder(this, player, callback)
            .setBitmapLoader(CacheBitmapLoader(covers))
            .setSessionActivity(
                PendingIntent.getActivity(
                    this, 0, Intent(this, MainActivity::class.java).setAction(MainActivity.PLAYING), PendingIntent.FLAG_IMMUTABLE,
                ),
            )
            .build()

        scope.launch {
            while (true) {
                delay(KEEP_PLACE)
                if (player.isPlaying) keepPlace()
            }
        }
        scope.launch {
            // Another server has other tracks.
            app.store.pairing.drop(1).collect {
                player.stop()
                player.clearMediaItems()
            }
        }
    }

    override fun onGetSession(controllerInfo: ControllerInfo) = session

    override fun onDestroy() {
        keepPlace()
        scope.cancel()
        session.release()
        player.release()
        super.onDestroy()
    }

    private fun restore() {
        val (tracks, shuffled) = queue.tracks ?: return
        val place = queue.place
        player.setMediaItems(tracks.map { it.item() }, place.index.coerceIn(tracks.indices), place.position)
        player.repeatMode = place.repeat
        if (shuffled != null) {
            player.shuffleModeEnabled = true
            player.setShuffleOrder(Shuffled(shuffled))
        }
    }

    private fun keepPlace() {
        queue.place = QueueStore.Place(player.currentMediaItemIndex, player.currentPosition, player.repeatMode)
    }

    private val ordering = object : Player.Listener {
        override fun onShuffleModeEnabledChanged(shuffleModeEnabled: Boolean) {
            if (shuffleModeEnabled) player.setShuffleOrder(Shuffled.from(player.currentMediaItemIndex, player.mediaItemCount))
        }
    }

    private val keeping = object : Player.Listener {
        override fun onEvents(player: Player, events: Player.Events) {
            if (events.containsAny(Player.EVENT_TIMELINE_CHANGED, Player.EVENT_SHUFFLE_MODE_ENABLED_CHANGED)) {
                val order = (this@PlaybackService.player.shuffleOrder as Shuffled).order.takeIf { player.shuffleModeEnabled }
                queue.tracks = List(player.mediaItemCount) { player.getMediaItemAt(it).queued() }
                    .takeIf { it.isNotEmpty() }
                    ?.let { QueueStore.Tracks(it, order) }
            }
            keepPlace()
        }
    }

    /** Goes on after an error, or stops with the queue as it is. And stops at its end. */
    private val recovering = object : Player.Listener {
        /** Tracks that failed since one last played. */
        private var failed = 0

        /** Whether the current track followed another, rather than being picked. */
        private var followed = false

        override fun onIsPlayingChanged(isPlaying: Boolean) {
            if (isPlaying) failed = 0
        }

        override fun onMediaItemTransition(mediaItem: MediaItem?, reason: Int) {
            followed = reason == Player.MEDIA_ITEM_TRANSITION_REASON_AUTO
            patience.always = false
            scope.launch {
                // The queue is restored before it's known which files are here.
                library.loaded.first { it }
                // Only a stream needs the Wi-Fi awake.
                val here = player.currentMediaItem?.let { library.file(it.mediaId.toLong()) } != null
                player.setWakeMode(if (here) C.WAKE_MODE_LOCAL else C.WAKE_MODE_NETWORK)
            }
        }

        override fun onPlaybackStateChanged(playbackState: Int) {
            // Play then begins the queue again, not its last track.
            if (playbackState == Player.STATE_ENDED) {
                player.pause()
                player.stop()
                player.seekToDefaultPosition(player.currentTimeline.getFirstWindowIndex(player.shuffleModeEnabled))
            }
        }

        override fun onPlayerError(error: PlaybackException) {
            val cause = error.cause
            when {
                cause is ChangedException -> player.prepare()
                cause is AwayException -> away(cause)
                error.errorCode in ABOUT_THE_TRACK -> damaged()
                else -> player.pause()
            }
        }

        private fun away(error: AwayException) {
            // From when it was opened ahead of time: the server may be back.
            if (SystemClock.elapsedRealtime() - error.at > STALE) return player.prepare()
            val title = player.mediaMetadata.title
            val after = player.following().withIndex().firstOrNull { (_, index) ->
                library.file(player.getMediaItemAt(index).mediaId.toLong()) != null
            }
            when {
                after != null -> {
                    val skipped = after.index + 1
                    say(if (skipped == 1) "Skipped “$title”: it isn't on this phone." else "Skipped $skipped tracks that aren't on this phone.")
                    goTo(after.value)
                }
                // The server went away while it played.
                followed && !error.refused && !patience.always -> {
                    patience.always = true
                    player.prepare()
                }
                else -> {
                    say("“$title” isn't on this phone" + if (error.refused) "." else ", and the server can't be reached.")
                    player.pause()
                }
            }
        }

        private fun damaged() {
            val title = player.mediaMetadata.title
            val next = player.following().firstOrNull()
            failed++
            if (next != null && failed < player.mediaItemCount) {
                say("Skipped “$title”: it can't be played.")
                goTo(next)
            } else {
                say("“$title” can't be played.")
                player.pause()
            }
        }

        private fun goTo(index: Int) {
            player.seekToDefaultPosition(index)
            player.prepare()
        }

        private fun say(text: String) = Toast.makeText(this@PlaybackService, text, Toast.LENGTH_LONG).show()
    }

    private val callback = object : MediaLibrarySession.Callback {
        override fun onConnectAsync(session: MediaSession, controller: ControllerInfo): ListenableFuture<ConnectionResult> {
            val accepted = ConnectionResult.AcceptedResultBuilder(session, controller)
            if (controller.packageName == packageName) {
                accepted.setAvailableSessionCommands(
                    ConnectionResult.DEFAULT_SESSION_AND_LIBRARY_COMMANDS.buildUpon().add(NEXT).build(),
                )
            }
            return Futures.immediateFuture(accepted.build())
        }

        override fun onCustomCommand(
            session: MediaSession,
            controller: ControllerInfo,
            customCommand: SessionCommand,
            args: Bundle,
        ): ListenableFuture<SessionResult> {
            val tracks = json.decodeFromString<List<Queued>>(args.getString(TRACKS)!!)
            val current = player.currentMediaItemIndex
            val shuffled = player.shuffleModeEnabled && player.mediaItemCount > 0
            player.addMediaItems(current + 1, tracks.map { it.item() })
            if (shuffled) player.setShuffleOrder((player.shuffleOrder as Shuffled).next(current, tracks.size))
            return Futures.immediateFuture(SessionResult(SessionResult.RESULT_SUCCESS))
        }

        /** Only asked by Android's media controls, after a restart: else the queue is there already. They want the cover itself. */
        override fun onPlaybackResumption(
            mediaSession: MediaSession,
            controller: ControllerInfo,
            isForPlayback: Boolean,
        ): ListenableFuture<MediaItemsWithStartPosition> = scope.future {
            val item = player.currentMediaItem ?: throw UnsupportedOperationException("no queue")
            val cover = try {
                item.mediaMetadata.artworkUri?.let { library.keptCover(it) }
            } catch (_: IOException) {
                null
            }
            val shown = item.mediaMetadata.buildUpon()
                .setArtworkData(cover, MediaMetadata.PICTURE_TYPE_FRONT_COVER)
                // It's refused without these.
                .setIsBrowsable(false)
                .setIsPlayable(true)
                .build()
            MediaItemsWithStartPosition(listOf(item.buildUpon().setMediaMetadata(shown).build()), 0, player.currentPosition)
        }
    }

    /** The covers that the grid has are the lock screen's, too. */
    private val covers = object : BitmapLoader {
        override fun supportsMimeType(mimeType: String) = Util.isBitmapFactorySupportedMimeType(mimeType)
        override fun decodeBitmap(data: ByteArray) = scope.future(Dispatchers.IO) { decode(data) }
        override fun loadBitmap(uri: Uri) = scope.future(Dispatchers.IO) { decode(library.keptCover(uri)) }
        private fun decode(data: ByteArray): Bitmap =
            BitmapFactory.decodeByteArray(data, 0, data.size) ?: throw IOException("not a picture")
    }

    companion object {
        /**
         * Adds [TRACKS] after the current one, also in the order of a shuffled queue.
         * That's one step only here: a controller's own adding comes later than its commands.
         */
        val NEXT = SessionCommand("next", Bundle.EMPTY)
        const val TRACKS = "tracks"

        private val KEEP_PLACE = 10.seconds
        private const val STALE = 2_000

        /** Errors in reading, parsing and decoding it. */
        private val ABOUT_THE_TRACK = PlaybackException.ERROR_CODE_IO_UNSPECIFIED until PlaybackException.ERROR_CODE_AUDIO_TRACK_INIT_FAILED

        /** The Library's formats that Android can play. */
        private val EXTRACTORS = ExtractorsFactory {
            arrayOf(
                FlacExtractor(), WavExtractor(), Mp4Extractor(SubtitleParser.Factory.UNSUPPORTED), OpusExtractor(),
                AdtsExtractor(AdtsExtractor.FLAG_ENABLE_CONSTANT_BITRATE_SEEKING), Mp3Extractor(),
            )
        }
    }
}

/** What comes after the current track in the order it plays, once around if the queue repeats. */
private fun Player.following(): Sequence<Int> {
    val repeat = if (repeatMode == Player.REPEAT_MODE_ALL) repeatMode else Player.REPEAT_MODE_OFF
    return generateSequence(currentMediaItemIndex) { index ->
        currentTimeline.getNextWindowIndex(index, repeat, shuffleModeEnabled)
            .takeIf { it != C.INDEX_UNSET && it != currentMediaItemIndex }
    }.drop(1)
}

/** A headset's Play while the app isn't running. */
class PlayButton : MediaButtonReceiver() {
    override fun shouldStartForegroundService(context: Context, intent: Intent) =
        (context.applicationContext as App).queue.tracks != null
}
