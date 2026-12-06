package com.crackrammer.prismlink.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathBuilder
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.unit.dp

/**
 * Pure offline Compose ImageVector icon pack (Lucide-aligned 24dp stroke geometry).
 * Zero external icon-font or remote Gradle artifacts required.
 */
object PrismIcons {
    private fun strokeIcon(
        name: String,
        strokeWidth: Float = 2f,
        block: PathBuilder.() -> Unit,
    ): ImageVector = ImageVector.Builder(
        name = name,
        defaultWidth = 24.dp,
        defaultHeight = 24.dp,
        viewportWidth = 24f,
        viewportHeight = 24f,
    ).apply {
        path(
            fill = null,
            stroke = SolidColor(Color.Black),
            strokeLineWidth = strokeWidth,
            strokeLineCap = StrokeCap.Round,
            strokeLineJoin = StrokeJoin.Round,
            pathBuilder = block,
        )
    }.build()

    private fun filledIcon(
        name: String,
        block: PathBuilder.() -> Unit,
    ): ImageVector = ImageVector.Builder(
        name = name,
        defaultWidth = 24.dp,
        defaultHeight = 24.dp,
        viewportWidth = 24f,
        viewportHeight = 24f,
    ).apply {
        path(
            fill = SolidColor(Color.Black),
            pathBuilder = block,
        )
    }.build()

    val Monitor: ImageVector by lazy {
        strokeIcon("Monitor") {
            moveTo(4f, 4f); lineTo(20f, 4f); quadTo(22f, 4f, 22f, 6f)
            lineTo(22f, 15f); quadTo(22f, 17f, 20f, 17f); lineTo(4f, 17f)
            quadTo(2f, 17f, 2f, 15f); lineTo(2f, 6f); quadTo(2f, 4f, 4f, 4f); close()
            moveTo(8f, 21f); lineTo(16f, 21f)
            moveTo(12f, 17f); lineTo(12f, 21f)
        }
    }

    val Terminal: ImageVector by lazy {
        strokeIcon("Terminal") {
            moveTo(4f, 17f); lineTo(10f, 11f); lineTo(4f, 5f)
            moveTo(12f, 19f); lineTo(20f, 19f)
        }
    }

    val Laptop: ImageVector by lazy {
        strokeIcon("Laptop") {
            moveTo(5f, 5f); lineTo(19f, 5f); quadTo(20f, 5f, 20f, 6f)
            lineTo(20f, 16f); lineTo(4f, 16f); lineTo(4f, 6f); quadTo(4f, 5f, 5f, 5f); close()
            moveTo(2f, 19f); lineTo(22f, 19f)
        }
    }

    val Settings: ImageVector by lazy {
        strokeIcon("Settings") {
            moveTo(12f, 9f); curveTo(13.66f, 9f, 15f, 10.34f, 15f, 12f)
            curveTo(15f, 13.66f, 13.66f, 15f, 12f, 15f)
            curveTo(10.34f, 15f, 9f, 13.66f, 9f, 12f)
            curveTo(9f, 10.34f, 10.34f, 9f, 12f, 9f); close()
            moveTo(12f, 2f); lineTo(12f, 5f)
            moveTo(12f, 19f); lineTo(12f, 22f)
            moveTo(2f, 12f); lineTo(5f, 12f)
            moveTo(19f, 12f); lineTo(22f, 12f)
            moveTo(4.93f, 4.93f); lineTo(7.05f, 7.05f)
            moveTo(16.95f, 16.95f); lineTo(19.07f, 19.07f)
            moveTo(19.07f, 4.93f); lineTo(16.95f, 7.05f)
            moveTo(7.05f, 16.95f); lineTo(4.93f, 19.07f)
        }
    }

    val Plus: ImageVector by lazy {
        strokeIcon("Plus") {
            moveTo(12f, 5f); lineTo(12f, 19f)
            moveTo(5f, 12f); lineTo(19f, 12f)
        }
    }

    val Close: ImageVector by lazy {
        strokeIcon("Close") {
            moveTo(18f, 6f); lineTo(6f, 18f)
            moveTo(6f, 6f); lineTo(18f, 18f)
        }
    }

    val Check: ImageVector by lazy {
        strokeIcon("Check") {
            moveTo(20f, 6f); lineTo(9f, 17f); lineTo(4f, 12f)
        }
    }

