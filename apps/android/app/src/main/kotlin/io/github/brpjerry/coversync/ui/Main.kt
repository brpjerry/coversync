package io.github.brpjerry.coversync.ui

import android.content.Intent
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
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.ProvideTextStyle
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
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
import io.github.brpjerry.coversync.ManageActivity
import io.github.brpjerry.coversync.Pairing
import io.github.brpjerry.coversync.PlayerModel
import io.github.brpjerry.coversync.R
import kotlinx.coroutines.launch

/** What the menu leads to. The Library is the app's start once it's paired. */
enum class Part { LIBRARY, SYNC, SETTINGS }

/** Where the app is. An album is over the Library. */
private data class Place(val part: Part, val album: String?)

@Composable
fun Main(model: MainModel, library: LibraryModel, player: PlayerModel) {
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
            else -> Paired(model, library, player, paired)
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

/** The Library with its menu, an album over it, or another page. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Paired(model: MainModel, library: LibraryModel, player: PlayerModel, pairing: Pairing) {
    val catalog by library.catalog.collectAsStateWithLifecycle()
    val files by library.files.collectAsStateWithLifecycle()
    val attempt by model.attempt.collectAsStateWithLifecycle()
    val grid = rememberLazyGridState()
    val menu = rememberDrawerState(DrawerValue.Closed)
    val scope = rememberCoroutineScope()
    val focus = LocalFocusManager.current
    val context = LocalContext.current
    var part by rememberSaveable { mutableStateOf(Part.LIBRARY) }
    var open by rememberSaveable { mutableStateOf<String?>(null) }
    // The page keeps its album while it goes, or while the album isn't read yet.
    var album by remember { mutableStateOf<Album?>(null) }
    // Going from one album to another starts at the top of its page.
    var visit by rememberSaveable { mutableIntStateOf(0) }

    fun go(to: Part) {
        part = to
        scope.launch { menu.close() }
    }

    val playing by player.open.collectAsStateWithLifecycle()
    // From the notification, with the menu open.
    LaunchedEffect(playing) { if (playing) menu.close() }
    LaunchedEffect(Unit) {
        player.visits.collect {
            part = Part.LIBRARY
            if (open != it.id) visit++
            album = it
            open = it.id
        }
    }
    // Pairing again from a link: how that goes is in Settings.
    LaunchedEffect(attempt) {
        if (attempt.working || attempt.problem != null) {
            go(Part.SETTINGS)
            open = null
            player.open(false)
        }
    }
    // The other pages show what the server said last. It's asked again when they
    // open, and when it told the Library of a change.
    val refreshedAt by library.refreshedAt.collectAsStateWithLifecycle()
    LaunchedEffect(part, refreshedAt) { if (part != Part.LIBRARY) model.refresh() }
    LaunchedEffect(menu.targetValue) { if (menu.targetValue == DrawerValue.Open) focus.clearFocus() }
    LaunchedEffect(catalog, open) {
        val albums = catalog?.albums ?: return@LaunchedEffect
        val id = open ?: return@LaunchedEffect
        // Edited tags can give an album another ID. Its tracks keep theirs.
        val tracks = album?.takeIf { it.id == id }?.tracks.orEmpty().map { it.id }.toSet()
        val now = albums.find { it.id == id } ?: albums.find { a -> a.tracks.any { it.id in tracks } }
        album = now ?: album
        open = now?.id
    }
    // The keyboard, while it's up, goes back by itself, and so does the menu.
    val searching = library.query.text.isNotEmpty() && !WindowInsets.isImeVisible
    BackHandler(part != Part.LIBRARY || open != null || searching) {
        when {
            part != Part.LIBRARY -> go(Part.LIBRARY)
            open != null -> open = null
            else -> library.query.clearText()
        }
    }

    ModalNavigationDrawer(
        {
            Menu(
                menu, model, library, pairing, ::go,
                onManage = {
                    context.startActivity(Intent(context, ManageActivity::class.java))
                    scope.launch { menu.close() }
                },
            )
        },
        drawerState = menu,
        gesturesEnabled = menu.isOpen || part == Part.LIBRARY && open == null && !playing,
    ) {
        WithPlayer(player) {
            SharedTransitionLayout {
                AnimatedContent(
                    Place(part, open),
                    transitionSpec = { fadeIn(tween(240)) togetherWith fadeOut(tween(200)) },
                    contentKey = { it.part to (it.album != null) },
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
                        place.part == Part.SYNC -> Page("Sync", { go(Part.LIBRARY) }) { SyncScreen(model, library) }
                        place.part == Part.SETTINGS -> Page("Settings", { go(Part.LIBRARY) }) { SettingsScreen(model, pairing) }
                        // Set closer than Material's body text, as the web UI is.
                        else -> ProvideTextStyle(LocalTextStyle.current.copy(letterSpacing = 0.sp)) {
                            if (place.album != null) {
                                key(visit) { album?.let { AlbumScreen(it, files, player, cover(it.id)) { open = null } } }
                            } else {
                                LibraryScreen(
                                    model, library, grid, player, cover,
                                    onOpen = {
                                        album = it
                                        open = it.id
                                    },
                                    onMenu = { scope.launch { menu.open() } },
                                    onSync = { go(Part.SYNC) },
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

/** A page of text and buttons, with a [title] and the way back unless it's the only one. */
@Composable
private fun Page(title: String? = null, onBack: () -> Unit = {}, content: @Composable ColumnScope.() -> Unit) = Column(
    Modifier
        .fillMaxSize()
        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Top))
        .verticalScroll(rememberScrollState())
        .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Bottom).union(WindowInsets(bottom = LocalPlayerRoom.current)))
        .padding(horizontal = 16.dp, vertical = if (title == null) 24.dp else 8.dp),
    horizontalAlignment = Alignment.CenterHorizontally,
) {
    Column(Modifier.widthIn(max = 560.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        if (title != null) {
            Row(horizontalArrangement = Arrangement.spacedBy(16.dp), verticalAlignment = Alignment.CenterVertically) {
                RoundButton(R.drawable.ic_back, "Back to the Library", onBack)
                Text(title, style = MaterialTheme.typography.titleLarge)
            }
        }
        content()
    }
}

/** A raised card, as the web UI has them. */
@Composable
fun Section(modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) = Surface(
    modifier.fillMaxWidth(),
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
