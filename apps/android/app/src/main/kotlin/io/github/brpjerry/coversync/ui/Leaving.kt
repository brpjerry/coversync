package io.github.brpjerry.coversync.ui

import androidx.compose.animation.core.animate
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.unit.Velocity

/** A row over a list, [height] pixels high, that leaves as the list is scrolled down and is back on the way up. */
class Leaving(private val height: Float, private val stays: () -> Boolean) : NestedScrollConnection {
    /** How much of the row is gone, up to 1. */
    var gone by mutableFloatStateOf(0f)
        private set

    override fun onPostScroll(consumed: Offset, available: Offset, source: NestedScrollSource): Offset {
        gone = if (stays()) 0f else (gone - consumed.y / height).coerceIn(0f, 1f)
        return Offset.Zero
    }

    /** It doesn't stop halfway. */
    override suspend fun onPostFling(consumed: Velocity, available: Velocity): Velocity {
        settle(if (gone < 0.5f) 0f else 1f)
        return Velocity.Zero
    }

    suspend fun settle(to: Float) = animate(gone, to) { value, _ -> gone = value }
}
