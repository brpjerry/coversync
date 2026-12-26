package io.github.brpjerry.coversync.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SharedTransitionLayout
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ProvideTextStyle
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import io.github.brpjerry.coversync.Album
import io.github.brpjerry.coversync.LibraryModel
import io.github.brpjerry.coversync.MainModel
import io.github.brpjerry.coversync.Pairing
import io.github.brpjerry.coversync.R

/** Where the app is. The Library is its start once it's paired. */
private data class Place(val sync: Boolean, val album: String?)

@Composable
fun Main(model: MainModel, library: LibraryModel) {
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
    LaunchedEffect(pairing) {
        if (pairing != null) lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) { library.follow() }
    }

    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        when (val paired = pairing) {
            null -> Page { PairScreen(model) }
            else -> Paired(model, library, paired)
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

/** The Library, an album over it, or the Sync screen. */
@Composable
private fun Paired(model: MainModel, library: LibraryModel, pairing: Pairing) {
    val catalog by library.catalog.collectAsStateWithLifecycle()
    val files by library.files.collectAsStateWithLifecycle()
    val attempt by model.attempt.collectAsStateWithLifecycle()
    val grid = rememberLazyGridState()
    var sync by rememberSaveable { mutableStateOf(false) }
    var open by rememberSaveable { mutableStateOf<String?>(null) }
    // The page keeps its album while it goes, or while the album isn't read yet.
    var album by remember { mutableStateOf<Album?>(null) }

    // Pairing again from a link: how that goes is on the Sync screen.
    LaunchedEffect(attempt) {
        if (attempt.working || attempt.problem != null) {
            sync = true
            open = null
        }
    }
    LaunchedEffect(catalog, open) {
        val albums = catalog?.albums ?: return@LaunchedEffect
        val id = open ?: return@LaunchedEffect
        // Edited tags can give an album another ID. Its tracks keep theirs.
        val tracks = album?.takeIf { it.id == id }?.tracks.orEmpty().map { it.id }.toSet()
        val now = albums.find { it.id == id } ?: albums.find { a -> a.tracks.any { it.id in tracks } }
        album = now ?: album
        open = now?.id
    }
    BackHandler(sync || open != null) { if (sync) sync = false else open = null }

    SharedTransitionLayout {
        AnimatedContent(
            Place(sync, open),
            transitionSpec = { fadeIn(tween(240)) togetherWith fadeOut(tween(200)) },
            contentKey = { it.sync to (it.album != null) },
        ) { place ->
            // An album's cover grows into its page.
            val cover = @Composable { id: String ->
                Modifier.sharedElement(
                    rememberSharedContentState(id),
                    this,
                    boundsTransform = { _, _ -> spring(dampingRatio = 0.9f, stiffness = 420f) },
                )
            }
            when {
                place.sync -> Page(onBack = { sync = false }) { SyncScreen(model, pairing) }
                // Set closer than Material's body text, as the web UI is.
                else -> ProvideTextStyle(LocalTextStyle.current.copy(letterSpacing = 0.sp)) {
                    if (place.album != null) {
                        album?.let { AlbumScreen(it, files, cover(it.id)) { open = null } }
                    } else {
                        LibraryScreen(
                            model, library, grid, cover,
                            onOpen = {
                                album = it
                                open = it.id
                            },
                            onSync = {
                                sync = true
                                // The app may have been open for long.
                                model.refresh()
                            },
                        )
                    }
                }
            }
        }
    }
}

/** A page of text and buttons. */
@Composable
private fun Page(onBack: (() -> Unit)? = null, content: @Composable ColumnScope.() -> Unit) = Column(
    Modifier
        .fillMaxSize()
        .safeDrawingPadding()
        .verticalScroll(rememberScrollState())
        .padding(horizontal = 20.dp, vertical = if (onBack == null) 24.dp else 8.dp),
    horizontalAlignment = Alignment.CenterHorizontally,
) {
    Column(Modifier.widthIn(max = 560.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        if (onBack != null) RoundButton(R.drawable.ic_back, "Back to the Library", onBack)
        content()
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
