package com.crackrammer.prismlink.ui

import android.Manifest
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.Camera
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.crackrammer.prismlink.PairUriParser
import com.crackrammer.prismlink.ParsedPairUri
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

/**
 * Full-screen CameraX + ZXing QR scanner with animated corner viewfinder, torch toggle,
 * and clipboard `prismlink://pair?` URI fallback.
 */
@Composable
fun QrScannerSheet(
    zh: Boolean,
    onScanned: (ParsedPairUri) -> Unit,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val colors = LocalPrismColors.current
    var hasCameraPerm by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
                PackageManager.PERMISSION_GRANTED,
        )
    }
    val permLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        hasCameraPerm = granted
    }
    var scanHint by remember {
        mutableStateOf(
            if (zh) "将取景框对准电脑端 PrismLink 配对二维码" else "Align frame with Host PrismLink pairing QR code",
        )
    }
    var torchOn by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        if (!hasCameraPerm) {
            permLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    val analyzerExecutor = remember { Executors.newSingleThreadExecutor() }
    val boundProviderRef = remember { AtomicReference<ProcessCameraProvider?>(null) }
    val boundCameraRef = remember { AtomicReference<Camera?>(null) }
    val disposedFlag = remember { AtomicBoolean(false) }

    DisposableEffect(Unit) {
        onDispose {
            disposedFlag.set(true)
            runCatching { boundCameraRef.getAndSet(null)?.cameraControl?.enableTorch(false) }
            runCatching { boundProviderRef.getAndSet(null)?.unbindAll() }
            analyzerExecutor.shutdown()
        }
    }

    val infiniteTransition = rememberInfiniteTransition(label = "qrScanLine")
    val scanProgress by infiniteTransition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 2000, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "scanY",
    )

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xFF050608)),
    ) {
        if (hasCameraPerm) {
            var delivered by remember { mutableStateOf(false) }
            AndroidView(
                modifier = Modifier.fillMaxSize(),
                factory = { ctx ->
                    val previewView = PreviewView(ctx)
                    val future = ProcessCameraProvider.getInstance(ctx)
                    val reader = MultiFormatReader().apply {
                        setHints(
                            mapOf(
                                DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
                            ),
                        )
                    }
                    future.addListener(
                        {
                            val provider = runCatching { future.get() }.getOrNull() ?: return@addListener
                            if (disposedFlag.get()) {
                                runCatching { provider.unbindAll() }
                                return@addListener
                            }
                            boundProviderRef.set(provider)
                            val preview = Preview.Builder().build().also {
                                it.surfaceProvider = previewView.surfaceProvider
                            }
                            val analysis = ImageAnalysis.Builder()
                                .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                                .build()
                            analysis.setAnalyzer(analyzerExecutor) { image ->
                                try {
                                    if (delivered) return@setAnalyzer
                                    if (image.format == ImageFormat.YUV_420_888 ||
                                        image.format == ImageFormat.YUV_422_888
                                    ) {
                                        val plane = image.planes[0]
                                        val buf = plane.buffer
                                        val bytes = ByteArray(buf.remaining())
                                        buf.get(bytes)
                                        val source = PlanarYUVLuminanceSource(
                                            bytes,
                                            plane.rowStride,
                                            image.height,
                                            0,
                                            0,
                                            image.width,
                                            image.height,
                                            false,
                                        )
                                        val bitmap = BinaryBitmap(HybridBinarizer(source))
                                        val decoded = runCatching { reader.decodeWithState(bitmap) }.getOrNull()
                                        reader.reset()
                                        val raw = decoded?.text
                                        if (!raw.isNullOrBlank()) {
                                            val parsed = PairUriParser.parse(raw)
                                            if (parsed != null) {
                                                delivered = true
                                                ContextCompat.getMainExecutor(ctx).execute {
                                                    onScanned(parsed)
                                                }
                                            } else {
                                                ContextCompat.getMainExecutor(ctx).execute {
                                                    scanHint = if (zh) {
                                                        "检测到非 PrismLink 二维码，请扫描被控端配对码"
                                                    } else {
                                                        "Not a PrismLink QR code; scan Host pairing QR"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } finally {
                                    image.close()
                                }
                            }
                            runCatching {
                                provider.unbindAll()
                                val cam = provider.bindToLifecycle(
                                    lifecycleOwner,
                                    CameraSelector.DEFAULT_BACK_CAMERA,
                                    preview,
                                    analysis,
                                )
                                boundCameraRef.set(cam)
                            }
                        },
                        ContextCompat.getMainExecutor(ctx),
                    )
                    previewView
                },
            )

            // Viewfinder vignette + corner brackets + scanning beam
            Canvas(modifier = Modifier.fillMaxSize()) {
                val frameSize = (size.minDimension * 0.66f).coerceIn(220f, 680f)
                val left = (size.width - frameSize) / 2f
                val top = (size.height - frameSize) / 2f
                val right = left + frameSize
                val bottom = top + frameSize
                val scrim = Color(0x8C050608)

                // Darkened surrounding bands
                drawRect(scrim, topLeft = Offset.Zero, size = androidx.compose.ui.geometry.Size(size.width, top))
                drawRect(scrim, topLeft = Offset(0f, bottom), size = androidx.compose.ui.geometry.Size(size.width, size.height - bottom))
                drawRect(scrim, topLeft = Offset(0f, top), size = androidx.compose.ui.geometry.Size(left, frameSize))
                drawRect(scrim, topLeft = Offset(right, top), size = androidx.compose.ui.geometry.Size(size.width - right, frameSize))

                // Indigo corner brackets
                val cornerLen = frameSize * 0.14f
                val stroke = 7f
                val c = colors.accentPrimary
                // Top-left
                drawLine(c, Offset(left, top + cornerLen), Offset(left, top), stroke, StrokeCap.Round)
                drawLine(c, Offset(left, top), Offset(left + cornerLen, top), stroke, StrokeCap.Round)
                // Top-right
                drawLine(c, Offset(right - cornerLen, top), Offset(right, top), stroke, StrokeCap.Round)
                drawLine(c, Offset(right, top), Offset(right, top + cornerLen), stroke, StrokeCap.Round)
                // Bottom-left
                drawLine(c, Offset(left, bottom - cornerLen), Offset(left, bottom), stroke, StrokeCap.Round)
                drawLine(c, Offset(left, bottom), Offset(left + cornerLen, bottom), stroke, StrokeCap.Round)
                // Bottom-right
                drawLine(c, Offset(right - cornerLen, bottom), Offset(right, bottom), stroke, StrokeCap.Round)
                drawLine(c, Offset(right, bottom), Offset(right, bottom - cornerLen), stroke, StrokeCap.Round)

                // Animated horizontal scan laser line
                val beamY = top + frameSize * (0.08f + scanProgress * 0.84f)
                drawLine(
                    brush = Brush.horizontalGradient(
                        colors = listOf(Color.Transparent, colors.accentPrimary, Color(0xFF67E8F9), colors.accentPrimary, Color.Transparent),
                        startX = left,
                        endX = right,
                    ),
                    start = Offset(left + 12f, beamY),
                    end = Offset(right - 12f, beamY),
                    strokeWidth = 4f,
                    cap = StrokeCap.Round,
                )
            }
        } else {
            // Permission Request Center Card
            Column(
                modifier = Modifier
                    .align(Alignment.Center)
                    .padding(24.dp)
                    .clip(RoundedCornerShape(18.dp))
                    .background(colors.cardSurface)
                    .border(1.dp, colors.hairlineBorder, RoundedCornerShape(18.dp))
                    .padding(22.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Icon(
                    imageVector = PrismIcons.QrCode,
                    contentDescription = null,
                    tint = colors.accentPrimary,
                    modifier = Modifier.size(36.dp),
                )
                Text(
                    text = if (zh) "需要相机权限以扫描配对二维码" else "Camera permission required to scan QR codes",
                    color = colors.textPrimary,
                    fontSize = 14.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    textAlign = TextAlign.Center,
                )
                Button(
                    onClick = { permLauncher.launch(Manifest.permission.CAMERA) },
                    colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
                ) {
                    Text(if (zh) "授予相机权限" else "Grant Camera Permission")
                }
            }
        }

        // Top Bar: Close + Title + Torch toggle
        Row(
            modifier = Modifier
                .align(Alignment.TopCenter)
                .fillMaxWidth()
                .systemBarsPadding()
                .padding(horizontal = 16.dp, vertical = 14.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                modifier = Modifier
                    .size(40.dp)
                    .clip(CircleShape)
                    .background(Color(0x990E1017))
                    .clickable(onClick = onDismiss),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = PrismIcons.Close,
                    contentDescription = if (zh) "关闭" else "Close",
                    tint = Color.White,
                    modifier = Modifier.size(18.dp),
                )
            }
            Text(
                text = if (zh) "扫码配对" else "Scan Pairing QR",
                color = Color.White,
                fontSize = 16.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Box(
                modifier = Modifier
                    .size(40.dp)
                    .clip(CircleShape)
                    .background(if (torchOn) colors.accentPrimary else Color(0x990E1017))
                    .clickable {
                        val next = !torchOn
                        torchOn = next
                        runCatching { boundCameraRef.get()?.cameraControl?.enableTorch(next) }
                    },
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = PrismIcons.FlashOn,
                    contentDescription = if (zh) "手电筒" else "Torch",
                    tint = Color.White,
                    modifier = Modifier.size(18.dp),
                )
            }
        }

        // Bottom Hint + Paste URI fallback pill
        Column(
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .fillMaxWidth()
                .systemBarsPadding()
                .padding(horizontal = 24.dp, vertical = 24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                text = scanHint,
                color = Color.White.copy(alpha = 0.9f),
                fontSize = 13.sp,
                textAlign = TextAlign.Center,
            )
            OutlinedButton(
                onClick = {
                    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                    val clip = runCatching { cm?.primaryClip }.getOrNull()
                    val raw = if (clip != null && clip.itemCount > 0) {
                        clip.getItemAt(0)?.text?.toString()?.trim()
                    } else {
                        null
                    }
                    val parsed = PairUriParser.parse(raw)
                    if (parsed != null) {
                        onScanned(parsed)
                    } else {
                        scanHint = if (zh) "剪贴板中未找到有效 prismlink://pair 链接" else "No valid prismlink://pair URI in clipboard"
                    }
                },
                shape = RoundedCornerShape(999.dp),
            ) {
                Icon(PrismIcons.Clipboard, contentDescription = null, tint = Color.White, modifier = Modifier.size(15.dp))
                Spacer(modifier = Modifier.width(6.dp))
                Text(if (zh) "从剪贴板粘贴配对链接" else "Paste Pairing URI", color = Color.White, fontSize = 12.5.sp)
            }
        }
    }
}
