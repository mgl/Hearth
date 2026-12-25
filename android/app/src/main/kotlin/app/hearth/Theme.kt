package app.hearth

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

private val Ember = Color(0xFFE8611C)

private val Light =
    lightColorScheme(
        primary = Color(0xFFB8430A),
        onPrimary = Color.White,
        primaryContainer = Color(0xFFFFDCCB),
        onPrimaryContainer = Color(0xFF3A1000),
        background = Color(0xFFFFFBF8),
        surface = Color(0xFFFFFBF8),
        surfaceContainerHigh = Color(0xFFF1EBE7),
        surfaceContainer = Color(0xFFF6F0EC),
        onSurface = Color(0xFF1F1A17),
        onSurfaceVariant = Color(0xFF6B625C),
        outlineVariant = Color(0xFFE3DAD4),
    )

private val Dark =
    darkColorScheme(
        primary = Ember,
        onPrimary = Color(0xFF1C0A02),
        primaryContainer = Color(0xFF6B2A0A),
        onPrimaryContainer = Color(0xFFFFE4D6),
        background = Color(0xFF171412),
        surface = Color(0xFF171412),
        surfaceContainerHigh = Color(0xFF2E2825),
        surfaceContainer = Color(0xFF231F1C),
        onSurface = Color(0xFFEFE8E3),
        onSurfaceVariant = Color(0xFFA89E97),
        outlineVariant = Color(0xFF3A332F),
    )

@Composable
fun HearthTheme(content: @Composable () -> Unit) {
    MaterialTheme(if (isSystemInDarkTheme()) Dark else Light, content = content)
}
