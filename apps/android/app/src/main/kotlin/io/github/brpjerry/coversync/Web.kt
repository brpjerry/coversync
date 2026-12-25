package io.github.brpjerry.coversync

import io.github.brpjerry.coversync.engine.WebUi
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/** The server's web UI, as a WebView of this app can open it. */
class Web(private val store: Store) {
    private val starting = Mutex()
    private var ui: WebUi? = null

    /** Throws a [io.github.brpjerry.coversync.engine.SyncException] if it can't be shown. */
    suspend fun address(pairing: Pairing): String = starting.withLock {
        val ui = ui ?: WebUi.start(store.webPort).also {
            ui = it
            store.webPort = it.port()
        }
        ui.open(pairing.server, pairing.token)
    }
}
