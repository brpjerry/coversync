package io.github.brpjerry.coversync

import android.content.Context
import android.text.format.Formatter
import io.github.brpjerry.coversync.engine.Phase
import io.github.brpjerry.coversync.engine.Progress
import io.github.brpjerry.coversync.engine.Status
import java.io.File
import java.util.Locale
import kotlin.math.roundToLong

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

/** When the phone syncs by itself, by its settings on the server. */
fun autoSyncWords(status: Status): String = when {
    !status.autoEnabled -> "Off"
    else -> "On" + (if (status.unmeteredOnly) ", on Wi-Fi only" else ", on any network") +
        if (status.chargingOnly) ", while charging" else ""
}

/** What a sync is doing now. */
fun Running.doing(): String = if (stopping) "Stopping" else when (val now = phase) {
    Phase.Starting -> "Starting"
    Phase.Checking -> "Checking the folder"
    is Phase.Planned -> if (now.moves + now.deletes > 0u) "Moving and deleting files" else "Copying files"
    Phase.Downloading -> "Copying files"
    Phase.Ending -> "Finishing"
}

/** How long the rest takes at this rate: none while there's no telling. */
fun Progress.timeLeft(): String? {
    if (rate == 0uL || bytesTotal <= bytes) return null
    val seconds = ((bytesTotal - bytes) / rate).toLong()
    return if (seconds < 60) "Less than a minute" else "About ${longDuration(seconds * 1000)}"
}

/** Why what's to sync isn't synced yet. Times are in milliseconds since 1970, which [clock] puts in words. */
fun waitWords(status: Status, phone: Phone, last: LastSync?, now: Long, clock: (Long) -> String): String {
    val changedAt = (status.changedAt ?: 0) * 1000
    val quietAt = changedAt + status.quietSeconds.toLong() * 1000
    val terms = listOfNotNull(
        if (status.unmeteredOnly) "on Wi-Fi" else "online",
        "charging".takeIf { status.chargingOnly },
    )
    return when {
        !status.autoEnabled -> "Auto sync is off for this phone."
        !phone.allows(status.terms) -> "Syncs once the phone is ${terms.joinToString(" and ")}."
        last?.stopped == true && changedAt <= last.endedAt ->
            "The last sync was stopped. The next one starts when your library changes."
        now < quietAt -> "Syncs at ${clock(quietAt)} if nothing else changes."
        else -> "The next sync starts soon."
    }
}

/** Why a file couldn't be put in the folder. */
fun LastSync.Failure.words(): String = when (error) {
    "no_space" -> "No space left"
    "path_too_long" -> "Its path is too long for this phone"
    else -> "Couldn't be saved: ${detail ?: error}"
}

fun count(n: ULong): String = "%,d".format(n.toLong())

fun files(n: ULong): String = if (n == 1uL) "1 file" else "${count(n)} files"

fun size(context: Context, bytes: ULong): String = Formatter.formatShortFileSize(context, bytes.toLong())

/**
 * A folder as people know it: `Music/Coversync` rather than
 * `/storage/emulated/0/Music/Coversync`, and `Music on the SD card` rather than
 * `/storage/1A2B-3C4D/Music`.
 */
fun folderName(folder: File, internal: File): String =
    folder.relativeToOrNull(internal)?.path?.takeUnless { it.startsWith("..") }
        ?: Regex("/storage/[0-9A-Fa-f-]+/(.+)").matchEntire(folder.path)?.let { "${it.groupValues[1]} on the SD card" }
        ?: folder.path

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

fun albums(n: Int): String = if (n == 1) "1 album" else "${count(n.toULong())} albums"

fun tracks(n: Int): String = if (n == 1) "1 track" else "${count(n.toULong())} tracks"

/** A track's length: "3:07", "1:02:45". */
fun duration(ms: Long): String {
    val seconds = (ms / 1000.0).roundToLong()
    val (h, m) = seconds / 3600 to seconds / 60 % 60
    fun two(n: Long) = n.toString().padStart(2, '0')
    return if (h > 0) "$h:${two(m)}:${two(seconds % 60)}" else "$m:${two(seconds % 60)}"
}

/** An album's length: "37 min", "1 h 12 min". */
fun longDuration(ms: Long): String {
    val minutes = (ms / 60_000.0).roundToLong()
    return if (minutes >= 60) "${minutes / 60} h ${minutes % 60} min" else "$minutes min"
}

/** "FLAC · 16/44.1", or "MP3 · 320 kbps". */
fun Track.quality(): String {
    val detail = when {
        bitDepth != null && sampleRate != null -> "$bitDepth/${"%.1f".format(Locale.ROOT, sampleRate / 1000.0).removeSuffix(".0")}"
        bitrate != null -> "$bitrate kbps"
        else -> return format
    }
    return "$format · $detail"
}
