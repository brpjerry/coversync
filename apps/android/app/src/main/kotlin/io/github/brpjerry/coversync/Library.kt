package io.github.brpjerry.coversync

import android.content.Context
import android.net.ConnectivityManager
import android.net.Uri
import android.util.AtomicFile
import androidx.core.content.edit
import androidx.core.content.getSystemService
import androidx.core.util.readText
import androidx.core.util.writeBytes
import androidx.core.util.writeText
import java.io.File
import java.io.IOException
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException

/** The files of the Library this phone holds, by their paths in the synced folder. */
@Serializable
data class Files(
    val tracks: Map<Long, String> = emptyMap(),
    val covers: Map<String, String> = emptyMap(),
    /** Their size in all. */
    val bytes: Long = 0,
)

/** Why the copy couldn't be brought up to date. */
enum class Trouble { OFFLINE, SERVER, REFUSED }

/**
 * The phone's copy of the server's catalog: the albums and their small
 * covers, and which file holds which track. The app shows this copy, with or
 * without the server, and brings it up to date when it can. It goes with the
 * pairing. For the main thread.
 */
class Library(private val context: Context, private val store: Store, private val syncer: Syncer) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val folder = context.filesDir.resolve("library")
    private val catalogFile = AtomicFile(folder.resolve("catalog.json"))
    private val filesFile = AtomicFile(folder.resolve("files.json"))
    private val coversFolder = folder.resolve("covers")
    private val prefs = context.getSharedPreferences("library", Context.MODE_PRIVATE)
    val server = Server(context.cacheDir.resolve("covers"))
    private val conditions = Conditions(context)
    private val changing = Mutex()
    private val _catalog = MutableStateFlow<Catalog?>(null)
    private val _files = MutableStateFlow(Files())
    private val _loaded = MutableStateFlow(false)
    private val _refreshedAt = MutableStateFlow(prefs.getLong(REFRESHED_AT, 0))
    private val _trouble = MutableStateFlow<Trouble?>(null)

    /** None before the first answer from the server. */
    val catalog: StateFlow<Catalog?> = _catalog.asStateFlow()
    val files: StateFlow<Files> = _files.asStateFlow()

    /** Whether what the phone has of it was read. */
    val loaded: StateFlow<Boolean> = _loaded.asStateFlow()

    /** When the server last confirmed the copy, in milliseconds since 1970. */
    val refreshedAt: StateFlow<Long> = _refreshedAt.asStateFlow()

    /** What was in the way the last time. None if nothing was. */
    val trouble: StateFlow<Trouble?> = _trouble.asStateFlow()

    init {
        scope.launch {
            changing.withLock { read() }
            // It was another server's.
            store.pairing.drop(1).collect { changing.withLock { drop() } }
        }
        scope.launch {
            val syncing = syncer.running.map { it != null }.distinctUntilChanged()
            // Another sync puts it off to its own end.
            syncing.drop(1).collectLatest { if (!it) refresh() }
        }
    }

    private suspend fun read() = withContext(Dispatchers.IO) {
        // Set from here: the main thread is busy with the app's start.
        _files.value = filesFile.read() ?: Files()
        _catalog.value = catalogFile.read()
        _loaded.value = true
    }

    private suspend fun drop() {
        prefs.edit { clear() }
        _catalog.value = null
        _files.value = Files()
        _refreshedAt.value = 0
        _trouble.value = null
        withContext(Dispatchers.IO) { folder.deleteRecursively() }
    }

    /** Keeps the copy up to date while the app is in sight, until cancelled or the token is refused. */
    suspend fun follow() = coroutineScope {
        // Maybe the server takes it again.
        if (_trouble.value == Trouble.REFUSED) _trouble.value = null
        launch {
            // A long sync's files, as they arrive.
            while (true) {
                delay(LOOK_AT_SYNC)
                if (syncer.running.value != null) {
                    asking { changing.withLock { readFiles(it) } }
                } else if (_trouble.value == Trouble.SERVER) {
                    // Maybe only a refresh after a sync failed.
                    refresh()
                }
            }
        }
        conditions.networks.collectLatest { network ->
            if (network == null) {
                _trouble.value = Trouble.OFFLINE
                return@collectLatest
            }
            while (_trouble.value != Trouble.REFUSED) {
                asking { pairing ->
                    server.changes(pairing).collectLatest {
                        // More may come at once.
                        delay(SETTLE)
                        // If it fails, it's tried again with a new stream.
                        update(pairing)
                    }
                }
                delay(ASK_AGAIN)
            }
        }
    }

    /** Brings the copy up to date. Without the server it stays as it is. */
    suspend fun refresh() = asking(::update)

    private suspend fun update(pairing: Pairing) {
        changing.withLock {
            val etag = prefs.getString(ETAG, null).takeIf { _catalog.value != null }
            val new = server.catalog(pairing, etag)
            if (pairing != store.pairing.value) return
            if (new != null) {
                _catalog.value = withContext(Dispatchers.IO) {
                    // Read first: only what's readable takes the old one's place.
                    json.decodeFromString<Catalog>(new.body.decodeToString()).also { catalogFile.writeBytes(new.body) }
                }
            }
            val now = System.currentTimeMillis()
            prefs.edit {
                if (new != null) putString(ETAG, new.etag)
                putLong(REFRESHED_AT, now)
            }
            _refreshedAt.value = now
            _trouble.value = null
            if (!store.filesRead && syncer.running.value == null) {
                val begun = syncer.begun
                readFiles(pairing)
                if (begun == syncer.begun && pairing == store.pairing.value) store.filesRead = true
            }
        }
        fillCovers()
    }

    private suspend fun readFiles(pairing: Pairing) {
        val held = server.inventory(pairing)
        val files = Files(
            tracks = held.filter { it.track != null }.associate { it.track!! to it.path!! },
            covers = held.filter { it.track == null && it.album != null }.associate { it.album!! to it.path!! },
            bytes = held.sumOf { it.size },
        )
        if (pairing != store.pairing.value) return
        withContext(Dispatchers.IO) { filesFile.writeText(json.encodeToString(files)) }
        _files.value = files
    }

    /** The file of a track that's on this phone. For any thread, once it's [loaded]. */
    fun file(track: Long): File? = _files.value.tracks[track]?.let(store.folder.value::resolve)?.takeIf(File::canRead)

    /** The name of a small cover's file. What the server says never leads out of the folder. */
    private fun coverName(album: String, version: String) = "$album-$version".replace('/', '_')

    /** An album's cover as the grid shows it. The app keeps every album's. */
    suspend fun smallCover(album: String, version: String): File = withContext(Dispatchers.IO) {
        val file = coversFolder.resolve(coverName(album, version))
        if (file.length() == 0L) {
            val pairing = store.pairing.value ?: throw IOException("no server")
            val bytes = server.cover(pairing, album, version, SMALL, keep = false)
            coversFolder.mkdirs()
            // The grid and fillCovers may get the same one at once.
            File.createTempFile("cover", null).apply { writeBytes(bytes) }.renameTo(file)
        }
        file
    }

    /** The covers the phone lacks, but on a metered network only those looked at. Old ones go. */
    private suspend fun fillCovers() = withContext(Dispatchers.IO) {
        val covers = _catalog.value?.albums.orEmpty().filter { it.coverVersion != null }
            .associateBy { coverName(it.id, it.coverVersion!!) }
        val here = coversFolder.list().orEmpty().toSet()
        for (old in here - covers.keys) coversFolder.resolve(old).delete()
        val networks = context.getSystemService<ConnectivityManager>()!!
        val several = Semaphore(8)
        coroutineScope {
            for (album in (covers - here).values) {
                several.acquire()
                // The network can change on the way.
                if (networks.isActiveNetworkMetered) break
                launch {
                    try {
                        smallCover(album.id, album.coverVersion!!)
                    } catch (_: AnswerException) {
                        // Only this one's.
                    } finally {
                        several.release()
                    }
                }
            }
        }
    }

    /** An album's cover as its page shows it: the server's, else the one in the synced folder. */
    suspend fun largeCover(album: String, version: String): ByteArray? {
        suspend fun fromServer() = store.pairing.value?.let {
            try {
                server.cover(it, album, version, LARGE, keep = true)
            } catch (_: IOException) {
                null
            }
        }
        // A server that's away takes its time to say so.
        return if (_trouble.value == null) {
            fromServer() ?: syncedCover(album)
        } else {
            syncedCover(album) ?: fromServer()
        }
    }

    /** A [coverUri]'s: the small one, or what there is without the server. */
    suspend fun keptCover(uri: Uri): ByteArray = withContext(Dispatchers.IO) {
        val (album, version) = uri.pathSegments
        try {
            smallCover(album, version).readBytes()
        } catch (e: IOException) {
            syncedCover(album) ?: throw e
        }
    }

    private suspend fun syncedCover(album: String): ByteArray? = withContext(Dispatchers.IO) {
        val folder = store.folder.value
        val files = _files.value
        files.covers[album]?.let(folder::resolve)?.takeIf(File::canRead)?.readBytes()
            ?: _catalog.value?.albums?.find { it.id == album }?.tracks
                ?.firstNotNullOfOrNull { files.tracks[it.id] }
                ?.let(folder::resolve)?.takeIf(File::canRead)?.let(::embeddedCover)
    }

    /** Runs what asks the server something, and notes how that went if it didn't work. */
    private suspend fun asking(work: suspend (Pairing) -> Unit) {
        try {
            work(store.pairing.value ?: return)
        } catch (_: RefusedException) {
            _trouble.value = Trouble.REFUSED
        } catch (_: IOException) {
            val online = context.getSystemService<ConnectivityManager>()!!.activeNetwork != null
            _trouble.value = if (online) Trouble.SERVER else Trouble.OFFLINE
        } catch (_: SerializationException) {
            // The answer isn't the server's, say a hotel's sign-in page.
            _trouble.value = Trouble.SERVER
        }
    }

    private companion object {
        const val ETAG = "etag"
        const val REFRESHED_AT = "refreshed-at"

        /** Sharp on a phone at two covers a row, some 70 kB each. */
        const val SMALL = 512
        const val LARGE = 1024

        val SETTLE = 300.milliseconds
        val ASK_AGAIN = 5.seconds
        val LOOK_AT_SYNC = 20.seconds
    }
}

inline fun <reified T> AtomicFile.read(): T? = try {
    json.decodeFromString<T>(readText())
} catch (_: IOException) {
    null
} catch (_: SerializationException) {
    null
}
