package io.github.brpjerry.coversync

import android.app.Application
import coil3.ImageLoader
import coil3.PlatformContext
import coil3.SingletonImageLoader
import coil3.request.crossfade

class App : Application(), SingletonImageLoader.Factory {
    val store by lazy { Store(this) }
    val syncer by lazy { Syncer(this, store) }
    val web by lazy { Web(store, syncer) }
    val library by lazy { Library(this, store, syncer) }
    val queue by lazy { QueueStore(this) }

    override fun onCreate() {
        super.onCreate()
        Native.init(this)
        if (store.pairing.value != null) AutoSync.schedule(this)
    }

    override fun newImageLoader(context: PlatformContext): ImageLoader =
        ImageLoader.Builder(context).components { covers(library) }.crossfade(true).build()
}
