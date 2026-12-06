package ai.astmora.workbench

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.Image
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.util.DisplayMetrics
import android.view.Display
import java.io.ByteArrayOutputStream
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean

/**
 * One consented MediaProjection frame, written as a JPEG under cache/chat-screenshots.
 * The foreground service exists only for that frame and stops itself.
 */
class ChatScreenCaptureService : Service() {
    private val main = Handler(Looper.getMainLooper())
    private val finished = AtomicBoolean(false)
    private val accepted = AtomicBoolean(false)
    private val started = AtomicBoolean(false)
    private var projection: MediaProjection? = null
    private var reader: ImageReader? = null
    private var display: VirtualDisplay? = null
    private var thread: HandlerThread? = null
    private val timeout = Runnable {
        if (!accepted.get()) complete(ChatScreenCapture.Outcome.Failed("没有截到画面"))
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        try {
            promote()
        } catch (error: Exception) {
            complete(ChatScreenCapture.Outcome.Failed("没有截到画面"))
            return START_NOT_STICKY
        }
        if (!started.compareAndSet(false, true)) return START_NOT_STICKY
        val code = intent?.getIntExtra(ChatScreenCapture.EXTRA_RESULT_CODE, Activity.RESULT_CANCELED)
            ?: Activity.RESULT_CANCELED
        val data = readResult(intent)
        if (code != Activity.RESULT_OK || data == null) {
            complete(ChatScreenCapture.Outcome.Failed("没有截到画面"))
            return START_NOT_STICKY
        }
        try {
            begin(code, data)
        } catch (error: Exception) {
            val message = error.message?.takeIf { it.isNotBlank() } ?: "没有截到画面"
            complete(ChatScreenCapture.Outcome.Failed(message))
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        if (!finished.get()) complete(ChatScreenCapture.Outcome.Failed("没有截到画面"))
        super.onDestroy()
    }

    private fun promote() {
        val notification = notification()
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(
                NOTIFICATION_ID,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
            )
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    private fun begin(resultCode: Int, data: Intent) {
        val manager = getSystemService(MediaProjectionManager::class.java)
            ?: error("没有截到画面")
        val projection = manager.getMediaProjection(resultCode, data) ?: error("没有截到画面")
        this.projection = projection
        projection.registerCallback(object : MediaProjection.Callback() {
            override fun onStop() {
                if (!accepted.get()) complete(ChatScreenCapture.Outcome.Failed("没有截到画面"))
            }
        }, main)
        val (width, height, density) = captureSize()
        if (width < 2 || height < 2) error("没有截到画面")
        val reader = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, 2)
        this.reader = reader
        val worker = HandlerThread("astmora-screenshot")
        worker.start()
        thread = worker
        val handler = Handler(worker.looper)
        reader.setOnImageAvailableListener({ imageReader ->
            val image = try {
                imageReader.acquireLatestImage()
            } catch (error: Exception) {
                null
            } ?: return@setOnImageAvailableListener
            if (finished.get() || !accepted.compareAndSet(false, true)) {
                image.close()
                return@setOnImageAvailableListener
            }
            main.removeCallbacks(timeout)
            try {
                val bitmap = bitmapFromImage(image)
                image.close()
                val file = writeJpeg(bitmap)
                bitmap.recycle()
                complete(ChatScreenCapture.Outcome.Ready(file))
            } catch (error: Exception) {
                try {
                    image.close()
                } catch (ignored: Exception) {
                }
                val message = error.message?.takeIf { it.isNotBlank() } ?: "没有截到画面"
                complete(ChatScreenCapture.Outcome.Failed(message))
            }
        }, handler)
        display = projection.createVirtualDisplay(
            "astmora-chat-shot",
            width,
            height,
            density,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
            reader.surface,
            null,
            main,
        )
        main.postDelayed(timeout, TIMEOUT_MS)
    }

    private fun captureSize(): Triple<Int, Int, Int> {
        val metrics = DisplayMetrics()
        val display = (getSystemService(Context.DISPLAY_SERVICE) as DisplayManager)
            .getDisplay(Display.DEFAULT_DISPLAY)
        if (display != null) {
            @Suppress("DEPRECATION")
            display.getRealMetrics(metrics)
        }
        val fallback = resources.displayMetrics
        val width = metrics.widthPixels.takeIf { it > 1 } ?: fallback.widthPixels
        val height = metrics.heightPixels.takeIf { it > 1 } ?: fallback.heightPixels
        val density = metrics.densityDpi.takeIf { it > 0 } ?: fallback.densityDpi
        return Triple(width, height, density)
    }

    private fun bitmapFromImage(image: Image): Bitmap {
        val width = image.width
        val height = image.height
        if (width <= 0 || height <= 0) error("没有截到画面")
        val plane = image.planes.firstOrNull() ?: error("没有截到画面")
        val buffer = plane.buffer
        val pixelStride = plane.pixelStride
        val rowStride = plane.rowStride
        if (pixelStride < 3 || rowStride <= 0) error("没有截到画面")
        buffer.limit(buffer.capacity())
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val row = ByteArray(rowStride)
        val pixels = IntArray(width)
        for (y in 0 until height) {
            val start = y * rowStride
            if (start >= buffer.capacity()) break
            buffer.position(start)
            val read = minOf(rowStride, buffer.remaining())
            if (read <= 0) break
            buffer.get(row, 0, read)
            var offset = 0
            for (x in 0 until width) {
                pixels[x] = if (offset + 2 >= read) {
                    0
                } else {
                    val red = row[offset].toInt() and 0xff
                    val green = row[offset + 1].toInt() and 0xff
                    val blue = row[offset + 2].toInt() and 0xff
                    val alpha = if (offset + 3 < read) row[offset + 3].toInt() and 0xff else 0xff
                    (alpha shl 24) or (red shl 16) or (green shl 8) or blue
                }
                offset += pixelStride
            }
            bitmap.setPixels(pixels, 0, width, 0, y, width, 1)
        }
        return bitmap
    }

    private fun writeJpeg(bitmap: Bitmap): File {
        val first = compress(bitmap, 90)
        val bytes = if (first.size <= MAX_IMAGE_BYTES) {
            first
        } else {
            val second = compress(bitmap, 50)
            if (second.size > MAX_IMAGE_BYTES) error("图片超过 8 MB")
            second
        }
        val directory = File(cacheDir, "chat-screenshots")
        if (!directory.isDirectory && !directory.mkdirs()) error("没有截到画面")
        val stamp = SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(Date())
        var file = File(directory, "截图-$stamp.jpg")
        if (file.exists()) file = File(directory, "截图-$stamp-${System.currentTimeMillis()}.jpg")
        file.writeBytes(bytes)
        if (!file.isFile || file.length() <= 0L) error("没有截到画面")
        return file
    }

    private fun compress(bitmap: Bitmap, quality: Int): ByteArray {
        val output = ByteArrayOutputStream()
        if (!bitmap.compress(Bitmap.CompressFormat.JPEG, quality, output)) error("没有截到画面")
        return output.toByteArray()
    }

    private fun complete(outcome: ChatScreenCapture.Outcome) {
        if (!finished.compareAndSet(false, true)) return
        val finish = Runnable {
            main.removeCallbacks(timeout)
            releaseQuietly()
            ChatScreenCapture.deliver(outcome)
            try {
                stopForeground(STOP_FOREGROUND_REMOVE)
            } catch (ignored: Exception) {
            }
            stopSelf()
        }
        if (Looper.myLooper() == Looper.getMainLooper()) finish.run() else main.post(finish)
    }

    private fun releaseQuietly() {
        try {
            display?.release()
        } catch (ignored: Exception) {
        }
        display = null
        try {
            reader?.close()
        } catch (ignored: Exception) {
        }
        reader = null
        try {
            projection?.stop()
        } catch (ignored: Exception) {
        }
        projection = null
        try {
            thread?.quitSafely()
        } catch (ignored: Exception) {
        }
        thread = null
    }

    private fun notification(): Notification {
        if (Build.VERSION.SDK_INT >= 26) {
            val manager = getSystemService(NotificationManager::class.java)
            if (manager.getNotificationChannel(CHANNEL_ID) == null) {
                val channel = NotificationChannel(CHANNEL_ID, "截图", NotificationManager.IMPORTANCE_LOW)
                channel.setShowBadge(false)
                manager.createNotificationChannel(channel)
            }
        }
        val builder = if (Build.VERSION.SDK_INT >= 26) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        return builder
            .setSmallIcon(R.drawable.ic_stat_astmora)
            .setContentTitle("正在截图")
            .setOngoing(true)
            .build()
    }

    private fun readResult(intent: Intent?): Intent? {
        if (intent == null) return null
        return if (Build.VERSION.SDK_INT >= 33) {
            intent.getParcelableExtra(ChatScreenCapture.EXTRA_RESULT_DATA, Intent::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent.getParcelableExtra(ChatScreenCapture.EXTRA_RESULT_DATA)
        }
    }

    companion object {
        private const val CHANNEL_ID = "astmora-chat-screenshot"
        private const val NOTIFICATION_ID = 41027
        private const val TIMEOUT_MS = 4_000L
        private const val MAX_IMAGE_BYTES = 8 * 1024 * 1024
    }
}

object ChatScreenCapture {
    const val EXTRA_RESULT_CODE = "astmora.screenshot.result_code"
    const val EXTRA_RESULT_DATA = "astmora.screenshot.result_data"

    sealed class Outcome {
        class Ready(val file: File) : Outcome()
        class Failed(val message: String) : Outcome()
    }

    private val gate = Any()
    private var callback: ((Outcome) -> Unit)? = null
    private var running = false

    @Volatile
    var busy: Boolean = false
        private set

    fun arm(onResult: (Outcome) -> Unit): Boolean {
        synchronized(gate) {
            if (busy) return false
            busy = true
            running = false
            callback = onResult
            return true
        }
    }

    fun cancel() {
        synchronized(gate) {
            if (running) return
            busy = false
            callback = null
        }
    }

    fun start(context: Context, resultCode: Int, data: Intent): Boolean {
        synchronized(gate) {
            if (!busy || running || callback == null) return false
            running = true
        }
        val intent = Intent(context, ChatScreenCaptureService::class.java).apply {
            putExtra(EXTRA_RESULT_CODE, resultCode)
            putExtra(EXTRA_RESULT_DATA, data)
        }
        return try {
            if (Build.VERSION.SDK_INT >= 26) {
                context.startForegroundService(intent)
            } else {
                context.startService(intent)
            }
            true
        } catch (error: Exception) {
            deliver(Outcome.Failed("没有截到画面"))
            false
        }
    }

    fun deliver(outcome: Outcome) {
        val current = synchronized(gate) {
            val value = callback
            callback = null
            busy = false
            running = false
            value
        }
        if (current == null) return
        if (Looper.myLooper() == Looper.getMainLooper()) current(outcome)
        else Handler(Looper.getMainLooper()).post { current(outcome) }
    }
}
