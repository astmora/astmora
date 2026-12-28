package ai.astmora.workbench

import android.annotation.SuppressLint
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.view.ViewGroup
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Toast
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.DrawableRes
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Isolated in-app mini-program runtime container for Astmora Workbench Plugin Apps
 * and Launchpad web apps.
 *
 * The main Astmora Workbench shell (Messages, Contacts, Apps Hub, Workspace, Settings)
 * remains 100% pure Jetpack Compose. This file is the sole authorized container for
 * rendering plugin HTML/ESM/HTTP UIs full-screen inside Astmora with zero browser chrome.
 */
internal data class MiniAppSession(
    val id: String,
    val title: String,
    val subtitle: String = "",
    val launchUrl: String,
    val accentColor: Color,
    @DrawableRes val iconRes: Int,
    val workbenchApp: MobileWorkbenchApp? = null,
)

@SuppressLint("SetJavaScriptEnabled")
@Composable
internal fun WorkbenchAppRunnerOverlay(
    session: MiniAppSession,
    onClose: () -> Unit,
    onAskAgent: (prompt: String) -> Unit,
    onRestartManagedApp: (suspend (appId: String) -> Result<Unit>)? = null,
) {
    val colors = LocalWorkbenchColors.current
    val context = LocalContext.current
    val haptics = rememberWorkbenchHaptics()
    val scope = rememberCoroutineScope()
    val mainHandler = remember { Handler(Looper.getMainLooper()) }

    var pageTitle by remember(session.id) { mutableStateOf(session.title) }
    var progress by remember(session.id) { mutableIntStateOf(12) }
    var initialLoaded by remember(session.id) { mutableStateOf(false) }
    var canGoBack by remember(session.id) { mutableStateOf(false) }
    var loadError by remember(session.id) { mutableStateOf("") }
    var menuOpen by remember { mutableStateOf(false) }
    var restarting by remember { mutableStateOf(false) }
    var webViewRef by remember(session.id) { mutableStateOf<WebView?>(null) }
    var pendingFileCallback by remember { mutableStateOf<ValueCallback<Array<Uri>>?>(null) }

    val fileChooserLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenMultipleDocuments(),
    ) { uris ->
        pendingFileCallback?.onReceiveValue(uris.toTypedArray())
        pendingFileCallback = null
    }

    // Wire loopback SDK chat.send / chat.insertContext straight back into native Astmora Agent Chat
    DisposableEffect(session.id) {
        val listener: (String) -> Unit = { prompt ->
            mainHandler.post {
                onClose()
                onAskAgent(prompt)
            }
        }
        MobileAppHostServer.onChatAction = listener
        onDispose {
            if (MobileAppHostServer.onChatAction === listener) {
                MobileAppHostServer.onChatAction = null
            }
        }
    }

    // Refresh local loopback CSS theme variables whenever theme changes
    LaunchedEffect(colors) {
        withContext(Dispatchers.IO) {
            MobileAppHostServer.updateTheme(colors)
        }
    }

    BackHandler(enabled = true) {
        haptics.tick()
        val wv = webViewRef
        if (menuOpen) {
            menuOpen = false
        } else if (wv != null && wv.canGoBack()) {
            wv.goBack()
        } else {
            onClose()
        }
    }

    DisposableEffect(session.id) {
        onDispose {
            pendingFileCallback?.onReceiveValue(null)
            pendingFileCallback = null
            webViewRef?.let { wv ->
                runCatching {
                    wv.stopLoading()
                    wv.onPause()
                    wv.removeAllViews()
                    wv.destroy()
                }
            }
            webViewRef = null
        }
    }

    val animatedProgress by animateFloatAsState(
        targetValue = (progress / 100f).coerceIn(0f, 1f),
        animationSpec = tween(180),
        label = "mini-app-progress",
    )

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(colors.background)
            .navigationBarsPadding(),
    ) {
        // ── Mini-Program Native Header Bar (Zero Browser URL Chrome) ───────────────
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(colors.background)
                .statusBarsPadding(),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .height(48.dp)
                    .padding(horizontal = 12.dp),
            ) {
                // Back step / exit button
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(34.dp)
                        .clip(CircleShape)
                        .background(colors.muted.copy(alpha = 0.60f))
                        .bouncyClickable(pressedScale = 0.90f) {
                            haptics.tick()
                            val wv = webViewRef
                            if (wv != null && wv.canGoBack()) {
                                wv.goBack()
                            } else {
                                onClose()
                            }
                        },
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_chevron_left),
                        contentDescription = if (canGoBack) "返回上一页" else "返回应用",
                        tint = colors.foreground,
                        modifier = Modifier.size(18.dp),
                    )
                }

                // Miniature jewel app badge + title
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    AppIconBadge(
                        iconRes = session.iconRes,
                        accent = session.accentColor,
                        size = 26.dp,
                        iconSize = 14.dp,
                        cornerRadius = 8.dp,
                        showLiveDot = false,
                    )
                    Text(
                        text = pageTitle.ifBlank { session.title },
                        color = colors.foreground,
                        fontSize = 15.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }

                // Iconic Mini-Program Capsule: [ ···  |  × ]
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .height(32.dp)
                        .clip(RoundedCornerShape(999.dp))
                        .background(colors.muted.copy(alpha = 0.72f))
                        .border(0.75.dp, colors.border.copy(alpha = 0.75f), RoundedCornerShape(999.dp)),
                ) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .width(38.dp)
                            .fillMaxHeight()
                            .bouncyClickable(pressedScale = 0.90f) {
                                haptics.tick()
                                menuOpen = true
                            },
                    ) {
                        Text(
                            text = "···",
                            color = colors.foreground,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Bold,
                        )
                    }
                    Box(
                        modifier = Modifier
                            .width(0.75.dp)
                            .height(15.dp)
                            .background(colors.border.copy(alpha = 0.85f)),
                    )
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .width(38.dp)
                            .fillMaxHeight()
                            .bouncyClickable(pressedScale = 0.90f) {
                                haptics.tick()
                                onClose()
                            },
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_x),
                            contentDescription = "关闭应用",
                            tint = colors.foreground,
                            modifier = Modifier.size(15.dp),
                        )
                    }
                }
            }

            // Hairline divider / live loading bar
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(1.5.dp)
                    .background(colors.border.copy(alpha = 0.45f)),
            ) {
                if (progress in 1..99 && loadError.isBlank()) {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth(animatedProgress)
                            .fillMaxHeight()
                            .background(session.accentColor),
                    )
                }
            }
        }

        // ── Full-Bleed Embedded App Viewport ───────────────────────────────────────
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .weight(1f)
                .background(colors.background),
        ) {
            val bgArgb = colors.background.toArgb()
            AndroidView(
                factory = { ctx ->
                    WebView(ctx).apply {
                        layoutParams = ViewGroup.LayoutParams(
                            ViewGroup.LayoutParams.MATCH_PARENT,
                            ViewGroup.LayoutParams.MATCH_PARENT,
                        )
                        setBackgroundColor(bgArgb)
                        settings.apply {
                            javaScriptEnabled = true
                            domStorageEnabled = true
                            databaseEnabled = true
                            useWideViewPort = true
                            loadWithOverviewMode = true
                            setSupportZoom(true)
                            builtInZoomControls = true
                            displayZoomControls = false
                            mixedContentMode = WebSettings.MIXED_CONTENT_ALWAYS_ALLOW
                            mediaPlaybackRequiresUserGesture = false
                            allowFileAccess = false
                            allowContentAccess = true
                            setSupportMultipleWindows(false)
                        }
                        webChromeClient = object : WebChromeClient() {
                            override fun onProgressChanged(view: WebView?, newProgress: Int) {
                                progress = newProgress
                                if (newProgress >= 75) {
                                    initialLoaded = true
                                }
                            }

                            override fun onReceivedTitle(view: WebView?, title: String?) {
                                val clean = title?.trim().orEmpty()
                                if (clean.isNotBlank() &&
                                    !clean.startsWith("http://", ignoreCase = true) &&
                                    !clean.startsWith("https://", ignoreCase = true) &&
                                    !clean.startsWith("127.0.0.1") &&
                                    session.workbenchApp == null
                                ) {
                                    pageTitle = clean
                                }
                            }

                            override fun onShowFileChooser(
                                webView: WebView?,
                                filePathCallback: ValueCallback<Array<Uri>>?,
                                fileChooserParams: FileChooserParams?,
                            ): Boolean {
                                pendingFileCallback?.onReceiveValue(null)
                                pendingFileCallback = filePathCallback
                                val accept = fileChooserParams?.acceptTypes
                                    ?.filter { it.isNotBlank() }
                                    ?.toTypedArray()
                                    ?.takeIf { it.isNotEmpty() }
                                    ?: arrayOf("*/*")
                                return runCatching {
                                    fileChooserLauncher.launch(accept)
                                    true
                                }.getOrElse {
                                    pendingFileCallback?.onReceiveValue(null)
                                    pendingFileCallback = null
                                    false
                                }
                            }
                        }
                        webViewClient = object : WebViewClient() {
                            override fun onPageStarted(view: WebView?, url: String?, favicon: Bitmap?) {
                                loadError = ""
                                canGoBack = view?.canGoBack() == true
                            }

                            override fun onPageFinished(view: WebView?, url: String?) {
                                progress = 100
                                initialLoaded = true
                                canGoBack = view?.canGoBack() == true
                            }

                            override fun onReceivedError(
                                view: WebView?,
                                request: WebResourceRequest?,
                                error: WebResourceError?,
                            ) {
                                if (request?.isForMainFrame == true) {
                                    initialLoaded = true
                                    loadError = error?.description?.toString().orEmpty()
                                        .ifBlank { "页面加载失败，请检查网络连接" }
                                }
                            }

                            override fun shouldOverrideUrlLoading(
                                view: WebView?,
                                request: WebResourceRequest?,
                            ): Boolean {
                                val uri = request?.url ?: return false
                                val scheme = uri.scheme?.lowercase().orEmpty()
                                if (scheme == "http" || scheme == "https") {
                                    return false
                                }
                                runCatching {
                                    ctx.startActivity(Intent(Intent.ACTION_VIEW, uri))
                                }
                                return true
                            }
                        }
                        webViewRef = this
                        loadUrl(session.launchUrl)
                    }
                },
                update = { wv ->
                    wv.setBackgroundColor(bgArgb)
                },
                modifier = Modifier.fillMaxSize(),
            )

            // Smooth branded splash while initial app bundle loads over Mesh
            androidx.compose.animation.AnimatedVisibility(
                visible = !initialLoaded && loadError.isBlank(),
                enter = fadeIn(tween(100)),
                exit = fadeOut(tween(220)),
                modifier = Modifier.fillMaxSize(),
            ) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .fillMaxSize()
                        .background(colors.background),
                ) {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(14.dp),
                        modifier = Modifier.padding(horizontal = 32.dp),
                    ) {
                        AppIconBadge(
                            iconRes = session.iconRes,
                            accent = session.accentColor,
                            size = 60.dp,
                            iconSize = 28.dp,
                            cornerRadius = 18.dp,
                            showLiveDot = false,
                        )
                        Text(
                            text = session.title,
                            color = colors.foreground,
                            fontSize = 16.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            CircularProgressIndicator(
                                color = session.accentColor,
                                strokeWidth = 2.dp,
                                modifier = Modifier.size(15.dp),
                            )
                            Text(
                                text = "正在启动应用…",
                                color = colors.mutedForeground,
                                fontSize = 13.sp,
                            )
                        }
                    }
                }
            }

            // Friendly error recovery overlay (e.g. LAN-only URL while away from home)
            if (loadError.isNotBlank()) {
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .fillMaxSize()
                        .background(colors.background)
                        .padding(24.dp),
                ) {
                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        AppIconBadge(
                            iconRes = session.iconRes,
                            accent = session.accentColor,
                            size = 54.dp,
                            iconSize = 25.dp,
                            cornerRadius = 16.dp,
                        )
                        Text(
                            text = "暂时无法打开「${session.title}」",
                            color = colors.foreground,
                            fontSize = 16.sp,
                            fontWeight = FontWeight.SemiBold,
                            textAlign = TextAlign.Center,
                        )
                        Text(
                            text = if (session.launchUrl.startsWith("http://192.168.") ||
                                session.launchUrl.startsWith("http://10.") ||
                                session.launchUrl.startsWith("http://172.")
                            ) {
                                "该应用指向局域网直连地址，当前网络无法直接访问（$loadError）"
                            } else {
                                loadError
                            },
                            color = colors.mutedForeground,
                            fontSize = 13.sp,
                            lineHeight = 19.sp,
                            textAlign = TextAlign.Center,
                        )
                        Spacer(modifier = Modifier.height(4.dp))
                        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            TonalPillButton(
                                label = "重试",
                                container = session.accentColor,
                                content = Color.White,
                                onClick = {
                                    haptics.tick()
                                    loadError = ""
                                    initialLoaded = false
                                    progress = 15
                                    webViewRef?.reload()
                                },
                            )
                            TonalPillButton(
                                label = "返回应用",
                                onClick = {
                                    haptics.tick()
                                    onClose()
                                },
                            )
                        }
                    }
                }
            }
        }
    }

    // ── Mini-Program Capsule Bottom Action Sheet ───────────────────────────────────
    if (menuOpen) {
        WorkbenchBottomSheetDialog(
            onDismiss = { menuOpen = false },
            title = session.title,
            subtitle = session.subtitle.ifBlank { session.id },
        ) {
            WorkbenchGroupedSurface(containerColor = colors.card) {
                WorkbenchActionSheetRow(
                    iconRes = R.drawable.ic_lucide_refresh_cw,
                    title = "重新加载页面",
                    subtitle = "刷新当前应用界面与实时数据",
                    onClick = {
                        menuOpen = false
                        loadError = ""
                        progress = 15
                        webViewRef?.reload()
                    },
                )
                WorkbenchInsetDivider(startIndent = 60.dp)
                WorkbenchActionSheetRow(
                    iconRes = R.drawable.ic_lucide_sparkles,
                    title = "让智能体协助操作",
                    subtitle = "返回中枢对话并带入当前应用上下文",
                    onClick = {
                        menuOpen = false
                        onClose()
                        onAskAgent("请结合工作台应用「${session.title}」(${session.id}) 帮我：")
                    },
                )
                if (session.workbenchApp?.hasManagedRuntime == true && onRestartManagedApp != null) {
                    WorkbenchInsetDivider(startIndent = 60.dp)
                    WorkbenchActionSheetRow(
                        iconRes = R.drawable.ic_lucide_zap,
                        title = if (restarting) "正在重启服务…" else "重启后台托管服务",
                        subtitle = "若应用无响应可一键重新拉起后端进程",
                        onClick = {
                            if (restarting) return@WorkbenchActionSheetRow
                            menuOpen = false
                            restarting = true
                            scope.launch {
                                onRestartManagedApp(session.workbenchApp.id).fold(
                                    onSuccess = {
                                        Toast.makeText(context, "服务已重启，正在刷新", Toast.LENGTH_SHORT).show()
                                        loadError = ""
                                        webViewRef?.reload()
                                    },
                                    onFailure = {
                                        Toast.makeText(context, it.message ?: "重启失败", Toast.LENGTH_SHORT).show()
                                    },
                                )
                                restarting = false
                            }
                        },
                    )
                }
                WorkbenchInsetDivider(startIndent = 60.dp)
                WorkbenchActionSheetRow(
                    iconRes = R.drawable.ic_lucide_globe,
                    title = "在系统浏览器中打开",
                    subtitle = "移交外部浏览器独立浏览",
                    onClick = {
                        menuOpen = false
                        val currentUrl = webViewRef?.url?.takeIf { it.isNotBlank() } ?: session.launchUrl
                        MobileAppHostServer.openInCustomTab(context, currentUrl, colors.background)
                    },
                )
            }
        }
    }
}
