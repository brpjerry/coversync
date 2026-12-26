package io.github.brpjerry.coversync.ui

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.os.Build
import android.provider.Settings
import android.text.format.DateUtils
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.annotation.DrawableRes
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.net.toUri
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.brpjerry.coversync.Check
import io.github.brpjerry.coversync.LastSync
import io.github.brpjerry.coversync.LibraryModel
import io.github.brpjerry.coversync.MainModel
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.Running
import io.github.brpjerry.coversync.Trouble
import io.github.brpjerry.coversync.count
import io.github.brpjerry.coversync.doing
import io.github.brpjerry.coversync.engine.Status
import io.github.brpjerry.coversync.files
import io.github.brpjerry.coversync.longDuration
import io.github.brpjerry.coversync.size
import io.github.brpjerry.coversync.timeLeft
import io.github.brpjerry.coversync.waitWords
import io.github.brpjerry.coversync.words
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/** How a sync is doing, or how things stand without one. */
@Composable
fun SyncScreen(model: MainModel, library: LibraryModel) {
    val running by model.running.collectAsStateWithLifecycle()
    val emptied by model.emptied.collectAsStateWithLifecycle()
    val cardOut by model.cardOut.collectAsStateWithLifecycle()
    val last by model.last.collectAsStateWithLifecycle()

    when (val now = running) {
        null -> {
            Standing(model, library)
            LastSection(model)
            // The server doesn't know when the folder is new, emptied or gone.
            if (!cardOut && !emptied && (model.filled || last != null)) RoomSection(model, library)
        }
        else -> {
            UnderWay(now, model::stop)
            CopyingSection(now)
        }
    }
}

@Composable
private fun UnderWay(running: Running, stop: () -> Unit) {
    val context = LocalContext.current
    val fraction = running.words(context).fraction
    val progress = running.progress?.takeIf { fraction != null }

    Hero(running.doing(), ring = {
        if (fraction == null) {
            Turning()
        } else {
            val shown by animateFloatAsState(fraction, tween(900))
            Ring(shown)
            Text("${(fraction * 100).toInt()}%", fontSize = 38.sp, fontWeight = FontWeight.SemiBold, style = NUMBERS)
        }
    })
    Section {
        if (progress != null) {
            Fact("Files", "${count(progress.files)} of ${count(progress.filesTotal)}")
            Fact("Data", "${size(context, progress.bytes)} of ${size(context, progress.bytesTotal)}")
            Fact("Speed", if (progress.rate > 0u) "${size(context, progress.rate)}/s" else "–")
            Fact("Time left", progress.timeLeft() ?: "–")
        }
        Fact("Started", clock(context, running.beganAt))
    }
    OutlinedButton(stop, Modifier.fillMaxWidth(), enabled = !running.stopping) {
        Icon(painterResource(R.drawable.ic_stop), null, Modifier.size(20.dp))
        Spacer(Modifier.width(8.dp))
        Text("Stop")
    }
}

/** The files being copied. More than a few only wait for their turn to be saved. */
@Composable
private fun CopyingSection(running: Running) {
    val paths = running.progress?.downloading.orEmpty().take(4)
    if (paths.isEmpty()) return
    Section(Modifier.animateContentSize()) {
        Title("Copying now")
        for (path in paths) key(path) { PathLines(path) }
    }
}

/** Whether the phone has everything, or what's in the way, with the button that helps. */
@Composable
private fun Standing(model: MainModel, library: LibraryModel) {
    val check by model.check.collectAsStateWithLifecycle()
    val emptied by model.emptied.collectAsStateWithLifecycle()
    val cardOut by model.cardOut.collectAsStateWithLifecycle()
    val storageAllowed by model.storageAllowed.collectAsStateWithLifecycle()
    val phone by model.phone.collectAsStateWithLifecycle()
    val trouble by library.trouble.collectAsStateWithLifecycle()
    val last by model.last.collectAsStateWithLifecycle()
    val now = check
    val quiet = MaterialTheme.colorScheme.outline
    val error = MaterialTheme.colorScheme.error

    when {
        now == Check.Refused || trouble == Trouble.REFUSED -> {
            Hero(
                "This phone was removed from the server", "Pair it again to go on syncing. The music in the folder stays.",
                R.drawable.ic_alert, error,
            )
            Button(model::unpair, Modifier.fillMaxWidth()) { Text("Pair again") }
        }
        !storageAllowed -> {
            Hero(
                "Allow access to your files",
                "Coversync keeps your library in a folder where other music apps can play it too. Android calls this All files access.",
                R.drawable.ic_folder, warning,
            )
            val context = LocalContext.current
            Button({ context.askForFiles() }, Modifier.fillMaxWidth()) { Text("Open settings") }
        }
        cardOut -> {
            Hero("The SD card isn't in", "Put it back in to go on syncing.", R.drawable.ic_folder, warning)
            FolderButton(model)
        }
        emptied -> {
            Hero(
                "The folder was emptied or isn't there",
                "Sync now downloads your library again.",
                R.drawable.ic_folder, warning,
            )
            SyncButton(model)
            FolderButton(model)
        }
        now is Check.Failed -> {
            Hero("Can't sync", now.reason, R.drawable.ic_alert, error)
            SyncButton(model)
            FolderButton(model)
        }
        phone?.online == false -> {
            // One that was stopped may wait for more than that.
            val why = "Syncs once the phone is online.".takeIf { last?.stopped != true }
            Hero("Offline", why, R.drawable.ic_cloud_off, quiet)
            SyncButton(model)
        }
        now is Check.Away -> {
            Hero("Can't reach the server", now.reason.replaceFirstChar(Char::uppercase), R.drawable.ic_cloud_off, quiet)
            SyncButton(model)
        }
        now is Check.Known -> {
            Known(model, now.status)
            SyncButton(model)
        }
        else -> {
            Hero("Asking the server…", ring = { Turning() })
            SyncButton(model)
        }
    }
}

