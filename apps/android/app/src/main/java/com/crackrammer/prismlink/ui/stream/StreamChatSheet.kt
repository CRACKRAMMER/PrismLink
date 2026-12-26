package com.crackrammer.prismlink.ui.stream

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.ui.LocalPrismColors
import com.crackrammer.prismlink.ui.PrismIcons
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.prismlink_client_ffi.AndroidChatMessage
import uniffi.prismlink_client_ffi.PrismLinkAndroidClient
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun StreamChatSheet(
    zh: Boolean,
    client: PrismLinkAndroidClient,
    sendScope: CoroutineScope,
    messages: List<AndroidChatMessage>,
    selfMessageIds: Set<ULong>,
    draft: String,
    onDraftChange: (String) -> Unit,
    onMessageSent: (AndroidChatMessage) -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalPrismColors.current
    val chatSheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val chatListState = rememberLazyListState()
    var sendingChat by remember { mutableStateOf(false) }
    val timeFmt = remember { SimpleDateFormat("HH:mm", Locale.getDefault()) }

    LaunchedEffect(messages.size) {
        if (messages.isNotEmpty()) {
            chatListState.animateScrollToItem(messages.lastIndex)
        }
    }

    fun submitChatAsync() {
        val trimmed = draft.trim()
        if (trimmed.isEmpty() || sendingChat) return
        sendingChat = true
        onDraftChange("")
        sendScope.launch {
            try {
                val sent = withContext(Dispatchers.IO) { client.sendChat(trimmed) }
                if (sent != null) {
                    onMessageSent(sent)
                }
            } finally {
                sendingChat = false
            }
        }
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = chatSheetState,
        containerColor = colors.cardSurface,
        contentColor = colors.textPrimary,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .imePadding()
                .padding(horizontal = 18.dp, vertical = 6.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(
                text = if (zh) "会话文字聊天" else "Session Chat",
                fontSize = 16.sp,
                fontWeight = FontWeight.Bold,
            )
            LazyColumn(
                state = chatListState,
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 120.dp, max = 260.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (messages.isEmpty()) {
                    item {
                        Text(
                            text = if (zh) "暂无聊天消息" else "No messages yet",
                            color = colors.textMuted,
                            fontSize = 13.sp,
                        )
                    }
                }
                items(messages) { m ->
                    val isSelf = m.messageId in selfMessageIds
                    val align = if (isSelf) Alignment.End else Alignment.Start
                    val bubbleBg = if (isSelf) colors.accentSoft else colors.elevatedSurface
                    val senderLabel = when {
                        isSelf -> if (zh) "我" else "Me"
                        m.fromHost -> if (zh) "被控端 · ${m.senderName}" else "Host · ${m.senderName}"
                        else -> m.senderName
                    }
                    Column(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalAlignment = align,
                    ) {
                        Column(
                            modifier = Modifier
                                .widthIn(max = 320.dp)
                                .clip(RoundedCornerShape(12.dp))
                                .background(bubbleBg)
                                .padding(horizontal = 12.dp, vertical = 8.dp),
                            verticalArrangement = Arrangement.spacedBy(2.dp),
                        ) {
                            Text(
                                text = "$senderLabel · ${timeFmt.format(Date(m.timestampUnix.toLong() * 1000L))}",
                                color = if (m.fromHost && !isSelf) colors.statusLan else colors.textMuted,
                                fontSize = 10.5.sp,
                            )
                            Text(text = m.text, color = colors.textPrimary, fontSize = 13.sp)
                        }
                    }
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedTextField(
                    value = draft,
                    onValueChange = onDraftChange,
                    placeholder = { Text(if (zh) "输入消息…" else "Message…") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                    keyboardActions = KeyboardActions(onSend = { submitChatAsync() }),
                    modifier = Modifier.weight(1f),
                )
                Button(
                    enabled = draft.isNotBlank() && !sendingChat,
                    onClick = { submitChatAsync() },
                    colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
                ) {
                    Icon(PrismIcons.Send, contentDescription = if (zh) "发送" else "Send", modifier = Modifier.size(16.dp))
                }
            }
            Spacer(modifier = Modifier.height(6.dp))
        }
    }
}
