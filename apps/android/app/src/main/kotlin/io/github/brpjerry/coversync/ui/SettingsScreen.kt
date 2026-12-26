package io.github.brpjerry.coversync.ui

import android.annotation.SuppressLint
import android.content.Intent
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.OpenDocumentTree
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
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
import io.github.brpjerry.coversync.OWN_FOLDER
import io.github.brpjerry.coversync.Pairing
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.autoSyncWords
import io.github.brpjerry.coversync.folderName
import io.github.brpjerry.coversync.pickedFolder
import java.io.File

@Composable
fun SettingsScreen(model: MainModel, pairing: Pairing) {
    val running by model.running.collectAsStateWithLifecycle()
    val attempt by model.attempt.collectAsStateWithLifecycle()

    attempt.problem?.let { Note(it, error = true) }
    if (attempt.working) Note("Pairing…")
    AutoSyncSection(model)
    FolderSection(model, enabled = running == null)
    ServerSection(model, pairing, enabled = running == null && !attempt.working)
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

    Text("Folder", style = MaterialTheme.typography.titleMedium)
    Text(folderName(folder, Environment.getExternalStorageDirectory()))
    FolderButton(model, enabled)
}

/** Picks another folder to sync into. */
@Composable
fun FolderButton(model: MainModel, enabled: Boolean = true) {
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

    Text("Server", style = MaterialTheme.typography.titleMedium)
    Text(pairing.server)
    Note("This phone is called ${pairing.device} there.")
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
