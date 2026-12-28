package io.github.brpjerry.coversync.ui

import androidx.compose.animation.core.animate
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.unit.Velocity

/**
 * A row over a list, [height] pixels high, that leaves as the list is scrolled
 * down and is back on the way up. While it [stays], [settle] brings it back.
 */
class Leaving(private val height: Float, private val stays: () -> Boolean) : NestedScrollConnection {
    /** How much of the row is gone, up to 1. */
    var gone by mutableFloatStateOf(0f)
        private set

    /** Whoever moved it last: an earlier motion then ends. */
    private var turn = 0

    override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
        if (!stays()) {
            turn++
            gone = (gone - consumed.y / height).coerceIn(0f, 1f)
        }
        return Offset.Zero
    }

    /** It doesn't stop halfway. */
    override suspend fun onPostFling(consumed: Velocity, available: Velocity): Velocity {
        settle(if (stays() || gone < 0.5f) 0f else 1f)
        return Velocity.Zero
    }

    suspend fun settle(to: Float) {
        val mine = ++turn
        animate(gone, to) { value, _ -> if (turn == mine) gone = value }
    }
}
