package io.github.brpjerry.coversync

import android.media.MediaMetadataRetriever
import coil3.ComponentRegistry
import coil3.decode.DataSource
import coil3.decode.ImageSource
import coil3.fetch.Fetcher
import coil3.fetch.SourceFetchResult
import coil3.key.Keyer
import java.io.File
import okio.Buffer
import okio.FileSystem
import okio.Path.Companion.toOkioPath

/**
 * An album's cover for Coil to show: [large] for its page, else for the grid.
 * A large one comes from the synced folder, so another one is there once the
 * file with it [changed].
 */
data class Cover(val album: String, val version: String, val large: Boolean = false, val changed: Long? = null)

fun Album.cover(): Cover? = coverVersion?.let { Cover(id, it) }

fun Album.largeCover(library: Library): Cover? = coverVersion?.let { Cover(id, it, large = true, library.coverFile(id)?.lastModified()) }

/** Has Coil get covers from [library]. */
fun ComponentRegistry.Builder.covers(library: Library) {
    add(Keyer<Cover> { cover, _ -> cover.toString() })
    add(
        Fetcher.Factory<Cover> { cover, _, _ ->
            Fetcher {
                val source = if (cover.large) {
                    val bytes = library.largeCover(cover.album, cover.version) ?: return@Fetcher null
                    ImageSource(Buffer().write(bytes), FileSystem.SYSTEM)
                } else {
                    ImageSource(library.smallCover(cover.album, cover.version).toOkioPath(), FileSystem.SYSTEM)
                }
                SourceFetchResult(source, mimeType = null, DataSource.DISK)
            }
        },
    )
}

/** The picture in a music file's tags. */
fun embeddedCover(file: File): ByteArray? = MediaMetadataRetriever().use {
    try {
        it.setDataSource(file.path)
        it.embeddedPicture
    } catch (_: RuntimeException) {
        // Not a file Android can read.
        null
    }
}
