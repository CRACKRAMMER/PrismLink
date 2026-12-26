package com.crackrammer.prismlink.ui.stream

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.ui.LocalPrismColors
import com.crackrammer.prismlink.ui.linkBadgeTint
import kotlinx.coroutines.delay
import uniffi.prismlink_client_ffi.AndroidControlHandoffEvent
import uniffi.prismlink_client_ffi.AndroidControlState
import uniffi.prismlink_client_ffi.AndroidSessionPermissions
import uniffi.prismlink_client_ffi.AndroidTelemetrySnapshot

@Composable
internal fun StreamStatusControlBar(
    zh: Boolean,
    reconnectingAttempt: Int,
    awaitingApproval: Boolean,
    waitingForNetwork: Boolean,
    telemetry: AndroidTelemetrySnapshot?,
    videoWidth: Int,
    videoHeight: Int,
    controlState: AndroidControlState?,
    hostPerms: AndroidSessionPermissions,
    zoomScale: Float,
    onCancelReconnect: () -> Unit,
    onRequestControl: () -> Unit,
    onResetZoom: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    Row(
        modifier = modifier
            .clip(RoundedCornerShape(999.dp))
            .background(colors.hudGlass)
            .border(1.dp, colors.hairlineBorder, RoundedCornerShape(999.dp))
            .padding(horizontal = 12.dp, vertical = 5.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (reconnectingAttempt > 0) {
            Box(modifier = Modifier.size(7.dp).clip(CircleShape).background(colors.statusDerp))
            Text(
                text = when {
                    awaitingApproval && zh -> "等待主机批准…"
                    awaitingApproval -> "Awaiting approval…"
                    waitingForNetwork && zh -> "等待网络恢复…"
                    waitingForNetwork -> "Waiting for network…"
                    zh -> "重连中 ($reconnectingAttempt/5)…"
                    else -> "Reconnecting ($reconnectingAttempt/5)…"
                },
                color = colors.textPrimary,
                fontSize = 13.sp,
                maxLines = 1,
                modifier = Modifier.weight(1f, fill = false),
            )
            TextButton(onClick = onCancelReconnect) {
                Text(if (zh) "取消" else "Cancel", color = colors.accentPrimary)
            }
        } else {
            telemetry?.let { t ->
                val lc = linkBadgeTint(t.linkLabel, colors)
                Box(modifier = Modifier.size(7.dp).clip(CircleShape).background(lc))
                Text(
                    text = "${t.linkLabel} · ${videoWidth}×${videoHeight}",
                    color = lc,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.SemiBold,
                    fontFamily = FontFamily.Monospace,
                )
                Text(
                    text = "${"%.1f".format(t.rttMs)}ms · ${"%.0f".format(t.fps)} FPS · ${"%.1f".format(t.bitrateMbps)} Mbps",
                    color = colors.textPrimary,
                    fontSize = 11.sp,
                    fontFamily = FontFamily.Monospace,
                )
            }
        }
        val cs = controlState
        if (cs != null && !cs.isController) {
            Text(
                text = if (zh) "观看中" else "OBSERVER",
                color = colors.statusDerp,
                fontSize = 10.5.sp,
                fontWeight = FontWeight.Bold,
            )
            if (cs.handoffAvailable) {
                Text(
                    text = if (cs.controllerSessionId == 0uL) {
                        if (zh) "接管控制" else "Take Control"
                    } else {
                        if (zh) "请求控制" else "Request"
                    },
                    color = colors.accentPrimary,
                    fontSize = 10.5.sp,
                    fontWeight = FontWeight.Bold,
                    modifier = Modifier.clickable(onClick = onRequestControl),
                )
            }
        } else if (cs != null && cs.observerCount > 0u) {
            Text(
                text = if (zh) "控端(+${cs.observerCount})" else "CTRL(+${cs.observerCount})",
                color = colors.accentPrimary,
                fontSize = 10.5.sp,
                fontWeight = FontWeight.Bold,
            )
        } else if (hostPerms.viewOnly) {
            Text(
                text = if (zh) "仅观看" else "VIEW",
                color = colors.statusDerp,
                fontSize = 10.5.sp,
                fontWeight = FontWeight.Bold,
            )
        }
        if (zoomScale > 1f) {
            Text(
                text = "${"%.2f".format(zoomScale).removeSuffix("0")}×",
                color = colors.accentPrimary,
                fontSize = 11.sp,
                fontWeight = FontWeight.Bold,
                fontFamily = FontFamily.Monospace,
                modifier = Modifier.clickable(
                    onClickLabel = if (zh) "还原缩放" else "Reset zoom",
                    onClick = onResetZoom,
                ),
            )
        }
    }
}

@Composable
internal fun ControlHandoffApprovalDialog(
    zh: Boolean,
    request: AndroidControlHandoffEvent,
    onApprove: () -> Unit,
    onDeny: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = {},
        title = {
            Text(if (zh) "控制权接管请求" else "Control Handoff Request")
        },
        text = {
            Text(
                if (zh) {
                    "「${request.requesterName.ifBlank { "其他客户端" }}」请求接管此主机的远程控制权（25 秒未响应将自动拒绝）。"
                } else {
                    "${request.requesterName.ifBlank { "Another client" }} is requesting control of this host (auto-denies after 25s)."
                },
            )
        },
        confirmButton = {
            TextButton(onClick = onApprove) {
                Text(if (zh) "同意移交" else "Approve")
            }
        },
        dismissButton = {
            TextButton(onClick = onDeny) {
                Text(if (zh) "拒绝" else "Deny")
            }
        },
    )
}

@Composable
internal fun ControlHandoffBanner(
    message: String,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    LaunchedEffect(message) {
        delay(3500)
        onDismiss()
    }
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(999.dp),
        color = colors.hudGlass,
        border = BorderStroke(1.dp, colors.accentPrimary),
    ) {
        Text(
            text = message,
            color = colors.textPrimary,
            fontSize = 11.5.sp,
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 5.dp),
        )
    }
}
