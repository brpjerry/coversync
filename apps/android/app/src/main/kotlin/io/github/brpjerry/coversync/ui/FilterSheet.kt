package io.github.brpjerry.coversync.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.brpjerry.coversync.LibraryModel
import io.github.brpjerry.coversync.NONE
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.TagValue
import io.github.brpjerry.coversync.albums
import io.github.brpjerry.coversync.count
import io.github.brpjerry.coversync.fold
import io.github.brpjerry.coversync.isPicked
import io.github.brpjerry.coversync.search
import io.github.brpjerry.coversync.valueLabel

/** Picks values to filter by, tag by tag. The grid behind it follows. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun FilterSheet(library: LibraryModel, onDismiss: () -> Unit) {
    val shown by library.shown.collectAsStateWithLifecycle()
    val values by library.values.collectAsStateWithLifecycle()
    val filters by library.filters.collectAsStateWithLifecycle()
    val (tag, all) = values ?: return
    val tags = shown?.catalog?.appearance?.filters.orEmpty()

    ModalBottomSheet(onDismiss, containerColor = MaterialTheme.colorScheme.surfaceContainerLow) {
        // As high as it gets from the start, so it doesn't jump from tag to tag.
        Column(Modifier.fillMaxHeight()) {
            Row(
                Modifier.fillMaxWidth().defaultMinSize(minHeight = 48.dp).padding(start = 20.dp, end = 8.dp),
                Arrangement.SpaceBetween,
                Alignment.CenterVertically,
            ) {
                Column {
                    Text("Filter", style = MaterialTheme.typography.titleLarge)
                    Note(albums(shown?.albums?.size ?: 0))
                }
                if (tags.any { filters[it.id].orEmpty().isNotEmpty() }) TextButton(library::clearFilters) { Text("Clear all") }
            }
            Row(
                Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 20.dp, vertical = 8.dp),
                Arrangement.spacedBy(8.dp),
            ) {
                for (other in tags) {
                    val picked = filters[other.id].orEmpty().size
                    Pill({ library.lookAt(other.id) }, on = other == tag) {
                        Text(other.label, fontSize = 14.sp, fontWeight = FontWeight.Medium)
                        if (picked > 0) Text("$picked", fontSize = 14.sp, color = MaterialTheme.colorScheme.primary, fontWeight = FontWeight.Bold)
                    }
                }
            }
            key(tag.id) {
                val query = rememberTextFieldState()
                val finds = search(query.text.toString())
                val found = remember(all, query.text) { if (finds == null) all else all.filter { finds(fold(valueLabel(it.value))) } }
                SearchField(query, "Search ${tag.label.lowercase()}", Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 4.dp))
                LazyColumn(Modifier.padding(top = 4.dp)) {
                    items(found, key = { it.value }) { value ->
                        ValueRow(value, filters.isPicked(tag.id, value.value)) { library.toggle(tag.id, value.value) }
                    }
                    if (found.isEmpty()) {
                        item {
                            Box(Modifier.padding(20.dp)) {
                                Note(if (all.isEmpty()) "No values in these albums." else "No values match “${query.text}”.")
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ValueRow(value: TagValue, picked: Boolean, onToggle: () -> Unit) = Row(
    Modifier.fillMaxWidth()
        .toggleable(picked, role = Role.Checkbox) { onToggle() }
        .defaultMinSize(minHeight = 48.dp)
        .padding(horizontal = 22.dp, vertical = 6.dp),
    Arrangement.spacedBy(14.dp),
    Alignment.CenterVertically,
) {
    val colors = MaterialTheme.colorScheme
    val shape = RoundedCornerShape(6.dp)
    Box(
        Modifier.size(20.dp).then(if (picked) Modifier.background(colors.primary, shape) else Modifier.border(1.5.dp, colors.outline, shape)),
        Alignment.Center,
    ) {
        if (picked) Icon(painterResource(R.drawable.ic_check), null, Modifier.size(16.dp), colors.onPrimary)
    }
    Text(
        valueLabel(value.value),
        Modifier.weight(1f),
        color = if (value.value == NONE) colors.outline else colors.onSurface,
        fontWeight = if (picked) FontWeight.SemiBold else null,
    )
    Text(count(value.count.toULong()), color = colors.outline, fontSize = 14.sp)
}
