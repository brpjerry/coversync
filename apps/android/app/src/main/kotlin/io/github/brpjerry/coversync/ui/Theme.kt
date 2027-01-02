package io.github.brpjerry.coversync.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.sp

// The web UI's Default colors (web/src/themes.css).
private val Dark = darkColorScheme(
    primary = Color(0xFF9B84F5),
    onPrimary = Color(0xFF0A0B0E),
    background = Color(0xFF0A0B0E),
    onBackground = Color(0xFFEEF0F4),
    surface = Color(0xFF0A0B0E),
    onSurface = Color(0xFFEEF0F4),
    onSurfaceVariant = Color(0xFFA7ADBA),
    surfaceContainerLow = Color(0xFF121419),
    surfaceContainer = Color(0xFF15171C),
    surfaceContainerHigh = Color(0xFF1B1D23),
    surfaceContainerHighest = Color(0xFF22252C),
    outline = Color(0xFF6E7584),
    outlineVariant = Color(0xFF2A2C31),
    error = Color(0xFFEF6C70),
    onError = Color(0xFF0A0B0E),
)

private val Light = lightColorScheme(
    primary = Color(0xFF6040DD),
    onPrimary = Color.White,
    background = Color(0xFFF5F5F7),
    onBackground = Color(0xFF14161B),
    surface = Color(0xFFF5F5F7),
    onSurface = Color(0xFF14161B),
    onSurfaceVariant = Color(0xFF4D5361),
    surfaceContainerLow = Color.White,
    surfaceContainer = Color.White,
    surfaceContainerHigh = Color.White,
    surfaceContainerHighest = Color(0xFFE6E6EA),
    outline = Color(0xFF858B98),
    outlineVariant = Color(0xFFE1E1E3),
    error = Color(0xFFC4262C),
    onError = Color.White,
)

/** Set closer than Material's body text, as the web UI is. */
private val Letters = Typography().run { copy(bodyLarge = bodyLarge.copy(letterSpacing = 0.sp)) }

@Composable
fun CoversyncTheme(content: @Composable () -> Unit) =
    MaterialTheme(colorScheme = if (isSystemInDarkTheme()) Dark else Light, typography = Letters, content = content)
