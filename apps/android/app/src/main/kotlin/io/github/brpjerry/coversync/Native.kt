package io.github.brpjerry.coversync

import android.content.Context

/** Sets up the Rust side (`crates/coversync-ffi`), before any other use of it. */
object Native {
    init {
        System.loadLibrary("coversync_ffi")
    }

    /** Certificates are checked, and lines logged, through Android. */
    @JvmStatic
    external fun init(context: Context)
}