@Composable
private fun Known(model: MainModel, status: Status) {
    val phone by model.phone.collectAsStateWithLifecycle()
    val last by model.last.collectAsStateWithLifecycle()
    val context = LocalContext.current
    val short = last?.shortBytes ?: 0
    val failed = last?.failed ?: 0
    when {
        // What doesn't fit stays pending.
        short > 0 && status.pendingFiles > 0u -> Hero(
            "Not enough room", "This phone needs ${size(context, short.toULong())} more free space for the rest of your library.",
            R.drawable.ic_alert, warning,
        )
        status.pendingFiles > 0u || status.preparing == 0uL && !model.filled && failed == 0 -> {
            val size = "${size(context, status.pendingBytes)} to download.".takeIf { status.pendingBytes > 0u }
            val why = phone?.let { waitWords(status, it, last, now(), { at -> clock(context, at) }) }
            Hero(
                if (status.pendingFiles > 0u) "${files(status.pendingFiles)} to sync" else "Not synced yet",
                listOfNotNull(size, why).joinToString(" "), R.drawable.ic_clock,
            )
        }
        status.preparing > 0u ->
            Hero("The server is preparing ${files(status.preparing)}", "They sync once they're ready.", R.drawable.ic_clock)
        failed > 0 ->
            Hero("${files(failed.toULong())} couldn't be copied", "Everything else is up to date.", R.drawable.ic_alert, warning)
        else -> Hero("Up to date", null, R.drawable.ic_check)
    }
}

@Composable
private fun SyncButton(model: MainModel) {
    // Without it the sync runs all the same, only out of sight.
    val notify = rememberLauncherForActivityResult(RequestPermission()) { model.sync() }
    Button(
        onClick = {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                notify.launch(Manifest.permission.POST_NOTIFICATIONS)
            } else {
                model.sync()
            }
        },
        modifier = Modifier.fillMaxWidth(),
    ) {
        Icon(painterResource(R.drawable.ic_sync), null, Modifier.size(20.dp))
        Spacer(Modifier.width(8.dp))
        Text("Sync now")
    }
}

@Composable
private fun LastSection(model: MainModel) {
    val last = model.last.collectAsStateWithLifecycle().value ?: return
    val context = LocalContext.current
    Section {
        Title("Last sync")
        Fact("When", moment(context, last.endedAt, now()))
        Fact("Took", if (last.took < 60_000) "${(last.took / 1000).coerceAtLeast(1)} s" else longDuration(last.took))
        val size = if (last.bytes > 0) ", ${size(context, last.bytes.toULong())}" else ""
        Fact("Copied", if (last.files > 0) files(last.files.toULong()) + size else "Nothing")
        if (last.moved > 0) Fact("Moved", files(last.moved.toULong()))
        if (last.deleted > 0) Fact("Deleted", files(last.deleted.toULong()))
        when {
            last.failed > 0 -> Failures(last)
            last.stopped -> Note("It was stopped before the end.")
            !last.complete -> Note(last.message?.replaceFirstChar(Char::uppercase) ?: "It didn't get to the end.")
        }
    }
}

@Composable
private fun Failures(last: LastSync) {
    var all by rememberSaveable { mutableStateOf(false) }
    Text(
        "${files(last.failed.toULong())} couldn't be copied. The next syncs leave " +
            (if (last.failed == 1) "it out until it changes" else "them out until they change") +
            ", or until you choose Retry in Sync setup on the server.",
        style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.error,
    )
    val shown = if (all) last.failures else last.failures.take(3)
    for (failure in shown) PathLines(failure.path, failure.words())
    val more = last.failed - shown.size
    when {
        more == 0 -> {}
        all -> Note("And ${count(more.toULong())} more.")
        else -> TextButton({ all = true }) { Text("Show all") }
    }
}

