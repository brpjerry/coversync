package io.github.brpjerry.coversync

import java.io.File
import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.channels.trySendBlocking
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import okhttp3.Cache
import okhttp3.Call
import okhttp3.Callback
import okhttp3.Dispatcher
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response

/** The server took this phone's token back. */
class RefusedException : IOException("The server no longer accepts this phone.")

/** The server answered, but not with what was asked for. */
class AnswerException(code: Int) : IOException("HTTP $code")

val json = Json { ignoreUnknownKeys = true }

/** What the library view reads from the server, over Android's own HTTPS: a CA the user installed is trusted. */
class Server(cache: File) {
    val client = OkHttpClient.Builder()
        // The token is for this address only.
        .followRedirects(false)
        .dispatcher(Dispatcher().apply { maxRequestsPerHost = 10 })
        .connectTimeout(5, TimeUnit.SECONDS)
        .build()

    /** Its cache holds the large covers looked at last. */
    private val keeping = client.newBuilder().cache(Cache(cache, 100L shl 20)).build()

    data class NewCatalog(val body: ByteArray, val etag: String?)

    /** The catalog, unless it's still the one [etag] names. */
    suspend fun catalog(pairing: Pairing, etag: String?): NewCatalog? {
        val request = pairing.request("api/sync/v1/catalog")
        if (etag != null) request.header("If-None-Match", etag)
        return client.newCall(request.build()).answer {
            if (it.code == 304) return@answer null
            it.check()
            NewCatalog(it.body.bytes(), it.header("ETag"))
        }
    }

    /** A line of `GET inventory`: a file this phone holds, or at a page's end where to go on. */
    @Serializable
    data class Held(
        val path: String? = null, val size: Long = 0, val track: Long? = null, val album: String? = null,
        val next: String? = null,
    )

    /** The files this phone holds, as its syncs told the server. */
    suspend fun inventory(pairing: Pairing): List<Held> = buildList {
        var after: String? = null
        do {
            val request = pairing.request("api/sync/v1/inventory") { after?.let { addQueryParameter("after", it) } }
            val page = client.newCall(request.build()).answer { response ->
                response.check()
                response.body.string().lineSequence().filter { it.isNotEmpty() }
                    .map { json.decodeFromString<Held>(it) }.toList()
            }
            addAll(page.dropLast(1))
            after = page.lastOrNull()?.next
        } while (after != null)
    }

    /** An album's cover at most [size] pixels wide. [keep] it in the cache, unless the app keeps it itself. */
    suspend fun cover(pairing: Pairing, album: String, version: String, size: Int, keep: Boolean): ByteArray {
        val request = pairing.request("api/albums/$album/cover") {
            addQueryParameter("size", "$size").addQueryParameter("v", version)
        }
        return (if (keep) keeping else client).newCall(request.build()).answer {
            it.check()
            it.body.bytes()
        }
    }

    /** For a track's file, any part of it. */
    fun track(pairing: Pairing, id: Long): Request = pairing.request("api/tracks/$id/stream").build()

    /**
     * Emits once it listens for the server's events, and whenever the Library
     * or this phone's settings there change. Ends when the server hangs up.
     */
    fun changes(pairing: Pairing): Flow<Unit> = callbackFlow {
        val request = pairing.request("api/sync/v1/events") { addQueryParameter("heartbeat", "$HEARTBEAT") }
        val call = client.newBuilder().readTimeout(HEARTBEAT * 2 + 10, TimeUnit.SECONDS).build().newCall(request.build())
        call.enqueue(object : Callback {
            override fun onFailure(call: Call, e: IOException) {
                close(e)
            }

            override fun onResponse(call: Call, response: Response) {
                val end = runCatching {
                    response.use {
                        it.check()
                        trySendBlocking(Unit)
                        while (true) if ((it.body.source().readUtf8Line() ?: break) in CHANGES) trySendBlocking(Unit)
                    }
                }
                close(end.exceptionOrNull())
            }
        })
        awaitClose { call.cancel() }
    }

    private fun Pairing.request(path: String, query: okhttp3.HttpUrl.Builder.() -> Unit = {}) = Request.Builder()
        .url(server.toHttpUrl().newBuilder().addPathSegments(path).apply(query).build())
        .header("Authorization", "Bearer $token")
        .header("Coversync-App-Version", BuildConfig.VERSION_NAME)

    private fun Response.check() {
        if (code == 401) throw RefusedException()
        if (!isSuccessful) throw AnswerException(code)
    }

    /** What [read] makes of the answer, off the main thread. Cancelling gives the request up. */
    private suspend fun <T> Call.answer(read: (Response) -> T): T = suspendCancellableCoroutine { waiting ->
        waiting.invokeOnCancellation { cancel() }
        enqueue(object : Callback {
            override fun onFailure(call: Call, e: IOException) = waiting.resumeWithException(e)
            override fun onResponse(call: Call, response: Response) = waiting.resumeWith(runCatching { response.use(read) })
        })
    }

    private companion object {
        /** Seconds between the event stream's signs of life. */
        const val HEARTBEAT = 30L
        val CHANGES = setOf("event: target", "event: settings")
    }
}
