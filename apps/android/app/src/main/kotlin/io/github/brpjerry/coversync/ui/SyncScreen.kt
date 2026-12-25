package io.github.brpjerry.coversync.ui

import android.Manifest
import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Intent
import android.os.Build
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.Settings
import android.text.format.DateUtils
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.OpenDocumentTree
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.brpjerry.coversync.Check
import io.github.brpjerry.coversync.MainModel
import io.github.brpjerry.coversync.ManageActivity
import io.github.brpjerry.coversync.OWN_FOLDER
import io.github.brpjerry.coversync.Pairing
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.Running
import io.github.brpjerry.coversync.autoSyncWords
import io.github.brpjerry.coversync.engine.Outcome
import io.github.brpjerry.coversync.engine.Status
import io.github.brpjerry.coversync.files
import io.github.brpjerry.coversync.folderName
import io.github.brpjerry.coversync.pickedFolder
import io.github.brpjerry.coversync.size
import io.github.brpjerry.coversync.words
import java.io.File

@Composable
fun SyncScreen(model: MainModel, pairing: Pairing) {
    val running by model.running.collectAsStateWithLifecycle()
    val storageAllowed by model.storageAllowed.collectAsStateWithLifecycle()
    val attempt by model.attempt.collectAsStateWithLifecycle()

    Text("Coversync", style = MaterialTheme.typography.headlineMedium)
    attempt.problem?.let { Note(it, error = true) }
    if (attempt.working) Note("Pairing…")
    if (storageAllowed) {
        LibrarySection(model, running)
        AutoSyncSection(model)
    } else {
        StorageSection()
    }
    FolderSection(model, enabled = running == null)
    ServerSection(model, pairing, enabled = running == null && !attempt.working)
}

@Composable
private fun StorageSection() = Section {
    val context = LocalContext.current
    Text("Allow access to your files", style = MaterialTheme.typography.titleMedium)
    Note("Coversync keeps the Library in a folder where other music apps can play it too. Android calls this All files access.")
    Button(
        onClick = {
            val here = "package:${context.packageName}".toUri()
            try {
                context.startActivity(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, here))
            } catch (_: ActivityNotFoundException) {
                context.startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION))
            }
        },
        modifier = Modifier.fillMaxWidth(),
    ) { Text("Open settings") }
}

@Composable
private fun LibrarySection(model: MainModel, running: Running?) = Section {
    val check by model.check.collectAsStateWithLifecycle()
    val last by model.last.collectAsStateWithLifecycle()
    val context = LocalContext.current
    // Without it the sync runs all the same, only out of sight.
    val notify = rememberLauncherForActivityResult(RequestPermission()) { model.sync() }

    if (running != null) {
        val words = running.words(context)
        Text(words.title, style = MaterialTheme.typography.titleMedium)
        when (val fraction = words.fraction) {
            null -> LinearProgressIndicator(Modifier.fillMaxWidth())
            else -> LinearProgressIndicator({ fraction }, Modifier.fillMaxWidth())
        }
        words.detail?.let { Note(it) }
        OutlinedButton(model::stop, Modifier.fillMaxWidth(), enabled = !running.stopping) {
            Icon(painterResource(R.drawable.ic_stop), null, Modifier.size(20.dp))
            Spacer(Modifier.width(8.dp))
            Text("Stop")
        }
        return@Section
    }

    when (val now = check) {
        Check.Asking -> Text("Asking the server…", style = MaterialTheme.typography.titleMedium)
        is Check.Known -> {
            StatusWords(now.status)
            last?.let { Note(it) }
        }
        is Check.Away -> {
            Text("Can't reach the server", style = MaterialTheme.typography.titleMedium)
            Note("A sync that was cut short picks up where it stopped.")
            Note(now.reason)
        }
        is Check.Failed -> {
            Text("Can't sync", style = MaterialTheme.typography.titleMedium)
            Note(now.reason, error = true)
        }
        Check.Refused -> {
            Text("This phone was removed from the server", style = MaterialTheme.typography.titleMedium)
            Note("Pair it again to go on syncing. The music in the folder stays.")
            Button(model::unpair, Modifier.fillMaxWidth()) { Text("Pair again") }
            return@Section
        }
    }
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
private fun StatusWords(status: Status) {
    val context = LocalContext.current
    Text(
        when {
            status.pendingFiles > 0u -> "${files(status.pendingFiles)} to sync"
            status.preparing > 0u -> "The server is preparing ${files(status.preparing)}"
            status.lastAt == null -> "Not synced yet"
            else -> "Up to date"
        },
        style = MaterialTheme.typography.titleMedium,
    )
    if (status.pendingBytes > 0u) Note("${size(context, status.pendingBytes)} to download")
    status.lastAt?.let {
        val at = it * DateUtils.SECOND_IN_MILLIS
        val now = System.currentTimeMillis()
        val ago = if (now - at < DateUtils.MINUTE_IN_MILLIS) {
            "just now"
        } else {
            DateUtils.getRelativeTimeSpanString(at, now, DateUtils.MINUTE_IN_MILLIS)
        }
        Note(if (status.lastOutcome == Outcome.COMPLETE) "Last synced $ago" else "Last tried $ago")
    }
}

@Composable
private fun AutoSyncSection(model: MainModel) {
    val check by model.check.collectAsStateWithLifecycle()
    val backgroundAllowed by model.backgroundAllowed.collectAsStateWithLifecycle()
    val status = (check as? Check.Known)?.status ?: return
    val context = LocalContext.current
    Section {
        Text("Auto sync", style = MaterialTheme.typography.titleMedium)
        Text(autoSyncWords(status))
        Note("Change this for the phone in Sync setup on the server.")
        if (status.autoEnabled && !backgroundAllowed) {
            Note("If you don't open Coversync for a while, Android puts its syncs off, unless you let it run in the background.")
            OutlinedButton(
                onClick = {
                    val here = "package:${context.packageName}".toUri()
                    @SuppressLint("BatteryLife") // Not on Google Play, whose rule this is.
                    val ask = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, here)
                    context.startActivity(ask)
                },
                modifier = Modifier.fillMaxWidth(),
            ) { Text("Allow in the background") }
        }
    }
}

