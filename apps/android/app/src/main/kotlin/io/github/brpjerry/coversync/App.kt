package io.github.brpjerry.coversync

import android.app.Application

class App : Application() {
    val store by lazy { Store(this) }
    val syncer by lazy { Syncer(this, store) }
    val web by lazy { Web(store, syncer) }

    override fun onCreate() {
        super.onCreate()
        Native.init(this)
        if (store.pairing.value != null) AutoSync.schedule(this)
    }
}
