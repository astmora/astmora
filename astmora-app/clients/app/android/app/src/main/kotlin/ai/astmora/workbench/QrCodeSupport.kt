package ai.astmora.workbench

import android.Manifest
import android.content.ContentValues
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color as AndroidColor
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.widget.Toast
import java.io.File
import java.io.FileOutputStream
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.EncodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.RGBLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeWriter
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Generates a crisp black-on-white QR code [Bitmap] offline.
 */
internal fun generateQrAndroidBitmap(content: String, sizePx: Int = 560): Bitmap? {
    if (content.isBlank()) return null
    return runCatching {
        val hints = mapOf(
            EncodeHintType.CHARACTER_SET to "UTF-8",
            EncodeHintType.MARGIN to 1,
        )
        val matrix = QRCodeWriter().encode(content, BarcodeFormat.QR_CODE, sizePx, sizePx, hints)
        val w = matrix.width
        val h = matrix.height
        val pixels = IntArray(w * h)
        for (y in 0 until h) {
            val rowOffset = y * w
            for (x in 0 until w) {
                pixels[rowOffset + x] = if (matrix.get(x, y)) AndroidColor.BLACK else AndroidColor.WHITE
            }
        }
        val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        bmp.setPixels(pixels, 0, w, 0, 0, w, h)
        bmp
    }.getOrNull()
}

/**
 * Generates a crisp black-on-white QR code [ImageBitmap] offline (no Play Services required).
 */
internal fun generateQrBitmap(content: String, sizePx: Int = 560): ImageBitmap? =
    generateQrAndroidBitmap(content, sizePx)?.asImageBitmap()

/**
 * Renders [content] to a PNG QR code image and saves it into the user's Pictures/Astmora gallery
 * so single-phone users can scan it directly inside WeChat ("扫一扫 -> 相册").
 */
internal suspend fun saveQrCodeToGallery(
    context: Context,
    content: String,
    filePrefix: String = "astmora_wechat_qr",
): Result<String> = withContext(Dispatchers.IO) {
    runCatching {
        val bitmap = generateQrAndroidBitmap(content, sizePx = 720)
            ?: error("二维码内容为空")
        try {
            val fileName = "${filePrefix}_${System.currentTimeMillis()}.png"
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val resolver = context.contentResolver
                val values = ContentValues().apply {
                    put(MediaStore.Images.Media.DISPLAY_NAME, fileName)
                    put(MediaStore.Images.Media.MIME_TYPE, "image/png")
                    put(MediaStore.Images.Media.RELATIVE_PATH, "${Environment.DIRECTORY_PICTURES}/Astmora")
                    put(MediaStore.Images.Media.IS_PENDING, 1)
                }
                val uri = resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values)
                    ?: error("无法写入系统相册")
                try {
                    resolver.openOutputStream(uri)?.use { out ->
                        if (!bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)) {
                            error("PNG 编码失败")
                        }
                    } ?: error("无法打开相册输出流")
                    values.clear()
                    values.put(MediaStore.Images.Media.IS_PENDING, 0)
                    resolver.update(uri, values, null, null)
                } catch (err: Throwable) {
                    runCatching { resolver.delete(uri, null, null) }
                    throw err
                }
                "已保存到系统相册 Pictures/Astmora/$fileName"
            } else {
                val baseDir = context.getExternalFilesDir(Environment.DIRECTORY_PICTURES) ?: context.filesDir
                val dir = File(baseDir, "Astmora").apply { mkdirs() }
                val outFile = File(dir, fileName)
                FileOutputStream(outFile).use { out ->
                    if (!bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)) {
                        error("PNG 编码失败")
                    }
                }
                "已保存到 ${outFile.absolutePath}"
            }
        } finally {
            bitmap.recycle()
        }
    }
}

/**
 * Decodes a QR code from a gallery image [Uri] offline using ZXing.
 */
internal suspend fun decodeQrFromImageUri(context: Context, uri: Uri): Result<String> =
    withContext(Dispatchers.IO) {
        runCatching {
            val rawBitmap = context.contentResolver.openInputStream(uri)?.use { stream ->
                BitmapFactory.decodeStream(stream)
            } ?: error("无法读取所选图片")
            try {
                // Downscale huge photos to avoid OOM while preserving QR readability.
                val maxDim = 1600
                val bitmap = if (rawBitmap.width > maxDim || rawBitmap.height > maxDim) {
                    val scale = maxDim.toFloat() / maxOf(rawBitmap.width, rawBitmap.height).toFloat()
                    Bitmap.createScaledBitmap(
                        rawBitmap,
                        (rawBitmap.width * scale).toInt().coerceAtLeast(1),
                        (rawBitmap.height * scale).toInt().coerceAtLeast(1),
                        true,
                    )
                } else {
                    rawBitmap
                }
                val w = bitmap.width
                val h = bitmap.height
                val pixels = IntArray(w * h)
                bitmap.getPixels(pixels, 0, w, 0, 0, w, h)
                val source = RGBLuminanceSource(w, h, pixels)
                val binary = BinaryBitmap(HybridBinarizer(source))
                val hints = mapOf(
                    DecodeHintType.TRY_HARDER to true,
                    DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
                    DecodeHintType.CHARACTER_SET to "UTF-8",
                )
                val result = MultiFormatReader().decode(binary, hints)
                val text = result.text?.trim().orEmpty()
                if (text.isBlank()) error("图片中未识别到二维码内容")
                text
            } finally {
                rawBitmap.recycle()
            }
        }
    }

/**
 * Launches the offline ZXing camera QR scanner, automatically requesting CAMERA permission if needed.
 */
@Composable
internal fun rememberQrScanner(
    prompt: String = "将 Astmora 二维码放入框内即可自动识别",
    onScanned: (String) -> Unit,
): () -> Unit {
    val context = LocalContext.current
    val scanLauncher = rememberLauncherForActivityResult(ScanContract()) { result ->
        val raw = result.contents?.trim().orEmpty()
        if (raw.isNotEmpty()) {
            onScanned(raw)
        }
    }

    fun startScan() {
        val opts = ScanOptions().apply {
            setDesiredBarcodeFormats(ScanOptions.QR_CODE)
            setPrompt(prompt)
            setBeepEnabled(false)
            setOrientationLocked(false)
            setBarcodeImageEnabled(false)
        }
        scanLauncher.launch(opts)
    }

    val permLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            startScan()
        } else {
            Toast.makeText(context, "需要相机权限才能扫码", Toast.LENGTH_SHORT).show()
        }
    }

    return {
        val hasPerm = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.CAMERA,
        ) == PackageManager.PERMISSION_GRANTED
        if (hasPerm) {
            startScan()
        } else {
            permLauncher.launch(Manifest.permission.CAMERA)
        }
    }
}

/**
 * Picks an image from the device gallery and decodes a QR code from it offline.
 */
@Composable
internal fun rememberAlbumQrPicker(
    onScanned: (String) -> Unit,
): () -> Unit {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.GetContent()) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            decodeQrFromImageUri(context, uri).fold(
                onSuccess = { text -> onScanned(text) },
                onFailure = { err ->
                    Toast.makeText(
                        context,
                        err.message ?: "未在图片中识别到二维码",
                        Toast.LENGTH_SHORT,
                    ).show()
                },
            )
        }
    }
    return { picker.launch("image/*") }
}