@Composable
private fun FolderSection(model: MainModel, enabled: Boolean) = Section {
    val folder by model.folder.collectAsStateWithLifecycle()
    var problem by remember { mutableStateOf<String?>(null) }
    var asking by rememberSaveable { mutableStateOf<File?>(null) }
    val internal = Environment.getExternalStorageDirectory()
    val pick = rememberLauncherForActivityResult(OpenDocumentTree()) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        val picked = pickedFolder(DocumentsContract.getTreeDocumentId(uri), internal)
            .takeIf { uri.authority == "com.android.externalstorage.documents" }
        problem = if (picked == null) "Choose a folder on this phone's storage." else null
        when {
            picked == null -> {}
            // Its first sync starts by itself.
            picked.list()?.isEmpty() == true || picked.resolve(OWN_FOLDER).exists() -> model.setFolder(picked)
            else -> asking = picked
        }
    }

    Text("Folder", style = MaterialTheme.typography.titleMedium)
    Text(folderName(folder, internal))
    problem?.let { Note(it, error = true) }
    OutlinedButton({ pick.launch(null) }, Modifier.fillMaxWidth(), enabled) {
        Icon(painterResource(R.drawable.ic_folder), null, Modifier.size(20.dp))
        Spacer(Modifier.width(8.dp))
        Text("Change folder")
    }

    asking?.let {
        AlertDialog(
            onDismissRequest = { asking = null },
            title = { Text("Use a folder with files in it?") },
            text = {
                Text(
                    "Syncing replaces a file in ${folderName(it, internal)} that has the same path and " +
                        "name as one in the Library. Other files stay as they are.",
                )
            },
            confirmButton = {
                TextButton({
                    asking = null
                    model.setFolder(it)
                }) { Text("Use folder") }
            },
            dismissButton = { TextButton({ asking = null }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun ServerSection(model: MainModel, pairing: Pairing, enabled: Boolean) = Section {
    var asking by rememberSaveable { mutableStateOf(false) }
    val context = LocalContext.current

    Text("Server", style = MaterialTheme.typography.titleMedium)
    Text(pairing.server)
    Note("This phone is called ${pairing.device} there.")
    if (pairing.manages) {
        val check by model.check.collectAsStateWithLifecycle()
        OutlinedButton(
            onClick = { context.startActivity(Intent(context, ManageActivity::class.java)) },
            modifier = Modifier.fillMaxWidth(),
            enabled = check != Check.Refused,
        ) { Text("Manage library") }
    }
    OutlinedButton({ asking = true }, Modifier.fillMaxWidth(), enabled) { Text("Unpair") }

    if (asking) {
        AlertDialog(
            onDismissRequest = { asking = false },
            title = { Text("Unpair this phone?") },
            text = {
                Text(
                    "It stops syncing. The music in the folder stays. To carry on later, choose " +
                        "Replace an existing device when you add it again.",
                )
            },
            confirmButton = {
                TextButton({
                    asking = false
                    model.unpair()
                }) { Text("Unpair") }
            },
            dismissButton = { TextButton({ asking = false }) { Text("Cancel") } },
        )
    }
}
