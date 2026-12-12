package app.voicedeck.mobile

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

private val Light = lightColorScheme(
    primary = Color(0xFF0B5D4B),
    onPrimary = Color(0xFFFFFFFF),
    background = Color(0xFFF4F5F3),
    onBackground = Color(0xFF172026),
    surface = Color(0xFFFFFFFF),
    onSurface = Color(0xFF172026),
    onSurfaceVariant = Color(0xFF4D5A62),
    outline = Color(0xFF6F7C83),
    outlineVariant = Color(0xFFC9D0D3),
    error = Color(0xFFB3261E),
)

private val Dark = darkColorScheme(
    primary = Color(0xFF5CC9AC),
    onPrimary = Color(0xFF0B1A16),
    background = Color(0xFF12181C),
    onBackground = Color(0xFFEEF1F2),
    surface = Color(0xFF1B2329),
    onSurface = Color(0xFFEEF1F2),
    onSurfaceVariant = Color(0xFFB2BDC3),
    outline = Color(0xFF8795A0),
    outlineVariant = Color(0xFF3A4750),
    error = Color(0xFFFFB4AB),
)

@Composable
fun VoiceDeckTheme(content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = if (isSystemInDarkTheme()) Dark else Light, content = content)
}