    val Refresh: ImageVector by lazy {
        strokeIcon("Refresh") {
            moveTo(21f, 12f); arcTo(9f, 9f, 0f, false, true, 6.4f, 19f)
            moveTo(3f, 12f); arcTo(9f, 9f, 0f, false, true, 17.6f, 5f)
            moveTo(17f, 2f); lineTo(18f, 5.5f); lineTo(14.5f, 6f)
            moveTo(7f, 22f); lineTo(6f, 18.5f); lineTo(9.5f, 18f)
        }
    }

    val QrCode: ImageVector by lazy {
        strokeIcon("QrCode") {
            moveTo(3f, 3f); lineTo(9f, 3f); lineTo(9f, 9f); lineTo(3f, 9f); close()
            moveTo(15f, 3f); lineTo(21f, 3f); lineTo(21f, 9f); lineTo(15f, 9f); close()
            moveTo(3f, 15f); lineTo(9f, 15f); lineTo(9f, 21f); lineTo(3f, 21f); close()
            moveTo(15f, 15f); lineTo(17f, 15f); lineTo(17f, 17f)
            moveTo(19f, 19f); lineTo(21f, 19f); lineTo(21f, 21f)
            moveTo(15f, 20f); lineTo(17f, 20f)
            moveTo(20f, 15f); lineTo(21f, 15f)
        }
    }

    val StarOutline: ImageVector by lazy {
        strokeIcon("StarOutline") {
            moveTo(12f, 2.5f); lineTo(14.9f, 8.6f); lineTo(21.6f, 9.5f)
            lineTo(16.7f, 14.2f); lineTo(17.9f, 20.9f); lineTo(12f, 17.7f)
            lineTo(6.1f, 20.9f); lineTo(7.3f, 14.2f); lineTo(2.4f, 9.5f)
            lineTo(9.1f, 8.6f); close()
        }
    }

    val StarFilled: ImageVector by lazy {
        filledIcon("StarFilled") {
            moveTo(12f, 2.5f); lineTo(14.9f, 8.6f); lineTo(21.6f, 9.5f)
            lineTo(16.7f, 14.2f); lineTo(17.9f, 20.9f); lineTo(12f, 17.7f)
            lineTo(6.1f, 20.9f); lineTo(7.3f, 14.2f); lineTo(2.4f, 9.5f)
            lineTo(9.1f, 8.6f); close()
        }
    }

    val MoreVert: ImageVector by lazy {
        filledIcon("MoreVert") {
            moveTo(12f, 5f); arcTo(1.6f, 1.6f, 0f, true, true, 11.99f, 5f); close()
            moveTo(12f, 12f); arcTo(1.6f, 1.6f, 0f, true, true, 11.99f, 12f); close()
            moveTo(12f, 19f); arcTo(1.6f, 1.6f, 0f, true, true, 11.99f, 19f); close()
        }
    }

    val Power: ImageVector by lazy {
        strokeIcon("Power") {
            moveTo(12f, 2f); lineTo(12f, 11f)
            moveTo(18.36f, 6.64f); arcTo(9f, 9f, 0f, true, true, 5.64f, 6.64f)
        }
    }

    val ArrowForward: ImageVector by lazy {
        strokeIcon("ArrowForward") {
            moveTo(5f, 12f); lineTo(19f, 12f)
            moveTo(13f, 6f); lineTo(19f, 12f); lineTo(13f, 18f)
        }
    }

    val ArrowUp: ImageVector by lazy {
        strokeIcon("ArrowUp") {
            moveTo(12f, 18f); lineTo(12f, 6f)
            moveTo(6f, 12f); lineTo(12f, 6f); lineTo(18f, 12f)
        }
    }

    val ArrowDown: ImageVector by lazy {
        strokeIcon("ArrowDown") {
            moveTo(12f, 6f); lineTo(12f, 18f)
            moveTo(6f, 12f); lineTo(12f, 18f); lineTo(18f, 12f)
        }
    }

    val ArrowLeft: ImageVector by lazy {
        strokeIcon("ArrowLeft") {
            moveTo(18f, 12f); lineTo(6f, 12f)
            moveTo(12f, 6f); lineTo(6f, 12f); lineTo(12f, 18f)
        }
    }

