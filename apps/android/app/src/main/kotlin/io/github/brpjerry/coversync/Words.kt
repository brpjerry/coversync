package io.github.brpjerry.coversync

import android.content.Context
import android.text.format.Formatter
import io.github.brpjerry.coversync.engine.Phase
import java.io.File

/** A sync's state for the screen and the notification. */
data class RunningWords(val title: String, val detail: String?, val fraction: Float?)

fun Running.words(context: Context): RunningWords {
    val now = phase
    val progress = progress
    return when {
        stopping -> RunningWords("Stopping", null, null)
        now is Phase.Checking -> RunningWords("Checking the folder", null, null)
        progress != null && progress.bytesTotal > 0u -> RunningWords(
            title = "Syncing ${count(progress.files)} of ${files(progress.filesTotal)}",
            detail = "${size(context, progress.bytes)} of ${size(context, progress.bytesTotal)}" +
                if (progress.rate > 0u) ", ${size(context, progress.rate)}/s" else "",
            fraction = (progress.bytes.toDouble() / progress.bytesTotal.toDouble()).toFloat().coerceIn(0f, 1f),
        )
        else -> RunningWords("Syncing", null, null)
    }
}

fun count(n: ULong): String = "%,d".format(n.toLong())

fun files(n: ULong): String = if (n == 1uL) "1 file" else "${count(n)} files"

fun size(context: Context, bytes: ULong): String = Formatter.formatShortFileSize(context, bytes.toLong())

/**
 * A folder as people know it: `Music/Coversync` rather than
 * `/storage/emulated/0/Music/Coversync`.
 */
fun folderName(folder: File, internal: File): String =
    folder.relativeToOrNull(internal)?.path?.takeUnless { it.startsWith("..") } ?: folder.path

/**
 * The path of a folder picked in Android's own picker, by the ID it has there:
 * `primary:Music/Coversync`, or `1A2B-3C4D:Music` on a card. None for a whole
 * volume, or for what isn't a folder on this phone's storage.
 */
fun pickedFolder(id: String, internal: File): File? {
    val (volume, path) = id.split(':', limit = 2).takeIf { it.size == 2 } ?: return null
    if (path.isBlank() || path.split('/').any { it == ".." }) return null
    return when {
        volume == "primary" -> internal.resolve(path)
        Regex("[0-9A-Fa-f-]+").matches(volume) -> File("/storage").resolve(volume).resolve(path)
        else -> null
    }
}
