package io.github.brpjerry.coversync

import android.app.Application
import android.os.Build
import android.os.Environment
import android.provider.Settings
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import io.github.brpjerry.coversync.engine.PairException
import io.github.brpjerry.coversync.engine.PairLink
import io.github.brpjerry.coversync.engine.pair
import io.github.brpjerry.coversync.engine.readPairLink
import java.io.File
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** How the pairing under way is doing. */
data class PairAttempt(val working: Boolean = false, val problem: String? = null)

class MainModel(app: Application) : AndroidViewModel(app) {
    private val store = (app as App).store
    private val syncer = (app as App).syncer
    private val _link = MutableStateFlow<PairLink?>(null)
    private val _attempt = MutableStateFlow(PairAttempt())
    private val _storageAllowed = MutableStateFlow(Environment.isExternalStorageManager())

    val pairing = store.pairing
    val folder = store.folder
    val running = syncer.running
    val check = syncer.check
    val last = syncer.last

    /** A link that was opened or scanned, until the user has answered it. */
    val link: StateFlow<PairLink?> = _link.asStateFlow()
    val attempt: StateFlow<PairAttempt> = _attempt.asStateFlow()

    /** Whether the user gave "All files access". */
    val storageAllowed: StateFlow<Boolean> = _storageAllowed.asStateFlow()

    fun readLink(text: String) {
        val link = readPairLink(text)
        _link.value = link
        val problem = "That isn't a pairing code from Add device.".takeIf { link == null }
        _attempt.update { it.copy(problem = problem) }
    }

    fun dismissLink() {
        _link.value = null
    }

    fun dismissProblem() = _attempt.update { it.copy(problem = null) }

    fun pair(server: String, code: String) {
        if (_attempt.value.working) return
        _link.value = null
        _attempt.value = PairAttempt(working = true)
        viewModelScope.launch {
            _attempt.value = try {
                val paired = pair(server, code, phoneName(), BuildConfig.VERSION_NAME)
                store.pair(Pairing(paired.server, paired.name, paired.token))
                syncer.reset()
                refresh()
                PairAttempt()
            } catch (e: PairException.Failed) {
                PairAttempt(problem = listOfNotNull(e.reason, e.detail).joinToString("\n"))
            }
        }
    }

    fun unpair() {
        if (_attempt.value.working) return
        store.unpair()
        syncer.reset()
        _attempt.value = PairAttempt()
    }

    fun setFolder(folder: File) {
        store.setFolder(folder)
        syncer.reset()
        refresh()
    }

    /** Looks again at what may have changed while the app was out of sight. */
    fun refresh() {
        _storageAllowed.value = Environment.isExternalStorageManager()
        syncer.check()
    }

    fun sync() = SyncService.start(getApplication())

    fun stop() = syncer.stop()

    /** The name the user gave the phone, or its model. */
    private fun phoneName(): String =
        Settings.Global.getString(getApplication<App>().contentResolver, Settings.Global.DEVICE_NAME)
            ?: Build.MODEL
}
