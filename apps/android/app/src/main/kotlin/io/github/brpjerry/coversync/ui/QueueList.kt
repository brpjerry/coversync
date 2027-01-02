package io.github.brpjerry.coversync.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.zIndex
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.brpjerry.coversync.Now
import io.github.brpjerry.coversync.PlayerModel
import io.github.brpjerry.coversync.R
import io.github.brpjerry.coversync.Upcoming
import kotlinx.coroutines.launch

/** The queue in the order it plays, from the current track on, and what came before above it. */
@Composable
fun QueueList(player: PlayerModel, now: Now, accent: Color) {
    val queue by player.queue.collectAsStateWithLifecycle()
    // The order while a track is dragged. The player hears of it at the end.
    var order by remember(queue) { mutableStateOf(queue) }
    var dragged by remember { mutableStateOf<String?>(null) }
    var offset by remember { mutableFloatStateOf(0f) }
    val list = rememberLazyListState(queue.indexOfFirst { it.index == now.index }.coerceAtLeast(0))
    val scope = rememberCoroutineScope()
    // Shuffling puts the current track first, and what follows it is what matters.
    LaunchedEffect(now.shuffle) { list.scrollToItem(queue.indexOfFirst { it.index == now.index }.coerceAtLeast(0)) }

    fun drag(key: String, by: Float) {
        offset += by
        val items = list.layoutInfo.visibleItemsInfo
        val item = items.find { it.key == key } ?: return
        val middle = item.offset + offset + item.size / 2
        val over = items.find { it.key != key && middle.toInt() in it.offset..(it.offset + it.size) }
        if (over != null) {
            // The list would follow its first row to where that goes.
            if (item.index == list.firstVisibleItemIndex || over.index == list.firstVisibleItemIndex) {
                list.requestScrollToItem(list.firstVisibleItemIndex, list.firstVisibleItemScrollOffset)
            }
            order = order.toMutableList().apply { add(over.index, removeAt(item.index)) }
            offset += item.offset - over.offset
        }
        val edge = item.offset + offset
        val end = list.layoutInfo.viewportEndOffset - item.size
        if (edge < 0 && by < 0 || edge > end && by > 0) scope.launch { list.scrollBy(by) }
    }

    fun drop(key: String) {
        dragged = null
        val from = queue.indexOfFirst { it.key == key }
        val to = order.indexOfFirst { it.key == key }
        if (from != to) player.move(from, to)
    }

    LazyColumn(Modifier.fillMaxSize().sidewaysIsNoTap(), list) {
        itemsIndexed(order, key = { _, item -> item.key }) { place, item ->
            val held = dragged == item.key
            QueueRow(
                item, now, accent,
                if (held) Modifier.zIndex(1f).graphicsLayer { translationY = offset } else Modifier.animateItem(),
                onClick = { player.jumpTo(item.index) },
                onRemove = { player.remove(item.index) },
            ) {
                // A shuffled queue has no order of its own to change.
                if (!now.shuffle) {
                    val up = CustomAccessibilityAction("Move up") { true.also { if (place > 0) player.move(place, place - 1) } }
                    val down = CustomAccessibilityAction("Move down") { true.also { if (place < order.lastIndex) player.move(place, place + 1) } }
                    Box(
                        Modifier.offset(x = 10.dp).size(40.dp)
                            .pointerInput(item.key, queue) {
                                detectDragGestures(
                                    onDragStart = {
                                        dragged = item.key
                                        offset = 0f
                                    },
                                    onDragEnd = { drop(item.key) },
                                    onDragCancel = { drop(item.key) },
                                ) { change, by ->
                                    change.consume()
                                    drag(item.key, by.y)
                                }
                            }
                            .semantics { customActions = listOf(up, down) },
                        Alignment.Center,
                    ) {
                        Icon(painterResource(R.drawable.ic_drag), "Move", Modifier.size(20.dp), MaterialTheme.colorScheme.outline)
                    }
                }
            }
        }
    }
}

@Composable
private fun QueueRow(
    item: Upcoming,
    now: Now,
    accent: Color,
    modifier: Modifier,
    onClick: () -> Unit,
    onRemove: () -> Unit,
    handle: @Composable () -> Unit,
) = Row(
    modifier.fillMaxWidth().clickable(onClickLabel = "Play", onClick = onClick).defaultMinSize(minHeight = 56.dp),
    verticalAlignment = Alignment.CenterVertically,
) {
    val current = item.index == now.index
    if (current) PlayingMark(accent, Modifier.padding(end = 12.dp))
    Column(Modifier.weight(1f).padding(vertical = 6.dp), Arrangement.Center) {
        Text(
            item.track.title,
            color = if (current) accent else MaterialTheme.colorScheme.onSurface,
            fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        Text(
            item.track.artist,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
    }
    IconButton(onRemove) { Icon(painterResource(R.drawable.ic_close), "Remove from the queue", Modifier.size(18.dp), MaterialTheme.colorScheme.outline) }
    handle()
}