    val ArrowRight: ImageVector by lazy {
        strokeIcon("ArrowRight") {
            moveTo(6f, 12f); lineTo(18f, 12f)
            moveTo(12f, 6f); lineTo(18f, 12f); lineTo(12f, 18f)
        }
    }

    val Copy: ImageVector by lazy {
        strokeIcon("Copy") {
            moveTo(9f, 9f); lineTo(19f, 9f); quadTo(21f, 9f, 21f, 11f)
            lineTo(21f, 19f); quadTo(21f, 21f, 19f, 21f); lineTo(9f, 21f)
            quadTo(7f, 21f, 7f, 19f); lineTo(7f, 11f); quadTo(7f, 9f, 9f, 9f); close()
            moveTo(5f, 15f); lineTo(4f, 15f); quadTo(3f, 15f, 3f, 14f)
            lineTo(3f, 5f); quadTo(3f, 3f, 5f, 3f); lineTo(14f, 3f); quadTo(15f, 3f, 15f, 4f); lineTo(15f, 5f)
        }
    }

    val ShieldCheck: ImageVector by lazy {
        strokeIcon("ShieldCheck") {
            moveTo(12f, 2f); lineTo(20f, 5f); lineTo(20f, 11f)
            curveTo(20f, 16.2f, 16.5f, 20.3f, 12f, 22f)
            curveTo(7.5f, 20.3f, 4f, 16.2f, 4f, 11f); lineTo(4f, 5f); close()
            moveTo(9f, 12f); lineTo(11f, 14f); lineTo(15.5f, 9.5f)
        }
    }

    val Trash: ImageVector by lazy {
        strokeIcon("Trash") {
            moveTo(3f, 6f); lineTo(21f, 6f)
            moveTo(8f, 6f); lineTo(8f, 4f); quadTo(8f, 3f, 9f, 3f); lineTo(15f, 3f); quadTo(16f, 3f, 16f, 4f); lineTo(16f, 6f)
            moveTo(6f, 6f); lineTo(7f, 20f); quadTo(7f, 21f, 8f, 21f); lineTo(16f, 21f); quadTo(17f, 21f, 17f, 20f); lineTo(18f, 6f)
            moveTo(10f, 11f); lineTo(10f, 17f)
            moveTo(14f, 11f); lineTo(14f, 17f)
        }
    }

    val Edit: ImageVector by lazy {
        strokeIcon("Edit") {
            moveTo(17f, 3f); lineTo(21f, 7f); lineTo(8f, 20f); lineTo(3f, 21f); lineTo(4f, 16f); close()
        }
    }

    val Wifi: ImageVector by lazy {
        strokeIcon("Wifi") {
            moveTo(5f, 12.55f); arcTo(11f, 11f, 0f, false, true, 19f, 12.55f)
            moveTo(8.5f, 16.1f); arcTo(6f, 6f, 0f, false, true, 15.5f, 16.1f)
            moveTo(12f, 20f); lineTo(12.01f, 20f)
        }
    }

    val Touchpad: ImageVector by lazy {
        strokeIcon("Touchpad") {
            moveTo(4f, 4f); lineTo(20f, 4f); quadTo(22f, 4f, 22f, 6f)
            lineTo(22f, 18f); quadTo(22f, 20f, 20f, 20f); lineTo(4f, 20f)
            quadTo(2f, 20f, 2f, 18f); lineTo(2f, 6f); quadTo(2f, 4f, 4f, 4f); close()
            moveTo(2f, 15f); lineTo(22f, 15f)
            moveTo(12f, 15f); lineTo(12f, 20f)
        }
    }

    val Gamepad: ImageVector by lazy {
        strokeIcon("Gamepad") {
            moveTo(6f, 7f); lineTo(18f, 7f); quadTo(22f, 7f, 22f, 12f)
            lineTo(21f, 17f); quadTo(20f, 19f, 18f, 19f); lineTo(15f, 16f)
            lineTo(9f, 16f); lineTo(6f, 19f); quadTo(4f, 19f, 3f, 17f)
            lineTo(2f, 12f); quadTo(2f, 7f, 6f, 7f); close()
            moveTo(6f, 11.5f); lineTo(10f, 11.5f)
            moveTo(8f, 9.5f); lineTo(8f, 13.5f)
            moveTo(15.5f, 10.5f); lineTo(15.51f, 10.5f)
            moveTo(18f, 12.5f); lineTo(18.01f, 12.5f)
        }
    }

