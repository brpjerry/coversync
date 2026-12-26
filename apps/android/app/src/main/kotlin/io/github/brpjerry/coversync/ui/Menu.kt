package io.github.brpjerry.coversync.ui

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.DrawerState
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalDrawerSheet
import androidx.compose.material3.NavigationDrawerItem
import androidx.compose.material3.NavigationDrawerItemDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.brpjerry.coversync.Check
import io.github.brpjerry.coversync.LibraryModel
import io.github.brpjerry.coversync.MainModel
import io.github.brpjerry.coversync.Pairing
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.Trouble
import io.github.brpjerry.coversync.words

/** The sidebar: the server, and where to go. It slides in over the Library. */
@Composable
fun Menu(
    drawer: DrawerState, model: MainModel, library: LibraryModel, pairing: Pairing, onGo: (Part) -> Unit, onManage: () -> Unit,
) = ModalDrawerSheet(
    drawer,
    Modifier.widthIn(max = 304.dp),
    drawerContainerColor = MaterialTheme.colorScheme.surfaceContainerLow,
) {
    val trouble by library.trouble.collectAsStateWithLifecycle()
    val check by model.check.collectAsStateWithLifecycle()
    val running by model.running.collectAsStateWithLifecycle()
    val fraction = running?.words(LocalContext.current)?.fraction

    Column(Modifier.verticalScroll(rememberScrollState()).padding(12.dp), Arrangement.spacedBy(4.dp)) {
        Server(pairing, trouble)
        Entry("Library", R.drawable.ic_library, here = true) { onGo(Part.LIBRARY) }
        if (pairing.manages && check != Check.Refused) Entry("Manage library", R.drawable.ic_edit, onClick = onManage)
        Entry(
            "Sync", R.drawable.ic_sync,
            badge = {
                when {
                    fraction != null -> Text("${(fraction * 100).toInt()}%")
                    needsLook(model) -> Dot(Modifier.semantics { contentDescription = "Needs attention" })
                }
            },
        ) { onGo(Part.SYNC) }
        Entry("Settings", R.drawable.ic_settings) { onGo(Part.SETTINGS) }
    }
}

@Composable
private fun Server(pairing: Pairing, trouble: Trouble?) = Column(
    Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp, bottom = 20.dp).semantics(mergeDescendants = true) {},
    Arrangement.spacedBy(4.dp),
) {
    Text(
        pairing.server.substringAfter("://").trimEnd('/'),
        style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
        maxLines = 2, overflow = TextOverflow.Ellipsis,
    )
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        val color = when (trouble) {
            null -> MaterialTheme.colorScheme.primary
            Trouble.REFUSED -> MaterialTheme.colorScheme.error
            else -> MaterialTheme.colorScheme.outline
        }
        Box(Modifier.size(8.dp).background(color, CircleShape))
        Note(
            when (trouble) {
                null -> "Connected"
                Trouble.OFFLINE -> "Offline"
                Trouble.SERVER -> "Can't be reached"
                Trouble.REFUSED -> "Removed this phone"
            },
        )
    }
}

@Composable
private fun Entry(
    name: String, @DrawableRes icon: Int, here: Boolean = false, badge: (@Composable () -> Unit)? = null, onClick: () -> Unit,
) = NavigationDrawerItem(
    label = { Text(name) },
    selected = here,
    onClick = onClick,
    icon = { Icon(painterResource(icon), null, Modifier.size(22.dp)) },
    badge = badge,
    colors = NavigationDrawerItemDefaults.colors(
        selectedContainerColor = MaterialTheme.colorScheme.primary.copy(alpha = 0.16f),
        selectedIconColor = MaterialTheme.colorScheme.primary,
        selectedTextColor = MaterialTheme.colorScheme.onSurface,
    ),
)
