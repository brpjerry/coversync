@file:OptIn(UnstableApi::class)

package io.github.brpjerry.coversync

import android.net.Uri
import android.os.SystemClock
import androidx.annotation.OptIn
import androidx.core.net.toUri
import androidx.media3.common.C
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.FileDataSource
import androidx.media3.datasource.HttpDataSource.HttpDataSourceException
import androidx.media3.datasource.HttpDataSource.InvalidResponseCodeException
import androidx.media3.datasource.TransferListener
import androidx.media3.datasource.okhttp.OkHttpDataSource
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy.FallbackOptions
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy.LoadErrorInfo
import java.io.File
import java.io.IOException
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking

/**
 * The track isn't on this phone, and there's no stream of it: the server can't
 * be reached, or it [refused], as it does for a phone that may only sync. That's
 * [midway] through the track, or before it began.
 */
class AwayException(val midway: Boolean, val refused: Boolean = false, cause: IOException? = null) : IOException(cause) {
    /** When. The player opens tracks early, and tells of an error only once it's out of sound. */
    val at = SystemClock.elapsedRealtime()
}

/** The track isn't what it was when it was opened, so what was read of it is no use: it has to be opened as if new. */
class ChangedException : IOException()

/**
 * A track's sound: its file in the synced folder if this phone holds it, else
 * the server's stream. That's decided each time it's opened, which is also
 * after a seek or an error. A sync can have brought, replaced, moved or
 * deleted the file by then, and the file may be Opus where the stream is FLAC.
 */
class TrackSource(private val library: Library, private val store: Store) : DataSource {
    private val files = FileDataSource()
    private val stream = OkHttpDataSource.Factory(library.server.client).createDataSource()
    private var open: DataSource? = null

    /** What the track was when it was first opened. */
    private var version: String? = null

    override fun open(dataSpec: DataSpec): Long {
        val track = dataSpec.uri.schemeSpecificPart.toLong()
        // A headset's Play can start the app.
        runBlocking { library.loaded.first { it } }
        return library.file(track)?.let { openFile(it, dataSpec) } ?: openStream(track, dataSpec)
    }

    private fun openFile(file: File, dataSpec: DataSpec): Long {
        verify("file ${file.length()} ${file.lastModified()}")
        open = files
        return files.open(dataSpec.withUri(file.toUri()))
    }

    private fun openStream(track: Long, dataSpec: DataSpec): Long {
        val request = library.server.track(store.pairing.value ?: throw AwayException(midway = false), track)
        open = stream
        val left = streaming {
            stream.open(
                dataSpec.buildUpon()
                    .setUri(request.url.toString())
                    .setHttpRequestHeaders(dataSpec.httpRequestHeaders + request.headers)
                    .build(),
            )
        }
        verify("stream ${dataSpec.position + left} ${stream.responseHeaders["Last-Modified"]}")
        return left
    }

    private fun verify(now: String) {
        if (now != (version ?: now)) throw ChangedException()
        version = now
    }

    override fun read(buffer: ByteArray, offset: Int, length: Int): Int =
        streaming { open!!.read(buffer, offset, length) }

    private inline fun <T> streaming(work: () -> T): T = try {
        work()
    } catch (e: HttpDataSourceException) {
        val code = (e as? InvalidResponseCodeException)?.responseCode
        throw when {
            code !in GONE -> AwayException(midway = version != null, refused = code in REFUSED, e)
            version != null -> ChangedException()
            else -> e
        }
    }

    override fun close() {
        open?.close()
        open = null
    }

    override fun getUri(): Uri? = open?.uri
    override fun getResponseHeaders(): Map<String, List<String>> = open?.responseHeaders.orEmpty()

    override fun addTransferListener(transferListener: TransferListener) {
        files.addTransferListener(transferListener)
        stream.addTransferListener(transferListener)
    }

    private companion object {
        /** The server has no such track, or it's shorter now. */
        val GONE = setOf(404, 416)
        val REFUSED = setOf(401, 403)
    }
}

/**
 * Has the player wait for a server that went away in the middle of a track, for
 * as long as it waits at all: ten minutes. Meanwhile what's buffered plays on.
 * What other errors lead to is up to [PlaybackService].
 */
class Patience : LoadErrorHandlingPolicy {
    /** Whether to wait before a track's beginning, too. */
    @Volatile
    var always = false

    override fun getRetryDelayMsFor(loadErrorInfo: LoadErrorInfo): Long {
        val error = loadErrorInfo.exception
        val waits = error is AwayException && !error.refused && (error.midway || always)
        return if (waits) minOf(loadErrorInfo.errorCount - 1, 5) * 1000L else C.TIME_UNSET
    }

    override fun getMinimumLoadableRetryCount(dataType: Int) = Int.MAX_VALUE

    override fun getFallbackSelectionFor(fallbackOptions: FallbackOptions, loadErrorInfo: LoadErrorInfo) = null
}
