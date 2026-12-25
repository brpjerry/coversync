package io.github.brpjerry.coversync.ui

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import io.github.brpjerry.coversync.MainModel
import io.github.brpjerry.coversync.R

@Composable
fun PairScreen(model: MainModel) {
    val attempt by model.attempt.collectAsStateWithLifecycle()
    var server by rememberSaveable { mutableStateOf("") }
    var code by rememberSaveable { mutableStateOf("") }
    val ready = server.isNotBlank() && code.isNotBlank() && !attempt.working
    val pair = { if (ready) model.pair(server, code) }
    val scan = rememberLauncherForActivityResult(ScanContract()) { result ->
        result.contents?.let(model::readLink)
    }

    Text("Pair this phone", style = MaterialTheme.typography.headlineMedium)
    Note("On your server, open Sync setup and choose Add device. Then scan its code, or type it in.")
    Button(
        onClick = {
            scan.launch(
                ScanOptions()
                    .setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                    .setPrompt("Point the camera at the code in Add device")
                    .setBeepEnabled(false)
                    .setOrientationLocked(false),
            )
        },
        enabled = !attempt.working,
        modifier = Modifier.fillMaxWidth(),
    ) {
        Icon(painterResource(R.drawable.ic_scan), null, Modifier.size(20.dp))
        Spacer(Modifier.width(8.dp))
        Text("Scan code")
    }

    Section {
        OutlinedTextField(
            server,
            { server = it },
            Modifier.fillMaxWidth(),
            label = { Text("Server address") },
            placeholder = { Text("https://…") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(
                autoCorrectEnabled = false,
                keyboardType = KeyboardType.Uri,
                imeAction = ImeAction.Next,
            ),
        )
        OutlinedTextField(
            code,
            { code = it },
            Modifier.fillMaxWidth(),
            label = { Text("Pairing code") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(
                capitalization = KeyboardCapitalization.Characters,
                autoCorrectEnabled = false,
                imeAction = ImeAction.Go,
            ),
            keyboardActions = KeyboardActions { pair() },
        )
        OutlinedButton({ pair() }, Modifier.fillMaxWidth(), enabled = ready) {
            Text(if (attempt.working) "Pairing…" else "Pair")
        }
    }
    attempt.problem?.let { Note(it, error = true) }
}
