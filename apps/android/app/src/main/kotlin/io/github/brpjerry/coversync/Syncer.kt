package io.github.brpjerry.coversync

import android.content.Context
import android.media.MediaScannerConnection
import android.os.Environment
import io.github.brpjerry.coversync.engine.Due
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
import io.github.brpjerry.coversync.engine.Watch
import java.io.File
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.flow.onSubscription
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.Serializable

/** A sync under way. */
data class Running(
    val phase: Phase = Phase.Starting,
    val progress: Progress? = null,
    /** Once it's being stopped. */
    val stopped: Stopped? = null,
    /** In milliseconds since 1970. */
    val beganAt: Long = System.currentTimeMillis(),
) {
    val stopping get() = stopped != null
}

/** Why a sync was stopped. */
enum class Stopped {
    /** The next one then waits until something changes, or for Sync now. */
    BY_USER,

    /** The phone no longer met the sync's terms. */
    BY_TERMS,

    /** Android's time for it was up, or the app left the server or the folder. */
    OTHERWISE,
}

/** What a sync did. Times are in milliseconds since 1970. */
@Serializable
data class LastSync(
    val beganAt: Long,
    val endedAt: Long,
    val complete: Boolean,
    /** By the user, with no sync begun since. */
    val stopped: Boolean,
    /** Why it isn't complete, if the engine said. */
    val message: String? = null,
    val files: Long = 0,
    val bytes: Long = 0,
    /** To another name or folder, as edited tags do. */
    val moved: Long = 0,
    val deleted: Long = 0,
    /** Room the phone would still need. */
    val shortBytes: Long = 0,
    val failed: Int = 0,
    /** The first of those that [failed]. */
    val failures: List<Failure> = emptyList(),
) {
    val took get() = endedAt - beganAt

    /** A file that couldn't be put in the folder, and the engine's words for why. */
    @Serializable
    data class Failure(val path: String, val error: String, val detail: String?)
}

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

/** A sync's end: without a report if it was stopped or failed early. */
private data class Ended(val report: Report?, val stopped: Stopped?)

/** The engine's own folder in the synced one. */
const val OWN_FOLDER = ".coversync-replica"

/** The most files of a sync remembered as failed. */
private const val FAILURES = 100

/** How often a sync that's held up is looked at again. */
private val LOOK_AGAIN = 30.seconds

/** How often a server that's away is asked while someone looks. */
private val ASK_AGAIN = 5.seconds