    val Keyboard: ImageVector by lazy {
        strokeIcon("Keyboard") {
            moveTo(3f, 6f); lineTo(21f, 6f); quadTo(22f, 6f, 22f, 7f)
            lineTo(22f, 17f); quadTo(22f, 18f, 21f, 18f); lineTo(3f, 18f)
            quadTo(2f, 18f, 2f, 17f); lineTo(2f, 7f); quadTo(2f, 6f, 3f, 6f); close()
            moveTo(6f, 10f); lineTo(6.01f, 10f)
            moveTo(10f, 10f); lineTo(10.01f, 10f)
            moveTo(14f, 10f); lineTo(14.01f, 10f)
            moveTo(18f, 10f); lineTo(18.01f, 10f)
            moveTo(7f, 14f); lineTo(17f, 14f)
        }
    }

    val Mic: ImageVector by lazy {
        strokeIcon("Mic") {
            moveTo(12f, 2f); quadTo(15f, 2f, 15f, 5f); lineTo(15f, 11f)
            quadTo(15f, 14f, 12f, 14f); quadTo(9f, 14f, 9f, 11f); lineTo(9f, 5f)
            quadTo(9f, 2f, 12f, 2f); close()
            moveTo(19f, 10f); lineTo(19f, 11f); arcTo(7f, 7f, 0f, false, true, 5f, 11f); lineTo(5f, 10f)
            moveTo(12f, 18f); lineTo(12f, 22f)
            moveTo(8f, 22f); lineTo(16f, 22f)
        }
    }

    val MicOff: ImageVector by lazy {
        strokeIcon("MicOff") {
            moveTo(2f, 2f); lineTo(22f, 22f)
            moveTo(9f, 5f); quadTo(9f, 2f, 12f, 2f); quadTo(15f, 2f, 15f, 5f); lineTo(15f, 10f)
            moveTo(9f, 9f); lineTo(9f, 11f); quadTo(9f, 14f, 12f, 14f)
            moveTo(17f, 17f); arcTo(7f, 7f, 0f, false, true, 5f, 11f); lineTo(5f, 10f)
            moveTo(12f, 18f); lineTo(12f, 22f)
        }
    }

    val Clipboard: ImageVector by lazy {
        strokeIcon("Clipboard") {
            moveTo(9f, 3f); lineTo(15f, 3f); lineTo(15f, 6f); lineTo(9f, 6f); close()
            moveTo(15f, 4.5f); lineTo(18f, 4.5f); quadTo(19f, 4.5f, 19f, 6f)
            lineTo(19f, 20f); quadTo(19f, 21f, 18f, 21f); lineTo(6f, 21f)
            quadTo(5f, 21f, 5f, 20f); lineTo(5f, 6f); quadTo(5f, 4.5f, 6f, 4.5f); lineTo(9f, 4.5f)
        }
    }

    val Draw: ImageVector by lazy {
        strokeIcon("Draw") {
            moveTo(12f, 19f); lineTo(19f, 12f); lineTo(22f, 15f); lineTo(15f, 22f); close()
            moveTo(18f, 13f); lineTo(16.5f, 5.5f); lineTo(2f, 2f); lineTo(5.5f, 16.5f); lineTo(13f, 18f)
            moveTo(2f, 2f); lineTo(9.5f, 9.5f)
        }
    }

    val Chat: ImageVector by lazy {
        strokeIcon("Chat") {
            moveTo(21f, 15f); quadTo(21f, 17f, 19f, 17f); lineTo(7f, 17f)
            lineTo(3f, 21f); lineTo(3f, 5f); quadTo(3f, 3f, 5f, 3f); lineTo(19f, 3f)
            quadTo(21f, 3f, 21f, 5f); close()
        }
    }

    val Folder: ImageVector by lazy {
        strokeIcon("Folder") {
            moveTo(3f, 6f); quadTo(3f, 4f, 5f, 4f); lineTo(9f, 4f); lineTo(11f, 7f)
            lineTo(19f, 7f); quadTo(21f, 7f, 21f, 9f); lineTo(21f, 18f)
            quadTo(21f, 20f, 19f, 20f); lineTo(5f, 20f); quadTo(3f, 20f, 3f, 18f); close()
        }
    }