/** What the music takes of the storage it's on. */
@Composable
private fun RoomSection(model: MainModel, library: LibraryModel) {
    val folder by model.folder.collectAsStateWithLifecycle()
    val held by library.files.collectAsStateWithLifecycle()
    val room by produceState<Pair<Long, Long>?>(null, folder, held, now()) {
        value = withContext(Dispatchers.IO) { folder.totalSpace to folder.usableSpace }
    }
    val (total, free) = room ?: return
    // No such folder now.
    if (total == 0L) return
    val context = LocalContext.current
    Section {
        Title("Storage")
        val other = (total - free - held.bytes).coerceAtLeast(0)
        val parts = listOf(
            Triple("Your library", held.bytes, MaterialTheme.colorScheme.primary),
            Triple("Other files", other, MaterialTheme.colorScheme.outline),
            Triple("Free", free, MaterialTheme.colorScheme.outlineVariant),
        )
        Row(Modifier.fillMaxWidth().height(10.dp).clip(CircleShape)) {
            for ((_, bytes, color) in parts) if (bytes > 0) Box(Modifier.weight(bytes.toFloat()).fillMaxHeight().background(color))
        }
        for ((name, bytes, color) in parts) Fact(name, size(context, bytes.toULong()), color)
    }
}

/** The page's head: a ring around how it stands, and that in words. */
@Composable
private fun Hero(title: String, text: String? = null, ring: @Composable () -> Unit) = Column(
    Modifier.fillMaxWidth().padding(vertical = 8.dp).semantics(mergeDescendants = true) {},
    Arrangement.spacedBy(6.dp),
    Alignment.CenterHorizontally,
) {
    Box(Modifier.padding(bottom = 12.dp).size(148.dp), Alignment.Center) { ring() }
    Text(title, style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center)
    if (text != null) Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
}

@Composable
private fun Hero(
    title: String, text: String?, @DrawableRes icon: Int, color: Color = MaterialTheme.colorScheme.primary,
) = Hero(title, text) {
    Box(Modifier.fillMaxSize().border(RING, color.copy(alpha = 0.35f), CircleShape))
    Icon(painterResource(icon), null, Modifier.fillMaxSize(0.4f), color)
}

@Composable
private fun Ring(fraction: Float) = CircularProgressIndicator(
    { fraction }, Modifier.fillMaxSize().clearAndSetSemantics {},
    strokeWidth = RING, trackColor = MaterialTheme.colorScheme.outlineVariant,
)

/** While there's no telling how long it takes. */
@Composable
private fun Turning() = CircularProgressIndicator(
    Modifier.fillMaxSize(), strokeWidth = RING, trackColor = MaterialTheme.colorScheme.outlineVariant,
)

private val RING = 9.dp

@Composable
private fun Title(text: String) = Text(text, style = MaterialTheme.typography.titleMedium)

/** A line of a table. Large text takes two. */
@Composable
private fun Fact(name: String, value: String, dot: Color? = null) = FlowRow(
    Modifier.fillMaxWidth().semantics(mergeDescendants = true) {},
    Arrangement.SpaceBetween,
) {
    Row(Modifier.padding(end = 16.dp), Arrangement.spacedBy(8.dp), Alignment.CenterVertically) {
        if (dot != null) Box(Modifier.size(10.dp).background(dot, CircleShape))
        Text(name, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
    Text(value, style = NUMBERS)
}

/** A file's name over its folder, or over [why]. */
@Composable
private fun PathLines(path: String, why: String? = null) = Column(Modifier.semantics(mergeDescendants = true) {}) {
    Text(path.substringAfterLast('/'), maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
    Text(
        why ?: path.substringBeforeLast('/', "").replace("/", " / "),
        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
        maxLines = if (why == null) 1 else 3, overflow = if (why == null) TextOverflow.StartEllipsis else TextOverflow.Ellipsis,
    )
}

/** The time, which goes on while the page is open. */
@Composable
private fun now(): Long = produceState(System.currentTimeMillis()) {
    while (true) {
        delay(10_000)
        value = System.currentTimeMillis()
    }
}.value

private fun clock(context: Context, at: Long): String = DateUtils.formatDateTime(context, at, DateUtils.FORMAT_SHOW_TIME)

/** "5 minutes ago, 4:55 PM", "Yesterday, 4:55 PM". */
private fun moment(context: Context, at: Long, now: Long): String = if (now - at < DateUtils.MINUTE_IN_MILLIS) {
    "Just now"
} else {
    DateUtils.getRelativeDateTimeString(context, at, DateUtils.MINUTE_IN_MILLIS, DateUtils.WEEK_IN_MILLIS, 0).toString()
}

private fun Context.askForFiles() {
    val here = "package:$packageName".toUri()
    try {
        startActivity(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, here))
    } catch (_: ActivityNotFoundException) {
        startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION))
    }
}
