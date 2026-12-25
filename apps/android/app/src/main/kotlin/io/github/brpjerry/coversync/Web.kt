package io.github.brpjerry.coversync

import io.github.brpjerry.coversync.engine.RefusedListener
import io.github.brpjerry.coversync.engine.WebUi
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** The server's web UI, as a WebView of this app can open it. */
class Web(private val store: Store, private val syncer: Syncer) {
    private val starting = Mutex()
    private var ui: Pair<Pairing, WebUi>? = null

    /**
     * Each pairing has an address of its own: what one server's pages keep in
     * the WebView is nothing to another's. Throws a
     * [io.github.brpjerry.coversync.engine.SyncException] if it can't be shown.
     */
    suspend fun address(pairing: Pairing): String = starting.withLock {
        ui?.let { (forPairing, ui) -> if (forPairing == pairing) return ui.address() }
        val listener = object : RefusedListener {
            override fun refused() = syncer.refused(pairing)
        }
        val new = WebUi.start(pairing.server, pairing.token, store.webPort, listener)
        ui = pairing to new
        store.webPort = new.port()
        new.address()
    }
}
