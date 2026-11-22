package org.prismlink.android.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color

/** PrismLink Design System v2 — Obsidian Dark + Alabaster Light tokens synced with Web & Desktop. */
data class PrismColors(
    val canvasBg: Color,
    val sidebarBg: Color,
    val cardSurface: Color,
    val elevatedSurface: Color,
    val hudGlass: Color,
    val hairlineBorder: Color,
    val accentPrimary: Color,
    val accentSoft: Color,
    val accentFg: Color,
    val statusLan: Color,
    val statusP2p: Color,
    val statusDerp: Color,
    val statusOffline: Color,
    val statusDanger: Color,
    val textPrimary: Color,
    val textSecondary: Color,
    val textMuted: Color,
)

val ObsidianDarkColors = PrismColors(
    canvasBg = Color(0xFF09090B),
    sidebarBg = Color(0xFF0D0E12),
    cardSurface = Color(0xFF12141A),
    elevatedSurface = Color(0xFF1A1D26),
    hudGlass = Color(0xD90C0E14),
    hairlineBorder = Color(0x14FFFFFF),
    accentPrimary = Color(0xFF38BDF8),
    accentSoft = Color(0x2438BDF8),
    accentFg = Color(0xFF04131D),
    statusLan = Color(0xFF10B981),
    statusP2p = Color(0xFF38BDF8),
    statusDerp = Color(0xFFF59E0B),
    statusOffline = Color(0xFF71717A),
    statusDanger = Color(0xFFFB7185),
    textPrimary = Color(0xFFF4F4F5),
    textSecondary = Color(0xFFA1A1AA),
    textMuted = Color(0xFF71717A),
)

val AlabasterLightColors = PrismColors(
    canvasBg = Color(0xFFF8FAFC),
    sidebarBg = Color(0xFFF1F5F9),
    cardSurface = Color(0xFFFFFFFF),
    elevatedSurface = Color(0xFFFFFFFF),
    hudGlass = Color(0xE0FFFFFF),
    hairlineBorder = Color(0x140F172A),
    accentPrimary = Color(0xFF0284C7),
    accentSoft = Color(0x1C0284C7),
    accentFg = Color(0xFFFFFFFF),
    statusLan = Color(0xFF059669),
    statusP2p = Color(0xFF0284C7),
    statusDerp = Color(0xFFD97706),
    statusOffline = Color(0xFF64748B),
    statusDanger = Color(0xFFE11D48),
    textPrimary = Color(0xFF0F172A),
    textSecondary = Color(0xFF475569),
    textMuted = Color(0xFF64748B),
)

object PrismPalette {
    val CanvasBg = ObsidianDarkColors.canvasBg
    val CardSurface = ObsidianDarkColors.cardSurface
    val HudOverlay = ObsidianDarkColors.hudGlass
    val HairlineBorder = Color(0xFF272B36)
    val PrismCyan = ObsidianDarkColors.accentPrimary
    val PrismIndigo = Color(0xFF818CF8)
    val LinkEmerald = ObsidianDarkColors.statusLan
    val LinkDerpAmber = ObsidianDarkColors.statusDerp
    val TextPrimary = ObsidianDarkColors.textPrimary
    val TextMuted = ObsidianDarkColors.textMuted
}

val LocalPrismColors = staticCompositionLocalOf { ObsidianDarkColors }

private val PrismDarkScheme = darkColorScheme(
    primary = ObsidianDarkColors.accentPrimary,
    secondary = Color(0xFF818CF8),
    background = ObsidianDarkColors.canvasBg,
    surface = ObsidianDarkColors.cardSurface,
    onPrimary = ObsidianDarkColors.accentFg,
    onBackground = ObsidianDarkColors.textPrimary,
    onSurface = ObsidianDarkColors.textPrimary,
)

private val PrismLightScheme = lightColorScheme(
    primary = AlabasterLightColors.accentPrimary,
    secondary = Color(0xFF4F46E5),
    background = AlabasterLightColors.canvasBg,
    surface = AlabasterLightColors.cardSurface,
    onPrimary = AlabasterLightColors.accentFg,
    onBackground = AlabasterLightColors.textPrimary,
    onSurface = AlabasterLightColors.textPrimary,
)

@Composable
fun PrismLinkTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    content: @Composable () -> Unit,
) {
    val colors = if (darkTheme) ObsidianDarkColors else AlabasterLightColors
    CompositionLocalProvider(LocalPrismColors provides colors) {
        MaterialTheme(
            colorScheme = if (darkTheme) PrismDarkScheme else PrismLightScheme,
            content = content,
        )
    }
}
