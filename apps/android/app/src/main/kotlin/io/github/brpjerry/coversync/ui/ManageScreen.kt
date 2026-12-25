package io.github.brpjerry.coversync.ui

import android.webkit.WebView
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView

/** The server's pages, or why they can't be shown. */
@Composable
fun ManageScreen(web: WebView, problem: String?, retry: () -> Unit) =
    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Box(Modifier.safeDrawingPadding(), contentAlignment = Alignment.Center) {
            if (problem == null) {
                AndroidView({ web }, Modifier.fillMaxSize())
            } else {
                Column(
                    Modifier
                        .padding(24.dp)
                        .widthIn(max = 560.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Text("Can't reach the server", style = MaterialTheme.typography.titleMedium)
                    Note(problem)
                    Button(retry) { Text("Try again") }
                }
            }
        }
    }
