package io.github.brpjerry.coversync

import android.app.Application

class App : Application() {
    val store by lazy { Store(this) }
    val syncer by lazy { Syncer(store) }

    override fun onCreate() {
        super.onCreate()
        Native.init(this)
    }
}
