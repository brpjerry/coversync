package io.github.brpjerry.coversync.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.core.graphics.ColorUtils
import androidx.core.graphics.toColorInt

/** What a cover's main color gives its album, as in the web UI (its color.ts). */
@Immutable
data class Tones(
    /** Vivid and readable on the background. */
    val accent: Color,
    /** Behind the cover while it loads, and where there's none. */
    val shade: Color,
)

@Composable
fun tones(color: String?): Tones {
    val dark = isSystemInDarkTheme()
    return remember(color, dark) { tonesOf(color ?: "#7c8aa5", dark) }
}

private fun tonesOf(color: String, dark: Boolean): Tones {
    val (h, s, l) = FloatArray(3).also { ColorUtils.colorToHSL(color.toColorInt(), it) }
    val accent = when {
        s < 0.08f -> Color.hsl(h, 0.10f, if (dark) 0.72f else 0.42f)
        dark -> Color.hsl(h, s.coerceIn(0.45f, 0.85f), l.coerceIn(0.62f, 0.72f))
        // Deep enough for white text on it: a yellow is still bright where a blue is deep.
        else -> generateSequence(l.coerceIn(0.38f, 0.46f)) { it - 0.01f }
            .map { Color.hsl(h, s.coerceIn(0.45f, 0.85f), it) }
            .first { 1.05f / (it.luminance() + 0.05f) >= 4.5f }
    }
    val shade = if (dark) Color.hsl(h, s.coerceAtMost(0.55f), 0.16f) else Color.hsl(h, s.coerceAtMost(0.45f), 0.90f)
    return Tones(accent, shade)
}

/** For what's missing, but no error. */
val warning: Color
    @Composable get() = if (isSystemInDarkTheme()) Color(0xFFF6B95A) else Color(0xFFAE6B09)
