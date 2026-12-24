package ai.astmora.workbench

import android.Manifest
import android.app.Activity
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.util.Log
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat

/**
 * 透明一次性权限桥接页：
 * - `mode = "projection"`：弹出系统 MediaProjection 授权弹窗，授权后立即启动 [ControlMediaProjectionService]；
 *   若尚未授予 `RECORD_AUDIO`，顺带请求音频捕获权限以支持电脑端同步播放手机声音（不阻塞视频启动）。
 * - `mode = "audio"`：单独请求 `RECORD_AUDIO` 权限，授权后自动为当前活跃投屏流开启内部音频捕获。
 */
class ControlProjectionPermissionActivity : ComponentActivity() {

    companion object {
        private const val TAG = "AstmoraControlMPPerm"
        private const val PROMPT_CHANNEL_ID = "astmora_control_projection_prompt"
        private const val PROMPT_NOTIF_ID = 4396
        private const val AUDIO_PROMPT_NOTIF_ID = 4397
        private const val EXTRA_MODE = "mode"
        private const val MODE_PROJECTION = "projection"
        private const val MODE_AUDIO = "audio"

        @JvmStatic
        fun requestFromRemote(context: Context): Boolean {
            val appCtx = context.applicationContext
            if (ControlMediaProjectionService.isReady()) {
                return true
            }
            val intent = Intent(appCtx, ControlProjectionPermissionActivity::class.java).apply {
                putExtra(EXTRA_MODE, MODE_PROJECTION)
                addFlags(
                    Intent.FLAG_ACTIVITY_NEW_TASK
                        or Intent.FLAG_ACTIVITY_SINGLE_TOP
                        or Intent.FLAG_ACTIVITY_EXCLUDE_FROM_RECENTS,
                )
            }
            postPromptNotification(
                appCtx,
                PROMPT_NOTIF_ID,
                "请求开启流畅远控投屏 (H.264)",
                "点击此处并同意屏幕投屏授权，电脑端将自动切至 60fps 流畅画面",
                intent,
            )
            return runCatching {
                appCtx.startActivity(intent)
                true
            }.onFailure { err ->
                Log.w(TAG, "Direct background launch deferred to notification: ${err.message}")
            }.getOrDefault(false)
        }

        @JvmStatic
        fun requestAudioPermission(context: Context): Boolean {
            val appCtx = context.applicationContext
            if (ContextCompat.checkSelfPermission(appCtx, Manifest.permission.RECORD_AUDIO)
                == PackageManager.PERMISSION_GRANTED
            ) {
                ControlMediaProjectionService.onAudioPermissionGranted()
                return true
            }
            val intent = Intent(appCtx, ControlProjectionPermissionActivity::class.java).apply {
                putExtra(EXTRA_MODE, MODE_AUDIO)
                addFlags(
                    Intent.FLAG_ACTIVITY_NEW_TASK
                        or Intent.FLAG_ACTIVITY_SINGLE_TOP
                        or Intent.FLAG_ACTIVITY_EXCLUDE_FROM_RECENTS,
                )
            }
            postPromptNotification(
                appCtx,
                AUDIO_PROMPT_NOTIF_ID,
                "请求开启远控音频同步",
                "点击此处并允许录音权限，即可将手机媒体声音同步传输到电脑端",
                intent,
            )
            return runCatching {
                appCtx.startActivity(intent)
                true
            }.onFailure { err ->
                Log.w(TAG, "Direct audio permission launch deferred to notification: ${err.message}")
            }.getOrDefault(false)
        }

        @JvmStatic
        fun cancelPromptNotification(context: Context) {
            runCatching {
                val nm = context.getSystemService(NotificationManager::class.java)
                nm?.cancel(PROMPT_NOTIF_ID)
                nm?.cancel(AUDIO_PROMPT_NOTIF_ID)
            }
        }

        private fun postPromptNotification(
            context: Context,
            notifId: Int,
            title: String,
            text: String,
            activityIntent: Intent,
        ) {
            runCatching {
                val nm = context.getSystemService(NotificationManager::class.java) ?: return
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    if (nm.getNotificationChannel(PROMPT_CHANNEL_ID) == null) {
                        nm.createNotificationChannel(
                            NotificationChannel(
                                PROMPT_CHANNEL_ID,
                                "远程投屏授权提醒",
                                NotificationManager.IMPORTANCE_HIGH,
                            ),
                        )
                    }
                }
                val pi = PendingIntent.getActivity(
                    context,
                    notifId,
                    activityIntent,
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                )
                val notif = NotificationCompat.Builder(context, PROMPT_CHANNEL_ID)
                    .setSmallIcon(R.drawable.ic_lucide_monitor_smartphone)
                    .setContentTitle(title)
                    .setContentText(text)
                    .setPriority(NotificationCompat.PRIORITY_HIGH)
                    .setCategory(NotificationCompat.CATEGORY_CALL)
                    .setAutoCancel(true)
                    .setContentIntent(pi)
                    .build()
                nm.notify(notifId, notif)
            }
        }
    }

    private var launched = false

    private val audioPermLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        cancelPromptNotification(applicationContext)
        if (granted) {
            ControlMediaProjectionService.onAudioPermissionGranted()
            Toast.makeText(applicationContext, "已开启远控音频捕获权限", Toast.LENGTH_SHORT).show()
        } else {
            ControlMediaProjectionService.onAudioPermissionDenied()
        }
        finishQuietly()
    }

    private val projectionLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        cancelPromptNotification(applicationContext)
        val data = result.data
        if (result.resultCode == Activity.RESULT_OK && data != null) {
            ControlMediaProjectionService.startWithConsent(applicationContext, result.resultCode, data)
            val needAudioPerm = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
                ContextCompat.checkSelfPermission(
                    applicationContext,
                    Manifest.permission.RECORD_AUDIO,
                ) != PackageManager.PERMISSION_GRANTED
            if (needAudioPerm) {
                runCatching {
                    audioPermLauncher.launch(Manifest.permission.RECORD_AUDIO)
                    return@registerForActivityResult
                }
            }
        } else {
            ControlMediaProjectionService.recordUserCancelled()
            Toast.makeText(applicationContext, "已取消屏幕投屏授权", Toast.LENGTH_SHORT).show()
        }
        finishQuietly()
    }

    private fun finishQuietly() {
        finish()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            overrideActivityTransition(OVERRIDE_TRANSITION_CLOSE, 0, 0)
        } else {
            @Suppress("DEPRECATION")
            overridePendingTransition(0, 0)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        handleIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        launched = false
        handleIntent(intent)
    }

    private fun handleIntent(intent: Intent?) {
        cancelPromptNotification(applicationContext)
        val mode = intent?.getStringExtra(EXTRA_MODE) ?: MODE_PROJECTION
        if (mode == MODE_AUDIO) {
            if (ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO)
                == PackageManager.PERMISSION_GRANTED
            ) {
                ControlMediaProjectionService.onAudioPermissionGranted()
                finishQuietly()
                return
            }
            if (!launched) {
                launched = true
                runCatching {
                    audioPermLauncher.launch(Manifest.permission.RECORD_AUDIO)
                }.onFailure { err ->
                    Log.w(TAG, "Failed to launch RECORD_AUDIO permission request: ${err.message}")
                    finishQuietly()
                }
            }
            return
        }

        if (ControlMediaProjectionService.isReady()) {
            finishQuietly()
            return
        }
        if (!launched) {
            launched = true
            val mgr = getSystemService(MediaProjectionManager::class.java)
            if (mgr == null) {
                Toast.makeText(applicationContext, "当前设备不支持 MediaProjection 投屏", Toast.LENGTH_SHORT).show()
                finishQuietly()
                return
            }
            runCatching {
                projectionLauncher.launch(ControlMediaProjectionService.createCaptureIntent(mgr))
            }.onFailure { err ->
                Log.w(TAG, "Failed to launch screen capture intent: ${err.message}")
                Toast.makeText(applicationContext, "无法拉起系统投屏授权框", Toast.LENGTH_SHORT).show()
                finishQuietly()
            }
        }
    }
}