    val File: ImageVector by lazy {
        strokeIcon("File") {
            moveTo(6f, 3f); lineTo(14f, 3f); lineTo(19f, 8f); lineTo(19f, 20f)
            quadTo(19f, 21f, 18f, 21f); lineTo(6f, 21f); quadTo(5f, 21f, 5f, 20f); lineTo(5f, 4f)
            quadTo(5f, 3f, 6f, 3f); close()
            moveTo(14f, 3f); lineTo(14f, 8f); lineTo(19f, 8f)
        }
    }

    val Upload: ImageVector by lazy {
        strokeIcon("Upload") {
            moveTo(21f, 15f); lineTo(21f, 19f); quadTo(21f, 21f, 19f, 21f)
            lineTo(5f, 21f); quadTo(3f, 21f, 3f, 19f); lineTo(3f, 15f)
            moveTo(17f, 8f); lineTo(12f, 3f); lineTo(7f, 8f)
            moveTo(12f, 3f); lineTo(12f, 15f)
        }
    }

    val Download: ImageVector by lazy {
        strokeIcon("Download") {
            moveTo(21f, 15f); lineTo(21f, 19f); quadTo(21f, 21f, 19f, 21f)
            lineTo(5f, 21f); quadTo(3f, 21f, 3f, 19f); lineTo(3f, 15f)
            moveTo(7f, 10f); lineTo(12f, 15f); lineTo(17f, 10f)
            moveTo(12f, 15f); lineTo(12f, 3f)
        }
    }

    val Share: ImageVector by lazy {
        strokeIcon("Share") {
            moveTo(4f, 12f); lineTo(4f, 20f); quadTo(4f, 21f, 5f, 21f)
            lineTo(19f, 21f); quadTo(20f, 21f, 20f, 20f); lineTo(20f, 12f)
            moveTo(16f, 6f); lineTo(12f, 2f); lineTo(8f, 6f)
            moveTo(12f, 2f); lineTo(12f, 15f)
        }
    }

    val Sliders: ImageVector by lazy {
        strokeIcon("Sliders") {
            moveTo(4f, 6f); lineTo(20f, 6f)
            moveTo(4f, 12f); lineTo(20f, 12f)
            moveTo(4f, 18f); lineTo(20f, 18f)
            moveTo(9f, 4f); lineTo(9f, 8f)
            moveTo(15f, 10f); lineTo(15f, 14f)
            moveTo(11f, 16f); lineTo(11f, 20f)
        }
    }

    val Link: ImageVector by lazy {
        strokeIcon("Link") {
            moveTo(10f, 13f); arcTo(5f, 5f, 0f, false, false, 17.5f, 13.5f); lineTo(20.5f, 10.5f)
            arcTo(5f, 5f, 0f, false, false, 13.5f, 3.5f); lineTo(11.7f, 5.3f)
            moveTo(14f, 11f); arcTo(5f, 5f, 0f, false, false, 6.5f, 10.5f); lineTo(3.5f, 13.5f)
            arcTo(5f, 5f, 0f, false, false, 10.5f, 20.5f); lineTo(12.3f, 18.7f)
        }
    }

    val Sun: ImageVector by lazy {
        strokeIcon("Sun") {
            moveTo(12f, 8f); arcTo(4f, 4f, 0f, true, true, 11.99f, 8f); close()
            moveTo(12f, 2f); lineTo(12f, 4f)
            moveTo(12f, 20f); lineTo(12f, 22f)
            moveTo(2f, 12f); lineTo(4f, 12f)
            moveTo(20f, 12f); lineTo(22f, 12f)
            moveTo(4.9f, 4.9f); lineTo(6.3f, 6.3f)
            moveTo(17.7f, 17.7f); lineTo(19.1f, 19.1f)
            moveTo(19.1f, 4.9f); lineTo(17.7f, 6.3f)
            moveTo(6.3f, 17.7f); lineTo(4.9f, 19.1f)
        }
    }

