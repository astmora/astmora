package ai.astmora.workbench.launcher

import android.content.Context
import android.graphics.Color
import android.graphics.PixelFormat
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.WindowManager
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import ai.astmora.workbench.AstmoraRobotProfileStore
import ai.astmora.workbench.R

/**
 * System-wide Top Dynamic Execution Capsule (inspired by Honor YOYO / iOS Dynamic Island / Super XiaoAi).
 * Floats cleanly right below the status bar across all apps while OnDevicePhoneAgent operates the phone,
 * without intercepting touches outside the pill.
 */
internal object PhoneAgentCapsuleOverlay {
    private val mainHandler = Handler(Looper.getMainLooper())
    private var windowManager: WindowManager? = null
    private var rootView: LinearLayout? = null
    private var dotView: View? = null
    private var titleView: TextView? = null
    private var detailView: TextView? = null
    private var foregroundButton: TextView? = null
    private var stopButton: TextView? = null
    private var confirmRow: LinearLayout? = null
    private var rejectButton: TextView? = null
    private var approveButton: TextView? = null
    private var autoHideRunnable: Runnable? = null

    fun canDraw(context: Context): Boolean = runCatching {
        Settings.canDrawOverlays(context.applicationContext)
    }.getOrDefault(false)

    fun showRunning(
        context: Context,
        stepTitle: String,
        detail: String,
        accentHex: Int = 0xFF22D3EE.toInt(),
        onBringToFront: (() -> Unit)? = null,
        onStop: () -> Unit,
    ) {
        val appCtx = context.applicationContext
        if (!canDraw(appCtx)) return
        mainHandler.post {
            cancelAutoHide()
            ensureAttached(appCtx)
            dotView?.background = circleDrawable(accentHex)
            titleView?.text = stepTitle
            detailView?.text = detail
            detailView?.visibility = if (detail.isNotBlank()) View.VISIBLE else View.GONE
            if (onBringToFront != null) {
                foregroundButton?.visibility = View.VISIBLE
                foregroundButton?.setOnClickListener { onBringToFront() }
            } else {
                foregroundButton?.visibility = View.GONE
                foregroundButton?.setOnClickListener(null)
            }
            stopButton?.visibility = View.VISIBLE
            stopButton?.setOnClickListener { onStop() }
            confirmRow?.visibility = View.GONE
        }
    }

    fun showConfirm(
        context: Context,
        summary: String,
        onDecision: (Boolean) -> Unit,
    ) {
        val appCtx = context.applicationContext
        if (!canDraw(appCtx)) return
        mainHandler.post {
            cancelAutoHide()
            ensureAttached(appCtx)
            dotView?.background = circleDrawable(0xFFF59E0B.toInt())
            titleView?.text = "需要你确认"
            detailView?.text = summary
            detailView?.visibility = View.VISIBLE
            foregroundButton?.visibility = View.GONE
            stopButton?.visibility = View.GONE
            confirmRow?.visibility = View.VISIBLE
            rejectButton?.setOnClickListener { onDecision(false) }
            approveButton?.setOnClickListener { onDecision(true) }
        }
    }

    fun showFinished(
        context: Context,
        ok: Boolean,
        message: String,
        autoHideMs: Long = 3200L,
        onBringToFront: (() -> Unit)? = null,
    ) {
        val appCtx = context.applicationContext
        if (!canDraw(appCtx)) return
        mainHandler.post {
            cancelAutoHide()
            ensureAttached(appCtx)
            dotView?.background = circleDrawable(if (ok) 0xFF10B981.toInt() else 0xFFEF4444.toInt())
            titleView?.text = if (ok) "Astmora 已完成" else "Astmora 已停止"
            detailView?.text = message
            detailView?.visibility = if (message.isNotBlank()) View.VISIBLE else View.GONE
            if (onBringToFront != null) {
                foregroundButton?.visibility = View.VISIBLE
                foregroundButton?.setOnClickListener {
                    onBringToFront()
                    dismissInternal()
                }
            } else {
                foregroundButton?.visibility = View.GONE
                foregroundButton?.setOnClickListener(null)
            }
            stopButton?.visibility = View.GONE
            confirmRow?.visibility = View.GONE
            val hide = Runnable { dismissInternal() }
            autoHideRunnable = hide
            mainHandler.postDelayed(hide, if (onBringToFront != null) maxOf(autoHideMs, 8000L) else autoHideMs)
        }
    }

    fun dismiss() {
        mainHandler.post {
            cancelAutoHide()
            dismissInternal()
        }
    }

    private fun cancelAutoHide() {
        autoHideRunnable?.let { mainHandler.removeCallbacks(it) }
        autoHideRunnable = null
    }

    private fun dismissInternal() {
        val view = rootView
        val wm = windowManager
        if (view != null && wm != null) {
            runCatching { wm.removeViewImmediate(view) }
        }
        rootView = null
        dotView = null
        titleView = null
        detailView = null
        foregroundButton = null
        stopButton = null
        confirmRow = null
        rejectButton = null
        approveButton = null
    }

