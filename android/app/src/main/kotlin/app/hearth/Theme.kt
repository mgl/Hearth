package app.hearth

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

// The colors of the desktop app (crates/app/assets/theme.json)
private val Light =
    lightColorScheme(
        primary = Color(0xFF111213),
        onPrimary = Color.White,
        primaryContainer = Color(0xFFE6E7EA),
        onPrimaryContainer = Color(0xFF111213),
        background = Color.White,
        surface = Color.White,
        surfaceContainerHigh = Color(0xFFEBECEF),
        surfaceContainer = Color(0xFFF6F6F7),
        onSurface = Color(0xFF111213),
        onSurfaceVariant = Color(0xFF5F6168),
        outlineVariant = Color(0xFFE4E5E8),
    )

private val Dark =
    darkColorScheme(
        primary = Color(0xFFEDEDEF),
        onPrimary = Color(0xFF111213),
        primaryContainer = Color(0xFF2A2B30),
        onPrimaryContainer = Color(0xFFEDEDEF),
        background = Color(0xFF111213),
        surface = Color(0xFF111213),
        surfaceContainerHigh = Color(0xFF232428),
        surfaceContainer = Color(0xFF18191B),
        onSurface = Color(0xFFEDEDEF),
        onSurfaceVariant = Color(0xFF9B9DA4),
        outlineVariant = Color(0xFF26272B),
    )

@Composable
fun HearthTheme(content: @Composable () -> Unit) {
    MaterialTheme(if (isSystemInDarkTheme()) Dark else Light, content = content)
}
