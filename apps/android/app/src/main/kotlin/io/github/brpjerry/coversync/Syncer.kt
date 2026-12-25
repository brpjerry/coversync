package io.github.brpjerry.coversync

import android.content.Context
import android.media.MediaScannerConnection
import android.os.Environment
import io.github.brpjerry.coversync.engine.Outcome
import io.github.brpjerry.coversync.engine.Phase
import io.github.brpjerry.coversync.engine.Progress
import io.github.brpjerry.coversync.engine.Reason
import io.github.brpjerry.coversync.engine.Replica
import io.github.brpjerry.coversync.engine.Report
import io.github.brpjerry.coversync.engine.Status
import io.github.brpjerry.coversync.engine.Stop
import io.github.brpjerry.coversync.engine.SyncException
import io.github.brpjerry.coversync.engine.SyncListener
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** A sync under way. */
data class Running(
    val phase: Phase = Phase.Starting,
    val progress: Progress? = null,
    val stopping: Boolean = false,
)

/** What the server last said, or why it couldn't be asked. */
sealed interface Check {
    data object Asking : Check
    data class Known(val status: Status) : Check

    /** No connection, or a server that's down or busy: it may work later. */
    data class Away(val reason: String) : Check
    data class Failed(val reason: String) : Check

    /** The server took this phone's token back. */
    data object Refused : Check
}

/** The one place that uses the sync engine, whoever wants a sync. For the main thread. */
class Syncer(private val context: Context, private val store: Store) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val _running = MutableStateFlow<Running?>(null)
    private val _check = MutableStateFlow<Check>(Check.Asking)
    private val _last = MutableStateFlow<String?>(null)
    private val opening = Mutex()
    private var open: Triple<Pairing, File, Replica>? = null
    private var checking: Job? = null
    private var stop: Stop? = null

    val running: StateFlow<Running?> = _running.asStateFlow()
    val check: StateFlow<Check> = _check.asStateFlow()

    /** What's worth telling of the last sync since the app started. */
    val last: StateFlow<String?> = _last.asStateFlow()

    /**
     * Asks the server whether there's anything to sync, in place of an earlier
     * question. A sync under way asks once it's over.
     */
    fun check() {
        if (_running.value != null) return
        checking?.cancel()
        checking = scope.launch {
            val replica = usable { replica() } ?: return@launch
            usable { _check.value = Check.Known(replica.status()) }
        }
    }

    /** Runs a sync to its end, unless one is running. */
    suspend fun sync(reason: Reason) {
        if (!_running.compareAndSet(null, Running())) return
        checking?.cancel()
        val (pairing, folder) = store.pairing.value to store.folder.value
        _last.value = null
        val report = try {
            Stop().use { stop ->
                this.stop = stop
                usable { replica()?.sync(reason, listener, stop) }
            }
        } finally {
            stop = null
            _running.value = null
            // Other apps see new, changed and removed files only after this,
            // whichever way the sync ended.
            MediaScannerConnection.scanFile(context, arrayOf(folder.path), null, null)
        }
        val left = pairing != store.pairing.value || folder != store.folder.value
        if (left) _last.value = null else if (report != null) _last.value = report.words()
        // If it failed, why is on the screen already.
        if (left || report != null || _last.value != null) {
            _check.value = Check.Asking
            check()
        }
    }

    fun stop() {
        _running.update { it?.copy(stopping = true) }
        stop?.stop()
    }

    /** Leaves another server or folder, and what was said of it. */
    fun reset() {
        stop()
        checking?.cancel()
        open = null
        _check.value = Check.Asking
        _last.value = null
    }

    private val listener = object : SyncListener {
        override fun phase(phase: Phase) = _running.update { it?.copy(phase = phase) }
        override fun progress(progress: Progress) = _running.update { it?.copy(progress = progress) }
    }

    private suspend fun <T> usable(work: suspend () -> T): T? = try {
        work()
    } catch (e: SyncException) {
        when (e) {
            is SyncException.Unauthorized -> _check.value = Check.Refused
            is SyncException.Stopped -> _last.value = "Sync stopped."
            is SyncException.Away -> _check.value = Check.Away(e.reason)
            is SyncException.Failed -> {
                // The folder may be another by now, or its card back.
                open = null
                _check.value = Check.Failed(e.reason)
            }
        }
        null
    }

    /** The engine for the pairing and the folder as they are now. */
    private suspend fun replica(): Replica? = opening.withLock {
        val pairing = store.pairing.value ?: return null
        if (!Environment.isExternalStorageManager()) return null
        val folder = store.folder.value
        open?.let { (forPairing, inFolder, replica) ->
            if (forPairing == pairing && inFolder == folder) return replica
        }
        val replica = withContext(Dispatchers.IO) {
            Replica.open(pairing.server, pairing.token, folder.path, BuildConfig.VERSION_NAME)
        }
        // The old one is closed with its last use, by its cleaner.
        open = Triple(pairing, folder, replica)
        replica
    }
}

/** A sync's end in words, if there's more to say than that all is synced. */
private fun Report.words(): String? = message?.replaceFirstChar(Char::uppercase) ?: when (outcome) {
    Outcome.COMPLETE -> null
    Outcome.PARTIAL -> "Some files are left for the next sync."
    Outcome.STOPPED -> "Sync stopped."
    Outcome.FAILED -> "The sync failed."
}