    val Moon: ImageVector by lazy {
        strokeIcon("Moon") {
            moveTo(21f, 12.79f); arcTo(9f, 9f, 0f, true, true, 11.21f, 3f)
            arcTo(7f, 7f, 0f, false, false, 21f, 12.79f); close()
        }
    }

    val Globe: ImageVector by lazy {
        strokeIcon("Globe") {
            moveTo(12f, 2f); arcTo(10f, 10f, 0f, true, true, 11.99f, 2f); close()
            moveTo(2f, 12f); lineTo(22f, 12f)
            moveTo(12f, 2f); curveTo(15f, 5.5f, 15f, 18.5f, 12f, 22f)
            moveTo(12f, 2f); curveTo(9f, 5.5f, 9f, 18.5f, 12f, 22f)
        }
    }

    val FlashOn: ImageVector by lazy {
        strokeIcon("FlashOn") {
            moveTo(13f, 2f); lineTo(4f, 14f); lineTo(12f, 14f); lineTo(11f, 22f); lineTo(20f, 10f); lineTo(12f, 10f); close()
        }
    }

    val Undo: ImageVector by lazy {
        strokeIcon("Undo") {
            moveTo(3f, 9f); lineTo(9f, 3f); moveTo(3f, 9f); lineTo(9f, 15f)
            moveTo(3f, 9f); lineTo(15f, 9f); arcTo(5f, 5f, 0f, false, true, 15f, 19f); lineTo(11f, 19f)
        }
    }

    val Lock: ImageVector by lazy {
        strokeIcon("Lock") {
            moveTo(5f, 11f); lineTo(19f, 11f); quadTo(20f, 11f, 20f, 12f)
            lineTo(20f, 20f); quadTo(20f, 21f, 19f, 21f); lineTo(5f, 21f)
            quadTo(4f, 21f, 4f, 20f); lineTo(4f, 12f); quadTo(4f, 11f, 5f, 11f); close()
            moveTo(7f, 11f); lineTo(7f, 7f); arcTo(5f, 5f, 0f, false, true, 17f, 7f); lineTo(17f, 11f)
        }
    }

    val EyeOff: ImageVector by lazy {
        strokeIcon("EyeOff") {
            moveTo(2f, 2f); lineTo(22f, 22f)
            moveTo(10.5f, 6.2f); curveTo(11f, 6.1f, 11.5f, 6f, 12f, 6f)
            curveTo(17f, 6f, 21f, 12f, 21f, 12f); curveTo(20.4f, 12.9f, 19.6f, 13.8f, 18.8f, 14.6f)
            moveTo(6.6f, 6.6f); curveTo(4.7f, 8f, 3f, 12f, 3f, 12f)
            curveTo(3f, 12f, 7f, 18f, 12f, 18f); curveTo(13.5f, 18f, 14.9f, 17.5f, 16.2f, 16.6f)
        }
    }

    val Send: ImageVector by lazy {
        strokeIcon("Send") {
            moveTo(22f, 2f); lineTo(11f, 13f)
            moveTo(22f, 2f); lineTo(15f, 22f); lineTo(11f, 13f); lineTo(2f, 9f); close()
        }
    }

    val Search: ImageVector by lazy {
        strokeIcon("Search") {
            moveTo(11f, 4f); arcTo(7f, 7f, 0f, true, true, 10.99f, 4f); close()
            moveTo(21f, 21f); lineTo(16.2f, 16.2f)
        }
    }

    val Key: ImageVector by lazy {
        strokeIcon("Key") {
            moveTo(7.5f, 15.5f); arcTo(4.5f, 4.5f, 0f, true, true, 7.51f, 15.5f); close()
            moveTo(10.8f, 12.2f); lineTo(20f, 3f)
            moveTo(16.5f, 6.5f); lineTo(19.5f, 9.5f)
            moveTo(19f, 4f); lineTo(21.5f, 6.5f)
        }
    }

    val Bell: ImageVector by lazy {
        strokeIcon("Bell") {
            moveTo(6f, 8f); arcTo(6f, 6f, 0f, false, true, 18f, 8f)
            lineTo(18f, 15f); lineTo(20f, 17f); lineTo(4f, 17f); lineTo(6f, 15f); close()
            moveTo(10f, 20f); arcTo(2f, 2f, 0f, false, false, 14f, 20f)
        }
    }
}