    private fun ensureAttached(ctx: Context) {
        if (rootView != null) return
        val wm = ctx.getSystemService(Context.WINDOW_SERVICE) as? WindowManager ?: return
        windowManager = wm

        fun dp(v: Int): Int = TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            v.toFloat(),
            ctx.resources.displayMetrics,
        ).toInt()

        val container = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            background = GradientDrawable().apply {
                shape = GradientDrawable.RECTANGLE
                cornerRadius = dp(22).toFloat()
                setColor(0xEB0B1118.toInt())
                setStroke(dp(1), 0x42FFFFFF)
            }
            setPadding(dp(14), dp(9), dp(12), dp(9))
            elevation = dp(10).toFloat()
        }

        val topRow = LinearLayout(ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }

        val robotBadge = ImageView(ctx).apply {
            val isGirl = AstmoraRobotProfileStore.current.isGirl
            setImageResource(if (isGirl) R.drawable.astmora_girl_living_robot else R.drawable.astmora_living_robot)
            scaleType = ImageView.ScaleType.FIT_CENTER
            layoutParams = LinearLayout.LayoutParams(dp(26), dp(32)).apply {
                marginEnd = dp(8)
            }
        }

        val dot = View(ctx).apply {
            background = circleDrawable(0xFF22D3EE.toInt())
            layoutParams = LinearLayout.LayoutParams(dp(6), dp(6)).apply {
                marginEnd = dp(7)
            }
        }

        val textCol = LinearLayout(ctx).apply {
            orientation = LinearLayout.VERTICAL
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = dp(10)
            }
        }

        val title = TextView(ctx).apply {
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f)
            typeface = Typeface.DEFAULT_BOLD
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        }

        val detail = TextView(ctx).apply {
            setTextColor(0xD8CBD5E1.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
            maxLines = 2
            ellipsize = TextUtils.TruncateAt.END
        }

        val fgBtn = TextView(ctx).apply {
            text = "切到前台"
            setTextColor(0xFFCFFAFE.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
            typeface = Typeface.DEFAULT_BOLD
            visibility = View.GONE
            background = GradientDrawable().apply {
                cornerRadius = dp(12).toFloat()
                setColor(0x3D06B6D4)
                setStroke(dp(1), 0x8822D3EE.toInt())
            }
            setPadding(dp(9), dp(4), dp(9), dp(4))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = dp(6) }
        }

        val stop = TextView(ctx).apply {
            text = "停止"
            setTextColor(0xFFFECACA.toInt())
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f)
            typeface = Typeface.DEFAULT_BOLD
            background = GradientDrawable().apply {
                cornerRadius = dp(12).toFloat()
                setColor(0x44EF4444)
                setStroke(dp(1), 0x88F87171.toInt())
            }
            setPadding(dp(10), dp(4), dp(10), dp(4))
        }

        textCol.addView(title)
        textCol.addView(detail)
        topRow.addView(robotBadge)
        topRow.addView(dot)
        topRow.addView(textCol)
        topRow.addView(fgBtn)
        topRow.addView(stop)
        container.addView(topRow)

        val confirmBar = LinearLayout(ctx).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END
            visibility = View.GONE
            setPadding(0, dp(8), 0, 0)
        }
        val reject = TextView(ctx).apply {
            text = "拒绝"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            gravity = Gravity.CENTER
            background = GradientDrawable().apply {
                cornerRadius = dp(12).toFloat()
                setColor(0x28FFFFFF)
            }
            setPadding(dp(16), dp(6), dp(16), dp(6))
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = dp(8) }
        }
        val approve = TextView(ctx).apply {
            text = "允许继续"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
            typeface = Typeface.DEFAULT_BOLD
            gravity = Gravity.CENTER
            background = GradientDrawable().apply {
                cornerRadius = dp(12).toFloat()
                setColor(0xFFD97706.toInt())
            }
            setPadding(dp(16), dp(6), dp(16), dp(6))
        }
        confirmBar.addView(reject)
        confirmBar.addView(approve)
        container.addView(confirmBar)

        val statusBarHeight = runCatching {
            val resId = ctx.resources.getIdentifier("status_bar_height", "dimen", "android")
            if (resId > 0) ctx.resources.getDimensionPixelSize(resId) else dp(32)
        }.getOrDefault(dp(32))

        val overlayType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
        } else {
            @Suppress("DEPRECATION")
            WindowManager.LayoutParams.TYPE_PHONE
        }

        val maxWidthPx = (ctx.resources.displayMetrics.widthPixels * 0.90f).toInt().coerceAtMost(dp(360))
        val lp = WindowManager.LayoutParams(
            maxWidthPx,
            WindowManager.LayoutParams.WRAP_CONTENT,
            overlayType,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.CENTER_HORIZONTAL
            y = statusBarHeight + dp(8)
        }

        val added = runCatching {
            wm.addView(container, lp)
            true
        }.getOrDefault(false)
        if (!added) return

        rootView = container
        dotView = dot
        titleView = title
        detailView = detail
        foregroundButton = fgBtn
        stopButton = stop
        confirmRow = confirmBar
        rejectButton = reject
        approveButton = approve
    }

    private fun circleDrawable(color: Int): GradientDrawable = GradientDrawable().apply {
        shape = GradientDrawable.OVAL
        setColor(color)
    }
}
