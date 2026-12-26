package io.github.brpjerry.coversync

import android.content.Intent
import android.os.Bundle
import android.view.View
import android.view.ViewTreeObserver
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import io.github.brpjerry.coversync.ui.CoversyncTheme
import io.github.brpjerry.coversync.ui.Main

class MainActivity : ComponentActivity() {
    private val model: MainModel by viewModels()
    private val library: LibraryModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // Not again when Android brings the app back.
        if (savedInstanceState == null) follow(intent)
        setContent {
            CoversyncTheme { Main(model, library) }
        }
        // Android's splash screen stays until the albums are there.
        val content = findViewById<View>(android.R.id.content)
        content.viewTreeObserver.addOnPreDrawListener(object : ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw() = library.ready.also { if (it) content.viewTreeObserver.removeOnPreDrawListener(this) }
        })
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        follow(intent)
    }

    private fun follow(intent: Intent) {
        // Reopened from Recents, the app gets its first link again.
        val again = intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
        if (intent.action == Intent.ACTION_VIEW && !again) intent.dataString?.let(model::readLink)
    }
}
