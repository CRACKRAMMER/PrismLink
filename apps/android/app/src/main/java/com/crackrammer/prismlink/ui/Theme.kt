package com.crackrammer.prismlink.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** Prism Family v2 palette tokens synced across Desktop, Web, Launcher, and Android. */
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

// BEGIN GENERATED COLORS (scripts/sync_tokens.py)
val ObsidianDarkColors = PrismColors(
    canvasBg = Color(0xFF0B0D13),
    sidebarBg = Color(0xFF0F1119),
    cardSurface = Color(0xFF151822),
    elevatedSurface = Color(0xFF1F2433),
    hudGlass = Color(0xE00F121A),
    hairlineBorder = Color(0xFF262C3E),
    accentPrimary = Color(0xFF6366F1),
    accentSoft = Color(0x266366F1),
    accentFg = Color(0xFFFFFFFF),
    statusLan = Color(0xFF10B981),
    statusP2p = Color(0xFF38BDF8),
    statusDerp = Color(0xFFF59E0B),
    statusOffline = Color(0xFF8D96AD),
    statusDanger = Color(0xFFEF4444),
    textPrimary = Color(0xFFF3F4F8),
    textSecondary = Color(0xFFA1A8BA),
    textMuted = Color(0xFF8D96AD),
)

val AlabasterLightColors = PrismColors(
    canvasBg = Color(0xFFF7F8FB),
    sidebarBg = Color(0xFFF1F3F7),
    cardSurface = Color(0xFFFFFFFF),
    elevatedSurface = Color(0xFFECEFF5),
    hudGlass = Color(0xE6FFFFFF),
    hairlineBorder = Color(0xFFD8DEE8),
    accentPrimary = Color(0xFF4F46E5),
    accentSoft = Color(0x174F46E5),
    accentFg = Color(0xFFFFFFFF),
    statusLan = Color(0xFF059669),
    statusP2p = Color(0xFF0284C7),
    statusDerp = Color(0xFFD97706),
    statusOffline = Color(0xFF526076),
    statusDanger = Color(0xFFDC2626),
    textPrimary = Color(0xFF0F172A),
    textSecondary = Color(0xFF475569),
    textMuted = Color(0xFF526076),
)
// END GENERATED COLORS

val LocalPrismColors = staticCompositionLocalOf { ObsidianDarkColors }

private val PrismDarkScheme = darkColorScheme(
    primary = ObsidianDarkColors.accentPrimary,
    secondary = ObsidianDarkColors.statusP2p,
    background = ObsidianDarkColors.canvasBg,
    surface = ObsidianDarkColors.cardSurface,
    surfaceVariant = ObsidianDarkColors.elevatedSurface,
    outline = ObsidianDarkColors.hairlineBorder,
    error = ObsidianDarkColors.statusDanger,
    onPrimary = ObsidianDarkColors.accentFg,
    onBackground = ObsidianDarkColors.textPrimary,
    onSurface = ObsidianDarkColors.textPrimary,
    onSurfaceVariant = ObsidianDarkColors.textSecondary,
)

private val PrismLightScheme = lightColorScheme(
    primary = AlabasterLightColors.accentPrimary,
    secondary = AlabasterLightColors.statusP2p,
    background = AlabasterLightColors.canvasBg,
    surface = AlabasterLightColors.cardSurface,
    surfaceVariant = AlabasterLightColors.elevatedSurface,
    outline = AlabasterLightColors.hairlineBorder,
    error = AlabasterLightColors.statusDanger,
    onPrimary = AlabasterLightColors.accentFg,
    onBackground = AlabasterLightColors.textPrimary,
    onSurface = AlabasterLightColors.textPrimary,
    onSurfaceVariant = AlabasterLightColors.textSecondary,
)

private val PrismTypography = Typography(
    titleLarge = TextStyle(fontSize = 20.sp, fontWeight = FontWeight.Bold, letterSpacing = (-0.4).sp),
    titleMedium = TextStyle(fontSize = 16.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.2).sp),
    titleSmall = TextStyle(fontSize = 14.sp, fontWeight = FontWeight.SemiBold),
    bodyLarge = TextStyle(fontSize = 14.sp, fontWeight = FontWeight.Normal, lineHeight = 20.sp),
    bodyMedium = TextStyle(fontSize = 13.sp, fontWeight = FontWeight.Normal, lineHeight = 18.sp),
    bodySmall = TextStyle(fontSize = 11.5.sp, fontWeight = FontWeight.Normal, lineHeight = 16.sp),
    labelLarge = TextStyle(fontSize = 13.sp, fontWeight = FontWeight.SemiBold),
    labelMedium = TextStyle(fontSize = 11.5.sp, fontWeight = FontWeight.Medium),
    labelSmall = TextStyle(fontSize = 10.5.sp, fontWeight = FontWeight.Medium),
)

private val PrismShapes = Shapes(
    small = RoundedCornerShape(8.dp),
    medium = RoundedCornerShape(12.dp),
    large = RoundedCornerShape(16.dp),
    extraLarge = RoundedCornerShape(22.dp),
)