/** The one place that uses the sync engine, whoever wants a sync. For the main thread. */
class Syncer(private val context: Context, private val store: Store) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val conditions = Conditions(context)
    private val _running = MutableStateFlow<Running?>(null)
    private val _check = MutableStateFlow<Check>(Check.Asking)
    private val _emptied = MutableStateFlow(false)
    private val _cardOut = MutableStateFlow(false)
    private val ended = MutableSharedFlow<Ended>(extraBufferCapacity = 1)
    private val opening = Mutex()
    private var open: Triple<Pairing, File, Replica>? = null
    private var checking: Job? = null
    private var stop: Stop? = null

    /** What the folder was last brought to. */
    private var reached: String? = null

    val running: StateFlow<Running?> = _running.asStateFlow()
    val check: StateFlow<Check> = _check.asStateFlow()

    /** Whether a sync that's due waits because the folder's copy is gone. */
    val emptied: StateFlow<Boolean> = _emptied.asStateFlow()

    /** Whether the folder is on a card that isn't in, as far as [follow] looked. */
    val cardOut: StateFlow<Boolean> = _cardOut.asStateFlow()

    /** How many syncs began since the app started. */
    var begun = 0
        private set

    /**
     * Asks the server whether there's anything to sync, in place of an earlier
     * question. A sync under way asks once it's over.
     */
    fun check() {
        if (_running.value != null) return
        checking?.cancel()
        checking = scope.launch { ask() }
    }

    private suspend fun ask(): Status? {
        val pairing = store.pairing.value
        val replica = usable { replica() } ?: return null
        val status = usable { replica.status() } ?: return null
        if (pairing != store.pairing.value) return null
        _check.value = Check.Known(status)
        return status
    }

    /**
     * Runs a sync to its end, unless one is running. With [terms] it's one
     * nobody asked for, which stops once the phone no longer meets them.
     */
    suspend fun sync(reason: Reason, terms: Terms? = null) {
        if (!_running.compareAndSet(null, Running())) return
        checking?.cancel()
        val (pairing, folder) = store.pairing.value to store.folder.value
        _emptied.value = false
        begun++
        val filesRead = store.filesRead
        store.filesRead = false
        // However this one ends, the wait after a stop is over.
        store.last.value?.takeIf { it.stopped }?.let { store.setLast(it.copy(stopped = false)) }
        var report: Report? = null
        // The engine keeps the folder open, a deleted one too.
        if (!folder.resolve(OWN_FOLDER).exists()) open = null
        try {
            Stop().use { stop ->
                this.stop = stop
                report = coroutineScope {
                    val watching = launch {
                        conditions.allow(terms ?: return@launch).first { !it }
                        this@Syncer.stop(Stopped.BY_TERMS)
                    }
                    usable { replica()?.sync(reason, listener, stop) }.also { watching.cancel() }
                }
            }
        } finally {
            val ran = _running.value!!
            val stopped = ran.stopped.takeIf { report?.outcome != Outcome.COMPLETE }
            stop = null
            val left = pairing != store.pairing.value || folder != store.folder.value
            // The phone holds what it held. The Library asks for the list as soon as nothing runs.
            // Sync now always has it read: files can belong to new tracks, as after an album came back from the trash.
            val same = report?.outcome == Outcome.COMPLETE && report.changedNothing() && !report.reconciled
            if (same && !left && reason != Reason.USER) store.filesRead = filesRead
            _running.value = null
            // Other apps see new, changed and removed files only after this.
            // Without a report, there's no telling whether there are any.
            if (report?.changedNothing() != true) {
                MediaScannerConnection.scanFile(context, arrayOf(folder.path), null, null)
            }
            if (report?.outcome == Outcome.COMPLETE && !left) {
                reached = report.target
                store.filled = true
            } else if (stopped == Stopped.BY_USER) {
                // Halfway to another state: a change back to this one is work, too.
                reached = null
            }
            // Before anyone hears of the end, and starts another that shouldn't be.
            if (!left) remember(report, ran.beganAt, byUser = stopped == Stopped.BY_USER)
            ended.tryEmit(Ended(report, stopped))
            // If it failed, why is on the screen already.
            if (left || report != null || stopped != null) {
                _check.value = Check.Asking
                check()
            }
        }
    }

    private fun remember(report: Report?, beganAt: Long, byUser: Boolean) {
        val endedAt = System.currentTimeMillis()
        if (report == null) {
            if (byUser) store.setLast(LastSync(beganAt, endedAt, complete = false, stopped = true))
            return
        }
        val complete = report.outcome == Outcome.COMPLETE
        // Many syncs only find that there's nothing to do, which says nothing
        // new. Files that failed stay out until they change.
        val last = store.last.value
        if (complete && report.changedNothing() && last != null && (last.complete || last.failed > 0)) return
        store.setLast(
            LastSync(
                beganAt = beganAt,
                endedAt = endedAt,
                complete = complete,
                stopped = byUser,
                message = report.message,
                files = report.files.toLong(),
                bytes = report.bytes.toLong(),
                moved = report.moved.toLong(),
                deleted = report.deleted.toLong(),
                shortBytes = report.shortBytes.toLong(),
                failed = report.failed.size,
                failures = report.failed.take(FAILURES).map { LastSync.Failure(it.path, it.error, it.detail) },
            ),
        )
    }

    /** With the app closed: one look at the server, and the sync it calls for. */
    suspend fun syncIfDue() {
        if (_running.value != null) return
        val status = ask() ?: return
        when {
            !status.dueAt(System.currentTimeMillis() / 1000, store.filled, store.last.value) -> {}
            status.requested -> sync(Reason.USER)
            !emptied() && conditions.allow(status.terms).first() -> sync(Reason.TIMER, status.terms)
        }
    }

    /**
     * With the app in sight: starts a sync whenever the server tells of a
     * change, until cancelled or the token is refused. Begins anew when the
     * folder's card is put back.
     */
    suspend fun follow() = conditions.mounted(store.folder.value).collectLatest { mounted ->
        _cardOut.value = !mounted
        // What's open of it is of no use once the card is back.
        if (mounted) followServer() else open = null
    }

    private suspend fun followServer() = coroutineScope {
        launch {
            check.collectLatest {
                while (it is Check.Away) {
                    delay(ASK_AGAIN)
                    ask()
                }
            }
        }
        val replica = usable { replica() } ?: return@coroutineScope
        // Anew on each network: what's asked over one is lost with it.
        conditions.networks.collectLatest { network ->
            if (network == null) return@collectLatest
            usable {
                while (true) {
                    check()
                    replica.watch().use { follow(it) }
                    _emptied.value = false
                }
            }
        }
    }

    /** Until a sync that waited for its terms may start: what's due is then asked anew. */
    private suspend fun follow(watch: Watch) {
        watch.synced(reached)
        var failures = 0
        var due = watch.due()
        while (true) {
            val terms = Terms(due.unmeteredOnly, due.chargingOnly).takeIf { due.reason != Reason.USER }
            _emptied.value = terms != null && emptied()
            if (_emptied.value) {
                due = watch.due(LOOK_AGAIN)
                continue
            }
            if (terms != null && !conditions.allow(terms).first()) {
                // Until the phone allows it, the server may say more: Sync now, or other settings.
                val allowed = conditions.allow(terms).filter { it }.map<Boolean, Due?> { null }
                due = merge(allowed, flow { emit(watch.next(LOOK_AGAIN)) }).first() ?: return
                continue
            }
            if (terms != null && store.last.value?.stopped == true) {
                // The watch tells of changes, but not when the last one was.
                val status = ask()
                if (status?.staysStopped(store.last.value) != false) {
                    due = watch.due(LOOK_AGAIN.takeIf { status == null })
                    continue
                }
            }
            val (report, stopped) = ended.onSubscription { SyncService.start(context, due.reason, terms) }.first()
            if (stopped == Stopped.BY_TERMS) continue
            val complete = report?.outcome == Outcome.COMPLETE
            // Stopped by hand, it waits for the next change.
            if (complete || stopped == Stopped.BY_USER) watch.synced(report?.target)
            // Tries that get nowhere are spaced out.
            failures = if (complete || report?.changedNothing() == false) 0 else minOf(failures + 1, 7)
            val again = if (report == null) LOOK_AGAIN else report.againSeconds?.toLong()?.seconds
            due = watch.due(again?.takeIf { stopped == null }?.times(1 shl maxOf(failures - 1, 0)))
        }
    }

    /** The watch's next word, [wait] as in [next]. It hears of a sync that someone starts meanwhile. */
    private suspend fun Watch.due(wait: Duration? = null): Due {
        var left = wait
        while (true) {
            val word = flow { emit(left?.let { next(it) } ?: next()) }
            when (val first = merge(word, ended).first()) {
                is Due -> return first
                is Ended -> if (first.stopped == Stopped.BY_USER || first.report?.outcome == Outcome.COMPLETE) {
                    synced(first.report?.target)
                    left = null
                }
            }
        }
    }

    /**
     * Whether the copy that was in the folder is gone. Someone likelier needed
     * the space than wants another copy: only a sync someone asks for makes one.
     */
    private fun emptied() = store.filled && !store.folder.value.resolve("$OWN_FOLDER/device.json").exists()

    /** Ends the sync under way. What the user stops stays stopped, whatever else comes. */
    fun stop(why: Stopped) {
        _running.update { if (it?.stopped == Stopped.BY_USER) it else it?.copy(stopped = why) }
        stop?.stop()
    }

    /** The server refused [pairing]'s token elsewhere. For any thread. */
    fun refused(pairing: Pairing) {
        if (pairing == store.pairing.value) _check.value = Check.Refused
    }

    /** Leaves another server or folder, and what was said of it. */
    fun reset() {
        stop(Stopped.OTHERWISE)
        checking?.cancel()
        open = null
        reached = null
        _check.value = Check.Asking
        _emptied.value = false
        _cardOut.value = false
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
            is SyncException.Stopped -> {}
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
        if (!folder.mounted()) return null
        open?.let { (forPairing, inFolder, replica) ->
            if (forPairing == pairing && inFolder == folder) return replica
        }
        val replica = withContext(Dispatchers.IO) {
            Replica.open(pairing.server, pairing.token, folder.path)
        }
        // The old one is closed with its last use, by its cleaner.
        open = Triple(pairing, folder, replica)
        replica
    }
}

/** Its next word, asking the server afresh after [wait]. */
private suspend fun Watch.next(wait: Duration): Due =
    withTimeoutOrNull(wait) { next() } ?: run {
        checkSoon()
        next()
    }

private fun Report.changedNothing() = files == 0uL && moved == 0uL && deleted == 0uL

/** Whether the [last] sync was stopped by hand and nothing has changed since. */
fun Status.staysStopped(last: LastSync?): Boolean =
    last?.stopped == true && (changedAt ?: 0) * 1000 <= last.endedAt

/**
 * Whether to sync at [now]: when someone asked for it, or else with something
 * to do, the quiet period after the last change over, and the [last] sync not
 * stopped by hand since that change. The server can't know of a new folder, or
 * a new phone in place of an old one: those aren't [filled] yet.
 */
fun Status.dueAt(now: Long, filled: Boolean, last: LastSync?): Boolean =
    requested || autoEnabled && (pendingFiles > 0u || !filled) && !staysStopped(last) &&
        now >= (changedAt ?: 0) + quietSeconds.toLong()
