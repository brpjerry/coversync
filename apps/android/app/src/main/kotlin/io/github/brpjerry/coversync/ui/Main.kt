package io.github.brpjerry.coversync.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import io.github.brpjerry.coversync.MainModel

@Composable
fun Main(model: MainModel) {
    val pairing by model.pairing.collectAsStateWithLifecycle()
    val link by model.link.collectAsStateWithLifecycle()

    LifecycleResumeEffect(Unit) {
        model.refresh()
        // Seen by now; a link or scan that comes back with another is read later.
        onPauseOrDispose { model.dismissProblem() }
    }

    // Anew for another server or folder, or once files are allowed.
    val folder by model.folder.collectAsStateWithLifecycle()
    val storageAllowed by model.storageAllowed.collectAsStateWithLifecycle()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(pairing, folder, storageAllowed) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) { model.follow() }
    }

    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column(
            Modifier
                .safeDrawingPadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Column(Modifier.widthIn(max = 560.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                when (val paired = pairing) {
                    null -> PairScreen(model)
                    else -> SyncScreen(model, paired)
                }
            }
        }
    }

    // A link can come from any web page, so it only ever leads to a question.
    link?.let {
        AlertDialog(
            onDismissRequest = model::dismissLink,
            title = { Text("Pair with this server?") },
            text = {
                Text(
                    it.server + if (pairing != null) {
                        "\n\nThis replaces the pairing with ${pairing?.server}."
                    } else {
                        ""
                    },
                )
            },
            confirmButton = { TextButton({ model.pair(it.server, it.code) }) { Text("Pair") } },
            dismissButton = { TextButton(model::dismissLink) { Text("Cancel") } },
        )
    }
}

/** A raised card, as the web UI has them. */
@Composable
fun Section(content: @Composable ColumnScope.() -> Unit) = Surface(
    Modifier.fillMaxWidth(),
    shape = RoundedCornerShape(14.dp),
    color = MaterialTheme.colorScheme.surfaceContainerLow,
) {
    Column(Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp), content = content)
}

@Composable
fun Note(text: String, error: Boolean = false) = Text(
    text,
    style = MaterialTheme.typography.bodyMedium,
    color = if (error) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
)