/** Original Interlocking Dual-Display Link emblem shared across Desktop, Web, Launcher, and Android. */
@Composable
fun PrismLinkMark(
    size: Dp = 28.dp,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    Canvas(modifier = modifier.size(size)) {
        val w = this.size.width
        val h = this.size.height
        val pad = w * 0.025f
        val containerSize = Size(w - pad * 2f, h - pad * 2f)
        val containerRadius = CornerRadius(w * 0.226f, w * 0.226f)

        drawRoundRect(
            brush = Brush.linearGradient(
                colors = listOf(Color(0xFF171C30), Color(0xFF101320), Color(0xFF090B12)),
                start = Offset(w * 0.12f, h * 0.06f),
                end = Offset(w * 0.88f, h * 0.94f),
            ),
            topLeft = Offset(pad, pad),
            size = containerSize,
            cornerRadius = containerRadius,
        )
        drawRoundRect(
            brush = Brush.radialGradient(
                colors = listOf(
                    colors.accentPrimary.copy(alpha = 0.28f),
                    Color(0xFF0EA5E9).copy(alpha = 0.10f),
                    Color.Transparent,
                ),
                center = Offset(w * 0.50f, h * 0.50f),
                radius = w * 0.42f,
            ),
            topLeft = Offset(pad, pad),
            size = containerSize,
            cornerRadius = containerRadius,
        )
        drawRoundRect(
            color = Color.White.copy(alpha = 0.14f),
            topLeft = Offset(pad, pad),
            size = containerSize,
            cornerRadius = containerRadius,
            style = Stroke(width = (w * 0.022f).coerceAtLeast(1f)),
        )

        val frameW = w * 0.453f
        val frameH = h * 0.367f
        val frameR = CornerRadius(w * 0.094f, w * 0.094f)
        val strokeW = (w * 0.064f).coerceAtLeast(1.8f)

        val remoteTopLeft = Offset(w * 0.359f, h * 0.199f)
        drawRoundRect(
            color = Color(0xFF0EA5E9).copy(alpha = 0.12f),
            topLeft = remoteTopLeft,
            size = Size(frameW, frameH),
            cornerRadius = frameR,
        )
        clipRect(
            left = w * 0.273f,
            top = h * 0.378f,
            right = w * 0.449f,
            bottom = h * 0.488f,
            clipOp = ClipOp.Difference,
        ) {
            drawRoundRect(
                brush = Brush.linearGradient(
                    colors = listOf(Color(0xFF67E8F9), Color(0xFF38BDF8), Color(0xFF0284C7)),
                    start = Offset(w * 0.36f, h * 0.19f),
                    end = Offset(w * 0.82f, h * 0.57f),
                ),
                topLeft = remoteTopLeft,
                size = Size(frameW, frameH),
                cornerRadius = frameR,
                style = Stroke(width = strokeW),
            )
        }

        val localTopLeft = Offset(w * 0.188f, h * 0.434f)
        drawRoundRect(
            color = Color(0xFF6366F1).copy(alpha = 0.14f),
            topLeft = localTopLeft,
            size = Size(frameW, frameH),
            cornerRadius = frameR,
        )
        clipRect(
            left = w * 0.551f,
            top = h * 0.512f,
            right = w * 0.727f,
            bottom = h * 0.621f,
            clipOp = ClipOp.Difference,
        ) {
            drawRoundRect(
                brush = Brush.linearGradient(
                    colors = listOf(Color.White, Color(0xFFC7D2FE), Color(0xFF6366F1)),
                    start = Offset(w * 0.18f, h * 0.43f),
                    end = Offset(w * 0.64f, h * 0.81f),
                ),
                topLeft = localTopLeft,
                size = Size(frameW, frameH),
                cornerRadius = frameR,
                style = Stroke(width = strokeW),
            )
        }

        val spark = Path().apply {
            moveTo(w * 0.50f, h * 0.458f)
            cubicTo(w * 0.506f, h * 0.488f, w * 0.512f, h * 0.494f, w * 0.542f, h * 0.50f)
            cubicTo(w * 0.512f, h * 0.506f, w * 0.506f, h * 0.512f, w * 0.50f, h * 0.542f)
            cubicTo(w * 0.494f, h * 0.512f, w * 0.488f, h * 0.506f, w * 0.458f, h * 0.50f)
            cubicTo(w * 0.488f, h * 0.494f, w * 0.494f, h * 0.488f, w * 0.50f, h * 0.458f)
            close()
        }
        drawPath(
            path = spark,
            brush = Brush.linearGradient(
                colors = listOf(Color.White, Color(0xFF67E8F9)),
                start = Offset(w * 0.46f, h * 0.46f),
                end = Offset(w * 0.54f, h * 0.54f),
            ),
        )
    }
}

@Composable
fun PrismLinkTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    content: @Composable () -> Unit,
) {
    val prismColors = if (darkTheme) ObsidianDarkColors else AlabasterLightColors
    val scheme = if (darkTheme) PrismDarkScheme else PrismLightScheme
    CompositionLocalProvider(LocalPrismColors provides prismColors) {
        MaterialTheme(
            colorScheme = scheme,
            typography = PrismTypography,
            shapes = PrismShapes,
            content = content,
        )
    }
}
