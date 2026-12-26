package io.github.brpjerry.coversync.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.lazy.grid.LazyGridState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.toOffset
import androidx.compose.ui.unit.toSize
import kotlin.math.abs
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/** How many phones held upright a window is wide. */
fun phonesWide(width: Dp): Float = if (width < 560.dp) 1f else width / 400.dp

/** The columns to choose from: 2 to 4 on a phone held upright, and in proportion on wider windows. */
fun columnChoice(phones: Float): IntRange = (2 * phones).roundToInt()..minOf((4 * phones).roundToInt(), 12)

/**
 * Pinching the album grid, for more or fewer columns. The grid gives with the
 * fingers, and on the way to other columns the album under them grows or
 * shrinks to its new place, while the others fade from the old grid to the new.
 */
private class Pinch(private val grid: LazyGridState, val layer: GraphicsLayer, private val scope: CoroutineScope) {
    /** The grid as it was: its picture, and where the album under the fingers is in it. */
    class Before(val picture: ImageBitmap, val index: Int, val place: Rect)

    var active by mutableStateOf(false)
    /** Whether [layer] has the grid yet. Touches can come faster than frames. */
    var recorded = false
    var center by mutableStateOf(Offset.Zero)
    var give by mutableFloatStateOf(1f)
    var before by mutableStateOf<Before?>(null)
        private set
    val done = Animatable(1f)
    private var changing: Job? = null

    /** The album's place in the grid's content, or the nearest one's. */
    fun albumAt(point: Offset): Int? = grid.layoutInfo.visibleItemsInfo.filter { it.contentType == ALBUM }
        .minByOrNull { (Rect(it.offset.toOffset(), it.size.toSize()).center - point).getDistanceSquared() }?.index

    fun placeOf(index: Int): Rect? = grid.layoutInfo.visibleItemsInfo.find { it.index == index }
        ?.let { Rect(it.offset.toOffset(), Size(it.size.width.toFloat(), it.size.width.toFloat())) }

    /** From [from] columns [to] others, with the album at [index] staying under [point]. */
    fun change(index: Int, point: Offset, from: Int, to: Int, set: (Int) -> Unit) {
        if (changing?.isActive == true) return
        changing = scope.launch {
            val picture = layer.toImageBitmap()
            val place = placeOf(index) ?: return@launch
            done.snapTo(0f)
            before = Before(picture, index, place)
            set(to)
            val top = point.y - (point.y - place.top) * from / to
            grid.requestScrollToItem(index, -top.roundToInt())
            // The new grid takes a frame that would be missing from the motion.
            repeat(2) { withFrameNanos {} }
            scope.launch {
                done.animateTo(1f, spring(0.9f, 420f))
                before = null
            }
        }
    }
}

/** What albums are to the grid that [pinched] is for. */
const val ALBUM = "album"

/** Lets the grid be pinched for other [columns] out of [choice]. Its content starts at [content]. */
@Composable
fun Modifier.pinched(grid: LazyGridState, columns: Int, choice: IntRange, content: Offset, onColumns: (Int) -> Unit): Modifier {
    val layer = rememberGraphicsLayer()
    val scope = rememberCoroutineScope()
    val pinch = remember(grid) { Pinch(grid, layer, scope) }
    val now by rememberUpdatedState(columns)
    val set by rememberUpdatedState(onColumns)
    val give = animateFloatAsState(pinch.give, spring(stiffness = Spring.StiffnessMedium))

    /** Where the album under the fingers is now, on its way from the old grid to the new. */
    fun way(before: Pinch.Before) = pinch.placeOf(before.index)?.let { lerp(before.place, it, pinch.done.value) }

    return pointerInput(grid, choice, content) {
        awaitEachGesture {
            awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            var start = 0
            var zoom = 1f
            var album: Int? = null
            do {
                // Before the grid and the albums, which are left out once it's a pinch.
                val event = awaitPointerEvent(PointerEventPass.Initial)
                // A finger counts in the center from its second event on.
                if (event.changes.count { it.pressed && it.previousPressed } > 1) {
                    pinch.center = event.calculateCentroid()
                    val point = pinch.center - content
                    if (!pinch.active) {
                        pinch.recorded = false
                        pinch.active = true
                        start = now
                        album = pinch.albumAt(point)
                    }
                    zoom *= event.calculateZoom()
                    grid.dispatchRawDelta(-event.calculatePan().y)
                    // As many as there'd be with covers that follow the fingers.
                    val wanted = start / zoom
                    pinch.give = (now / wanted).pow(0.35f).coerceIn(0.9f, 1.1f)
                    val next = wanted.roundToInt().coerceIn(choice)
                    // Not back and forth halfway between two.
                    if (pinch.recorded && next != now && abs(wanted - now) > 0.6f) {
                        album?.let { pinch.change(it, point, now, next, set) }
                    }
                }
                if (pinch.active) event.changes.forEach { it.consume() }
            } while (event.changes.any { it.pressed })
            pinch.active = false
            pinch.give = 1f
        }
    }.graphicsLayer {
        scaleX = give.value
        scaleY = give.value
        transformOrigin = TransformOrigin(pinch.center.x / size.width, pinch.center.y / size.height)
    }.drawBehind {
        val before = pinch.before ?: return@drawBehind
        val way = way(before) ?: return@drawBehind
        withTransform({
            translate(way.left - before.place.left, way.top - before.place.top)
            val scale = way.width / before.place.width
            scale(scale, scale, content + before.place.topLeft)
        }) { drawImage(before.picture, alpha = 1 - pinch.done.value.coerceIn(0f, 1f)) }
    }.graphicsLayer {
        val before = pinch.before ?: return@graphicsLayer
        val place = pinch.placeOf(before.index) ?: return@graphicsLayer
        val way = way(before) ?: return@graphicsLayer
        val corner = content + place.topLeft
        transformOrigin = TransformOrigin(corner.x / size.width, corner.y / size.height)
        translationX = way.left - place.left
        translationY = way.top - place.top
        scaleX = way.width / place.width
        scaleY = scaleX
        alpha = (pinch.done.value * 2).coerceIn(0f, 1f)
    }.drawWithContent {
        if (pinch.active) {
            layer.record { this@drawWithContent.drawContent() }
            pinch.recorded = true
            drawLayer(layer)
        } else {
            drawContent()
        }
    }
}
