package ai.astmora.workbench

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.SurfaceTexture
import android.media.projection.MediaProjectionManager
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Surface
import android.view.TextureView
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.movableContentOf
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private fun findHostActivity(context: Context): Activity? {
    var cur: Context? = context
    while (cur is ContextWrapper) {
        if (cur is Activity) return cur
        cur = cur.baseContext
    }
    return cur as? Activity
}

private val GV_AVATAR_PALETTE = listOf(
    Color(0xFF059669),
    Color(0xFF0284C7),
    Color(0xFF7C3AED),
    Color(0xFFD97706),
    Color(0xFFE11D48),
    Color(0xFF0D9488),
    Color(0xFF4F46E5),
)

private fun gvAvatarColor(seed: String): Color {
    var h = 0
    for (c in seed) h = h * 31 + c.code
    return GV_AVATAR_PALETTE[(h and 0x7fffffff) % GV_AVATAR_PALETTE.size]
}

private fun gvInitial(name: String): String =
    name.trim().firstOrNull()?.uppercase() ?: "友"

private fun gvTransportLabel(transport: String, rttMs: Int?): String = when (transport) {
    "p2p_direct" -> if (rttMs != null) "P2P 直连 ${rttMs}ms" else "P2P 直连"
    "p2p_relay" -> if (rttMs != null) "中继 ${rttMs}ms" else "中继"
    "connecting" -> "连接中…"
    else -> "本机"
}

private fun gvFormatSecs(secs: Int): String {
    val s = secs.coerceAtLeast(0)
    val h = s / 3600
    val m = (s % 3600) / 60
    val r = s % 60
    return if (h > 0) "%02d:%02d:%02d".format(h, m, r) else "%02d:%02d".format(m, r)
}

private data class VoiceAccountCandidate(
    val key: String,
    val accountId: String,
    val displayName: String,
    val online: Boolean,
    val deviceCount: Int,
    val onlineDeviceCount: Int,
    val primaryDeviceName: String,
    val nodeIds: List<String>,
)

private fun buildVoiceAccountCandidates(
    raw: List<GroupMemberItem>,
    selfNodeId: String,
    selfAccountId: String,
    excludeAccountIds: Set<String>,
    excludeNodeIds: Set<String>,
): List<VoiceAccountCandidate> {
    val cleanSelfNode = selfNodeId.trim()
    val inferredSelfAccount = selfAccountId.trim().ifBlank {
        raw.firstOrNull { it.nodeId == cleanSelfNode }?.accountId?.trim().orEmpty()
    }
    val excludedAccounts = excludeAccountIds.map { it.trim() }.filter { it.isNotEmpty() }.toMutableSet()
    if (inferredSelfAccount.isNotEmpty()) excludedAccounts.add(inferredSelfAccount)
    val excludedNodes = excludeNodeIds.map { it.trim() }.filter { it.isNotEmpty() }.toMutableSet()
    if (cleanSelfNode.isNotEmpty()) excludedNodes.add(cleanSelfNode)

    val grouped = linkedMapOf<String, MutableList<GroupMemberItem>>()
    for (m in raw) {
        if (excludedNodes.contains(m.nodeId)) continue
        val aid = m.accountId.trim()
        val handle = m.accountHandle.trim()
        // Skip anonymous/headless device-only accounts (relays, VPN-only nodes, unbound machines)
        if (aid.startsWith("own_") || handle.startsWith("anon_")) continue
        if (aid.isNotEmpty() && excludedAccounts.contains(aid)) continue
        val groupKey = aid.ifBlank { "node:${m.nodeId}" }
        grouped.getOrPut(groupKey) { mutableListOf() }.add(m)
    }

    return grouped.entries.map { (groupKey, list) ->
        val isRealAccount = !groupKey.startsWith("node:")
        val handle = list.firstOrNull { it.accountHandle.isNotBlank() }?.accountHandle?.trim().orEmpty()
        val onlineDevices = list.filter { it.online }
        val primaryDevice = onlineDevices.firstOrNull { it.deviceName.isNotBlank() }?.deviceName?.trim()
            ?: list.firstOrNull { it.deviceName.isNotBlank() }?.deviceName?.trim().orEmpty()
        val displayName = handle.ifBlank {
            primaryDevice.ifBlank {
                if (isRealAccount) groupKey.take(10) else list.first().nodeId.take(10)
            }
        }
        VoiceAccountCandidate(
            key = groupKey,
            accountId = if (isRealAccount) groupKey else "",
            displayName = displayName,
            online = onlineDevices.isNotEmpty(),
            deviceCount = list.size,
            onlineDeviceCount = onlineDevices.size,
            primaryDeviceName = primaryDevice,
            nodeIds = list.map { it.nodeId },
        )
    }.sortedWith(compareByDescending<VoiceAccountCandidate> { it.online }.thenBy { it.displayName.lowercase() })
}

/**
 * WeChat-style account-centric member picker dialog before starting a group voice call or inviting mid-call.
 */
@Composable
fun GroupVoiceMemberPickerDialog(
    groupId: String,
    groupName: String,
    selfNodeId: String,
    title: String,
    confirmLabel: String,
    selfAccountId: String = "",
    excludeAccountIds: Set<String> = emptySet(),
    excludeNodeIds: Set<String> = emptySet(),
    allowEmptyConfirm: Boolean = true,
    onDismiss: () -> Unit,
    onConfirm: (invitedAccountIds: List<String>, invitedNodeIds: List<String>) -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    var members by remember(groupId) { mutableStateOf<List<VoiceAccountCandidate>>(emptyList()) }
    var loading by remember(groupId) { mutableStateOf(true) }
    var selected by remember(groupId) { mutableStateOf<Set<String>>(emptySet()) }

    LaunchedEffect(groupId) {
        loading = true
        val raw = GroupChatApi.listMembers(groupId).getOrDefault(emptyList())
        val candidates = buildVoiceAccountCandidates(
            raw = raw,
            selfNodeId = selfNodeId,
            selfAccountId = selfAccountId,
            excludeAccountIds = excludeAccountIds,
            excludeNodeIds = excludeNodeIds,
        )
        members = candidates
        if (allowEmptyConfirm && candidates.size <= 8) {
            selected = candidates.map { it.key }.toSet()
        }
        loading = false
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = colors.popover,
        titleContentColor = colors.popoverForeground,
        textContentColor = colors.popoverForeground,
        shape = RoundedCornerShape(20.dp),
        title = {
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(title, fontWeight = FontWeight.SemiBold, fontSize = 17.sp, color = colors.popoverForeground)
                Text(
                    text = "$groupName · iroh P2P 加密直连",
                    fontSize = 12.sp,
                    color = colors.mutedForeground,
                )
            }
        },
        text = {
            if (loading) {
                Text("正在加载群成员…", fontSize = 13.sp, color = colors.mutedForeground)
            } else if (members.isEmpty()) {
                Text(
                    text = if (allowEmptyConfirm) {
                        "当前群里暂无其他账号成员（同账号下的设备已自动归为本人），可直接开启语音频道等待加入。"
                    } else {
                        "群内所有其他账号成员均已在通话中。"
                    },
                    fontSize = 13.sp,
                    color = colors.mutedForeground,
                )
            } else {
                LazyColumn(
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(max = 300.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    items(members, key = { it.key }) { m ->
                        val checked = selected.contains(m.key)
                        val subLabel = if (m.online) {
                            if (m.onlineDeviceCount > 1) {
                                "在线 · ${m.onlineDeviceCount} 台设备同时响铃"
                            } else {
                                "在线 · ${m.primaryDeviceName.ifBlank { "1 台设备" }}"
                            }
                        } else {
                            "离线 · ${m.deviceCount} 台设备"
                        }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(12.dp))
                                .background(
                                    if (checked) colors.brand.copy(alpha = 0.14f)
                                    else Color.Transparent,
                                )
                                .border(
                                    width = 1.dp,
                                    color = if (checked) colors.brand.copy(alpha = 0.35f) else Color.Transparent,
                                    shape = RoundedCornerShape(12.dp),
                                )
                                .clickable {
                                    selected = if (checked) selected - m.key else selected + m.key
                                }
                                .padding(horizontal = 10.dp, vertical = 8.dp),
                        ) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(22.dp)
                                    .clip(CircleShape)
                                    .background(if (checked) colors.brand else Color.Transparent)
                                    .border(
                                        1.5.dp,
                                        if (checked) colors.brand else colors.borderAccent,
                                        CircleShape,
                                    ),
                            ) {
                                if (checked) {
                                    Icon(
                                        imageVector = Icons.Filled.Check,
                                        contentDescription = null,
                                        tint = colors.onBrand,
                                        modifier = Modifier.size(14.dp),
                                    )
                                }
                            }
                            Spacer(modifier = Modifier.width(10.dp))
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(34.dp)
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(gvAvatarColor(m.key)),
                            ) {
                                Text(
                                    text = gvInitial(m.displayName),
                                    color = Color.White,
                                    fontWeight = FontWeight.Bold,
                                    fontSize = 14.sp,
                                )
                            }
                            Spacer(modifier = Modifier.width(10.dp))
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = m.displayName,
                                    fontSize = 14.sp,
                                    fontWeight = FontWeight.Medium,
                                    color = colors.popoverForeground,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    text = subLabel,
                                    fontSize = 11.sp,
                                    color = if (m.online) colors.statusOnline else colors.mutedForeground,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(
                enabled = allowEmptyConfirm || selected.isNotEmpty(),
                onClick = {
                    val chosen = members.filter { selected.contains(it.key) }
                    val accountIds = chosen.map { it.accountId }.filter { it.isNotEmpty() }
                    val nodeIds = chosen.flatMap { it.nodeIds }.distinct()
                    onConfirm(accountIds, nodeIds)
                },
            ) {
                Text(
                    text = if (selected.isNotEmpty()) "$confirmLabel (${selected.size})" else confirmLabel,
                    color = colors.brandBright,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text("取消", color = colors.mutedForeground)
            }
        },
    )
}

private data class MovableScreenStageArgs(
    val localSharing: Boolean,
    val remoteShare: GroupScreenShareState?,
    val viewerCount: Int,
    val isFullscreen: Boolean,
    val isLandscape: Boolean,
    val controlsVisible: Boolean,
    val stageModifier: Modifier,
)

/**
 * Full-screen WeChat-style P2P group voice call overlay for Android.
 */
@Composable
fun GroupVoiceCallSheet(
    groupId: String,
    groupName: String,
    selfNodeId: String = "",
    minimized: Boolean = false,
    onMinimize: (() -> Unit)? = null,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()

    var hasMicPermission by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) ==
                PackageManager.PERMISSION_GRANTED,
        )
    }
    val permissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        hasMicPermission = granted
        if (!granted) {
            onDismiss()
        }
    }

    LaunchedEffect(Unit) {
        if (!hasMicPermission) {
            permissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    val client = remember(groupId, hasMicPermission) {
        if (hasMicPermission) GroupVoiceCallClient(context, groupId) else null
    }

    DisposableEffect(client) {
        client?.start()
        onDispose {
            client?.close()
        }
    }

    val uiState by (client?.state ?: remember { kotlinx.coroutines.flow.MutableStateFlow(GroupVoiceUiSnapshot()) })
        .collectAsState()

    LaunchedEffect(uiState.ended) {
        if (uiState.ended) {
            onDismiss()
        }
    }

    var elapsedSecs by remember { mutableIntStateOf(0) }
    LaunchedEffect(uiState.connected) {
        if (!uiState.connected) return@LaunchedEffect
        while (true) {
            delay(1000)
            elapsedSecs += 1
        }
    }

    var invitePickerOpen by remember { mutableStateOf(false) }
    var screenFullscreen by remember { mutableStateOf(false) }
    var screenLandscape by remember { mutableStateOf(false) }
    var fullscreenControlsVisible by remember { mutableStateOf(true) }
    var fullscreenInteractionTick by remember { mutableIntStateOf(0) }
    var showGestureHint by remember { mutableStateOf(false) }

    val hostActivity = remember(context) { findHostActivity(context) }

    LaunchedEffect(screenLandscape, hostActivity) {
        hostActivity?.requestedOrientation = if (screenLandscape) {
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        } else {
            ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
    }

    // Automatically exit fullscreen & landscape when remote screen share ends
    val hasRemoteScreen = uiState.room?.screenShare != null && !uiState.localScreenSharing
    LaunchedEffect(hasRemoteScreen) {
        if (!hasRemoteScreen) {
            screenFullscreen = false
            screenLandscape = false
        }
    }

    // True immersive edge-to-edge system bars in fullscreen watch mode
    val immersiveActive = screenFullscreen && hasRemoteScreen
    LaunchedEffect(immersiveActive, hostActivity) {
        val win = hostActivity?.window ?: return@LaunchedEffect
        val controller = WindowCompat.getInsetsController(win, win.decorView)
        if (immersiveActive) {
            controller.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            controller.hide(WindowInsetsCompat.Type.systemBars())
            showGestureHint = true
        } else {
            controller.show(WindowInsetsCompat.Type.systemBars())
            showGestureHint = false
        }
    }

    // Auto-hide fullscreen gesture hint after 2.8s
    LaunchedEffect(showGestureHint) {
        if (showGestureHint) {
            delay(2800)
            showGestureHint = false
        }
    }

    // Auto-fade fullscreen floating controls after 3.5s of inactivity
    LaunchedEffect(immersiveActive, fullscreenControlsVisible, fullscreenInteractionTick) {
        if (immersiveActive && fullscreenControlsVisible) {
            delay(3500)
            fullscreenControlsVisible = false
        }
    }

    DisposableEffect(hostActivity) {
        onDispose {
            hostActivity?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            hostActivity?.window?.let { win ->
                WindowCompat.getInsetsController(win, win.decorView)
                    .show(WindowInsetsCompat.Type.systemBars())
            }
        }
    }

    val screenShareLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val data = result.data
        if (result.resultCode == Activity.RESULT_OK && data != null) {
            client?.startScreenShare(result.resultCode, data)
        }
    }

    val pulseTransition = rememberInfiniteTransition(label = "gv-speaking")
    val pulseAlpha by pulseTransition.animateFloat(
        initialValue = 0.35f,
        targetValue = 0.95f,
        animationSpec = infiniteRepeatable(
            animation = tween(650, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "gv-pulse-alpha",
    )

    // Keep one live GroupScreenShareStage instance across inline <-> fullscreen transitions
    // so H264SurfaceDecoder + TextureView are never torn down and recreated mid-stream.
    val movableScreenStage = remember(client) {
        movableContentOf<MovableScreenStageArgs> { args ->
            if (client != null) {
                GroupScreenShareStage(
                    client = client,
                    localSharing = args.localSharing,
                    remoteShare = args.remoteShare,
                    viewerCount = args.viewerCount,
                    isFullscreen = args.isFullscreen,
                    isLandscape = args.isLandscape,
                    controlsVisible = args.controlsVisible,
                    onTapStage = {
                        if (args.isFullscreen) {
                            fullscreenControlsVisible = !fullscreenControlsVisible
                            if (fullscreenControlsVisible) {
                                fullscreenInteractionTick += 1
                            }
                        } else if (!args.localSharing) {
                            fullscreenControlsVisible = true
                            fullscreenInteractionTick += 1
                            screenFullscreen = true
                        }
                    },
                    onToggleFullscreen = {
                        if (args.isFullscreen) {
                            screenFullscreen = false
                            screenLandscape = false
                        } else {
                            fullscreenControlsVisible = true
                            fullscreenInteractionTick += 1
                            screenFullscreen = true
                        }
                    },
                    onToggleRotate = {
                        val nextLandscape = !screenLandscape
                        screenLandscape = nextLandscape
                        fullscreenInteractionTick += 1
                        if (!args.isFullscreen && nextLandscape) {
                            fullscreenControlsVisible = true
                            fullscreenInteractionTick += 1
                            screenFullscreen = true
                        }
                    },
                    onStopLocalShare = { client.stopScreenShare(notifyServer = true) },
                    modifier = args.stageModifier,
                )
            }
        }
    }

    if (!minimized) {
    Dialog(
        onDismissRequest = {
            if (screenFullscreen) {
                screenFullscreen = false
                screenLandscape = false
            } else {
                onMinimize?.invoke()
            }
        },
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            decorFitsSystemWindows = false,
            dismissOnBackPress = screenFullscreen || onMinimize != null,
            dismissOnClickOutside = false,
        ),
    ) {
        val bgBrush = Brush.verticalGradient(
            colors = listOf(
                colors.brand.copy(alpha = 0.22f).compositeOver(Color(0xFF060B0A)),
                Color(0xFF0B1413),
                Color(0xFF05080A),
            ),
        )
        val participants = uiState.room?.participants.orEmpty()
        val joinedCount = participants.count { it.status == "joined" }.coerceAtLeast(1)
        val activeShare = uiState.room?.screenShare
        val inFullscreenWatch = screenFullscreen && activeShare != null && !uiState.localScreenSharing && client != null

        BackHandler(enabled = inFullscreenWatch || onMinimize != null) {
            if (inFullscreenWatch) {
                screenFullscreen = false
                screenLandscape = false
            } else {
                haptics.tick()
                onMinimize?.invoke()
            }
        }

        if (inFullscreenWatch) {
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .background(Color.Black),
            ) {
                movableScreenStage(
                    MovableScreenStageArgs(
                        localSharing = false,
                        remoteShare = activeShare,
                        viewerCount = (joinedCount - 1).coerceAtLeast(0),
                        isFullscreen = true,
                        isLandscape = screenLandscape,
                        controlsVisible = fullscreenControlsVisible,
                        stageModifier = Modifier.fillMaxSize(),
                    ),
                )

                // First-entry subtle gesture hint pill
                AnimatedVisibility(
                    visible = showGestureHint,
                    enter = fadeIn(tween(220)),
                    exit = fadeOut(tween(400)),
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .navigationBarsPadding()
                        .padding(bottom = 86.dp),
                ) {
                    Text(
                        text = "双指缩放 · 单指拖动 · 轻触隐藏控制栏",
                        color = Color(0xFFE2E8F0),
                        fontSize = 11.5.sp,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color.Black.copy(alpha = 0.65f))
                            .border(1.dp, Color.White.copy(alpha = 0.14f), RoundedCornerShape(999.dp))
                            .padding(horizontal = 14.dp, vertical = 6.dp),
                    )
                }

                // Animated floating voice controls dock at bottom center in fullscreen mode
                AnimatedVisibility(
                    visible = fullscreenControlsVisible,
                    enter = fadeIn(tween(180)),
                    exit = fadeOut(tween(220)),
                    modifier = Modifier
                        .align(Alignment.BottomCenter)
                        .navigationBarsPadding()
                        .padding(bottom = 16.dp),
                ) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(14.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color(0xFF0A0F14).copy(alpha = 0.82f))
                            .border(1.dp, Color.White.copy(alpha = 0.14f), RoundedCornerShape(999.dp))
                            .padding(horizontal = 16.dp, vertical = 9.dp),
                    ) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(40.dp)
                                .clip(CircleShape)
                                .background(if (uiState.muted) Color.White else Color.White.copy(alpha = 0.14f))
                                .clickable {
                                    client.setMuted(!uiState.muted)
                                    fullscreenInteractionTick += 1
                                },
                        ) {
                            Icon(
                                painter = painterResource(
                                    if (uiState.muted) R.drawable.ic_lucide_mic_off else R.drawable.ic_lucide_mic,
                                ),
                                contentDescription = "静音",
                                tint = if (uiState.muted) Color(0xFF09090B) else Color.White,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(40.dp)
                                .clip(CircleShape)
                                .background(if (uiState.speakerOn) Color.White else Color.White.copy(alpha = 0.14f))
                                .clickable {
                                    client.setSpeakerOn(!uiState.speakerOn)
                                    fullscreenInteractionTick += 1
                                },
                        ) {
                            Icon(
                                painter = painterResource(
                                    if (uiState.speakerOn) R.drawable.ic_lucide_volume_2 else R.drawable.ic_lucide_volume_x,
                                ),
                                contentDescription = "免提",
                                tint = if (uiState.speakerOn) Color(0xFF09090B) else Color.White,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                        Box(
                            modifier = Modifier
                                .width(1.dp)
                                .height(22.dp)
                                .background(Color.White.copy(alpha = 0.14f)),
                        )
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .width(52.dp)
                                .height(40.dp)
                                .clip(RoundedCornerShape(999.dp))
                                .background(Color(0xFFDC2626))
                                .clickable {
                                    screenLandscape = false
                                    screenFullscreen = false
                                    client.close()
                                    onDismiss()
                                },
                        ) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_phone_off),
                                contentDescription = "挂断",
                                tint = Color.White,
                                modifier = Modifier.size(19.dp),
                            )
                        }
                    }
                }
            }
        } else {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .background(bgBrush)
                .statusBarsPadding()
                .navigationBarsPadding()
                .padding(horizontal = 20.dp, vertical = 16.dp),
        ) {
            // Top bar
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = uiState.room?.groupName?.ifBlank { groupName } ?: groupName,
                        color = Color.White,
                        fontSize = 18.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Spacer(modifier = Modifier.height(2.dp))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            text = if (uiState.connecting) "正在连接 P2P…" else gvFormatSecs(elapsedSecs),
                            color = Color(0xFF34D399),
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Text(
                            text = " · ${joinedCount}人通话中",
                            color = Color(0xFF94A3B8),
                            fontSize = 12.sp,
                        )
                        if (uiState.room?.e2eeEnabled == true) {
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(
                                text = "E2EE",
                                color = Color(0xFF34D399),
                                fontSize = 10.sp,
                                fontWeight = FontWeight.Bold,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(4.dp))
                                    .background(Color(0xFF10B981).copy(alpha = 0.16f))
                                    .padding(horizontal = 5.dp, vertical = 1.dp),
                            )
                        }
                    }
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (onMinimize != null) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(Color.White.copy(alpha = 0.10f))
                                .bouncyClickable(pressedScale = 0.94f) {
                                    haptics.tick()
                                    onMinimize()
                                }
                                .padding(horizontal = 11.dp, vertical = 7.dp),
                        ) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Icon(
                                    painter = painterResource(R.drawable.ic_lucide_chevron_down),
                                    contentDescription = "最小化返回群聊",
                                    tint = Color.White,
                                    modifier = Modifier.size(14.dp),
                                )
                                Spacer(modifier = Modifier.width(3.dp))
                                Text("收起", color = Color.White, fontSize = 12.sp)
                            }
                        }
                    }
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color.White.copy(alpha = 0.10f))
                            .bouncyClickable(pressedScale = 0.94f) {
                                haptics.tick()
                                invitePickerOpen = true
                            }
                            .padding(horizontal = 12.dp, vertical = 7.dp),
                    ) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(
                                painter = painterResource(R.drawable.ic_lucide_users),
                                contentDescription = "邀请成员",
                                tint = Color.White,
                                modifier = Modifier.size(14.dp),
                            )
                            Spacer(modifier = Modifier.width(4.dp))
                            Text("拉人", color = Color.White, fontSize = 12.sp)
                        }
                    }
                }
            }

            if (uiState.error.isNotBlank()) {
                Spacer(modifier = Modifier.height(10.dp))
                Text(
                    text = uiState.error,
                    color = Color(0xFFFCA5A5),
                    fontSize = 12.sp,
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(Color(0xFFEF4444).copy(alpha = 0.18f))
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                )
            }

            if (uiState.screenNotice.isNotBlank()) {
                Spacer(modifier = Modifier.height(8.dp))
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(10.dp))
                        .background(Color(0xFFF59E0B).copy(alpha = 0.16f))
                        .border(1.dp, Color(0xFFF59E0B).copy(alpha = 0.30f), RoundedCornerShape(10.dp))
                        .padding(horizontal = 12.dp, vertical = 7.dp),
                ) {
                    Text(
                        text = uiState.screenNotice,
                        color = Color(0xFFFDE68A),
                        fontSize = 12.sp,
                        modifier = Modifier.weight(1f),
                    )
                    Text(
                        text = "知道了",
                        color = Color(0xFFFBBF24),
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .padding(start = 8.dp)
                            .clickable { client?.clearScreenNotice() },
                    )
                }
            }

            val screenStageActive = uiState.localScreenSharing || activeShare != null

            Spacer(modifier = Modifier.height(if (screenStageActive) 12.dp else 22.dp))

            if (screenStageActive && client != null) {
                movableScreenStage(
                    MovableScreenStageArgs(
                        localSharing = uiState.localScreenSharing,
                        remoteShare = activeShare,
                        viewerCount = (joinedCount - 1).coerceAtLeast(0),
                        isFullscreen = false,
                        isLandscape = screenLandscape,
                        controlsVisible = true,
                        stageModifier = Modifier
                            .fillMaxWidth()
                            .weight(1f),
                    ),
                )
                Spacer(modifier = Modifier.height(10.dp))
                // Compact horizontal participant strip while screen sharing is active
                LazyRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    items(participants, key = { it.participantId }) { p ->
                        val isSharer = activeShare?.sharerNodeId == p.nodeId
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier
                                .clip(RoundedCornerShape(12.dp))
                                .background(
                                    if (p.speaking) Color(0xFF10B981).copy(alpha = 0.18f)
                                    else Color.White.copy(alpha = 0.06f),
                                )
                                .border(
                                    width = if (p.speaking || isSharer) 1.5.dp else 1.dp,
                                    color = when {
                                        p.speaking -> Color(0xFF10B981).copy(alpha = pulseAlpha)
                                        isSharer -> Color(0xFF38BDF8).copy(alpha = 0.65f)
                                        else -> Color.White.copy(alpha = 0.10f)
                                    },
                                    shape = RoundedCornerShape(12.dp),
                                )
                                .padding(horizontal = 10.dp, vertical = 7.dp),
                        ) {
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(28.dp)
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(gvAvatarColor(p.nodeId)),
                            ) {
                                Text(
                                    text = gvInitial(p.displayName),
                                    color = Color.White,
                                    fontWeight = FontWeight.Bold,
                                    fontSize = 12.sp,
                                )
                            }
                            Spacer(modifier = Modifier.width(7.dp))
                            Column {
                                Text(
                                    text = if (p.isSelf) "${p.displayName} (我)" else p.displayName,
                                    color = Color.White,
                                    fontSize = 11.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    text = when {
                                        isSharer -> "共享中"
                                        p.status == "ringing" -> "呼叫中…"
                                        p.status == "declined" -> "已拒接"
                                        else -> gvTransportLabel(p.transport, p.rttMs)
                                    },
                                    color = if (isSharer) Color(0xFF38BDF8) else Color(0xFF94A3B8),
                                    fontSize = 10.sp,
                                    maxLines = 1,
                                )
                            }
                        }
                    }
                }
            } else {
                // WeChat-style 3x3 participants grid
                LazyVerticalGrid(
                    columns = GridCells.Fixed(if (participants.size <= 4) 2 else 3),
                    contentPadding = PaddingValues(vertical = 8.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f),
                ) {
                    items(participants, key = { it.participantId }) { p ->
                        val isRinging = p.status == "ringing"
                        val isDeclined = p.status == "declined"
                        val borderColor = when {
                            p.speaking -> Color(0xFF10B981).copy(alpha = pulseAlpha)
                            else -> Color.White.copy(alpha = 0.10f)
                        }
                        Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.Center,
                            modifier = Modifier
                                .clip(RoundedCornerShape(18.dp))
                                .background(
                                    if (p.speaking) Color(0xFF10B981).copy(alpha = 0.14f)
                                    else Color.White.copy(alpha = 0.05f),
                                )
                                .border(if (p.speaking) 2.dp else 1.dp, borderColor, RoundedCornerShape(18.dp))
                                .padding(vertical = 18.dp, horizontal = 8.dp),
                        ) {
                            Box(contentAlignment = Alignment.Center) {
                                Box(
                                    contentAlignment = Alignment.Center,
                                    modifier = Modifier
                                        .size(56.dp)
                                        .clip(RoundedCornerShape(16.dp))
                                        .background(gvAvatarColor(p.nodeId)),
                                ) {
                                    Text(
                                        text = gvInitial(p.displayName),
                                        color = Color.White,
                                        fontWeight = FontWeight.Bold,
                                        fontSize = 22.sp,
                                    )
                                }
                                if (p.muted && !isRinging) {
                                    Box(
                                        contentAlignment = Alignment.Center,
                                        modifier = Modifier
                                            .align(Alignment.BottomEnd)
                                            .size(20.dp)
                                            .clip(CircleShape)
                                            .background(Color(0xFF18181B))
                                            .border(1.dp, Color.White.copy(alpha = 0.2f), CircleShape),
                                    ) {
                                        Icon(
                                            painter = painterResource(R.drawable.ic_lucide_mic_off),
                                            contentDescription = "已静音",
                                            tint = Color(0xFFF87171),
                                            modifier = Modifier.size(11.dp),
                                        )
                                    }
                                }
                            }
                            Spacer(modifier = Modifier.height(10.dp))
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.Center,
                            ) {
                                Text(
                                    text = if (p.isSelf) "${p.displayName} (我)" else p.displayName,
                                    color = if (isDeclined) Color(0xFF64748B) else Color.White,
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    textAlign = TextAlign.Center,
                                )
                                if (!isRinging && !isDeclined && !p.muted) {
                                    Spacer(modifier = Modifier.width(5.dp))
                                    VoiceLevelBars(speaking = p.speaking, level = p.level)
                                }
                            }
                            Spacer(modifier = Modifier.height(4.dp))
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.Center,
                            ) {
                                if (!isRinging && !isDeclined) {
                                    Box(
                                        modifier = Modifier
                                            .size(6.dp)
                                            .clip(CircleShape)
                                            .background(
                                                when (p.transport) {
                                                    "p2p_direct" -> Color(0xFF34D399)
                                                    "p2p_relay" -> Color(0xFF38BDF8)
                                                    else -> Color(0xFF64748B)
                                                },
                                            ),
                                    )
                                    Spacer(modifier = Modifier.width(5.dp))
                                }
                                Text(
                                    text = when {
                                        isRinging -> "正在呼叫…"
                                        isDeclined -> "已拒接"
                                        else -> gvTransportLabel(p.transport, p.rttMs)
                                    },
                                    color = when {
                                        isRinging -> Color(0xFFFBBF24)
                                        isDeclined -> Color(0xFFF87171)
                                        p.transport == "p2p_direct" -> Color(0xFF34D399)
                                        p.transport == "p2p_relay" -> Color(0xFF38BDF8)
                                        else -> Color(0xFF94A3B8)
                                    },
                                    fontSize = 11.sp,
                                    maxLines = 1,
                                )
                            }
                        }
                    }
                }
            }

            // Bottom Commercial Meeting Floating Control Island
            Row(
                horizontalArrangement = Arrangement.SpaceEvenly,
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 12.dp, bottom = 6.dp)
                    .clip(RoundedCornerShape(28.dp))
                    .background(Color.White.copy(alpha = 0.06f))
                    .border(1.dp, Color.White.copy(alpha = 0.10f), RoundedCornerShape(28.dp))
                    .padding(horizontal = 10.dp, vertical = 12.dp),
            ) {
                // Mute toggle
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(52.dp)
                            .clip(CircleShape)
                            .background(if (uiState.muted) Color.White else Color.White.copy(alpha = 0.13f))
                            .clickable { client?.setMuted(!uiState.muted) },
                    ) {
                        Icon(
                            painter = painterResource(
                                if (uiState.muted) R.drawable.ic_lucide_mic_off else R.drawable.ic_lucide_mic,
                            ),
                            contentDescription = "静音",
                            tint = if (uiState.muted) Color(0xFF09090B) else Color.White,
                            modifier = Modifier.size(22.dp),
                        )
                    }
                    Spacer(modifier = Modifier.height(5.dp))
                    Text(
                        text = if (uiState.muted) "已静音" else "麦克风",
                        color = Color(0xFFCBD5E1),
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }

                // Screen share toggle
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(52.dp)
                            .clip(CircleShape)
                            .background(
                                if (uiState.localScreenSharing) Color(0xFF10B981)
                                else Color.White.copy(alpha = 0.13f),
                            )
                            .clickable {
                                if (uiState.localScreenSharing) {
                                    client?.stopScreenShare(notifyServer = true)
                                } else {
                                    val mgr = context.getSystemService(MediaProjectionManager::class.java)
                                    if (mgr != null) {
                                        screenShareLauncher.launch(mgr.createScreenCaptureIntent())
                                    }
                                }
                            },
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_monitor_smartphone),
                            contentDescription = "共享屏幕",
                            tint = if (uiState.localScreenSharing) Color(0xFF052E16) else Color.White,
                            modifier = Modifier.size(22.dp),
                        )
                    }
                    Spacer(modifier = Modifier.height(5.dp))
                    Text(
                        text = if (uiState.localScreenSharing) "停止共享" else "共享屏幕",
                        color = if (uiState.localScreenSharing) Color(0xFF34D399) else Color(0xFFCBD5E1),
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }

                // Speaker toggle
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .size(52.dp)
                            .clip(CircleShape)
                            .background(if (uiState.speakerOn) Color.White else Color.White.copy(alpha = 0.13f))
                            .clickable { client?.setSpeakerOn(!uiState.speakerOn) },
                    ) {
                        Icon(
                            painter = painterResource(
                                if (uiState.speakerOn) R.drawable.ic_lucide_volume_2 else R.drawable.ic_lucide_volume_x,
                            ),
                            contentDescription = "免提",
                            tint = if (uiState.speakerOn) Color(0xFF09090B) else Color.White,
                            modifier = Modifier.size(22.dp),
                        )
                    }
                    Spacer(modifier = Modifier.height(5.dp))
                    Text(
                        text = if (uiState.speakerOn) "免提" else "听筒",
                        color = Color(0xFFCBD5E1),
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }

                // Hangup (distinct red pill on right to prevent accidental taps)
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .width(62.dp)
                            .height(52.dp)
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color(0xFFDC2626))
                            .clickable {
                                screenLandscape = false
                                screenFullscreen = false
                                client?.close()
                                onDismiss()
                            },
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_lucide_phone_off),
                            contentDescription = "挂断",
                            tint = Color.White,
                            modifier = Modifier.size(23.dp),
                        )
                    }
                    Spacer(modifier = Modifier.height(5.dp))
                    Text(
                        text = "挂断",
                        color = Color(0xFFFCA5A5),
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }
        }
    }
    }

    if (invitePickerOpen) {
        val activeParts = uiState.room?.participants
            .orEmpty()
            .filter { it.status != "declined" }
        val selfAccountId = activeParts.firstOrNull { it.isSelf }?.accountId.orEmpty()
        val excludeAccounts = activeParts.map { it.accountId }.filter { it.isNotBlank() }.toSet()
        val excludeNodes = activeParts.map { it.nodeId }.filter { it.isNotBlank() }.toSet()
        GroupVoiceMemberPickerDialog(
            groupId = groupId,
            groupName = uiState.room?.groupName?.ifBlank { groupName } ?: groupName,
            selfNodeId = selfNodeId,
            selfAccountId = selfAccountId,
            title = "邀请成员加入通话",
            confirmLabel = "邀请",
            excludeAccountIds = excludeAccounts,
            excludeNodeIds = excludeNodes,
            allowEmptyConfirm = false,
            onDismiss = { invitePickerOpen = false },
            onConfirm = { accountIds, nodeIds ->
                invitePickerOpen = false
                if (accountIds.isNotEmpty() || nodeIds.isNotEmpty()) {
                    scope.launch {
                        GroupVoiceApi.inviteMembers(groupId, accountIds, nodeIds)
                    }
                }
            },
        )
    }
}

@Composable
private fun VoiceLevelBars(speaking: Boolean, level: Float) {
    val clamped = level.coerceIn(0f, 1f)
    val h1 = if (speaking) (4f + clamped * 8f).dp else 3.dp
    val h2 = if (speaking) (6f + clamped * 11f).dp else 3.dp
    val h3 = if (speaking) (4f + clamped * 7f).dp else 3.dp
    val tint = if (speaking) Color(0xFF34D399) else Color(0xFF475569)
    Row(
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        verticalAlignment = Alignment.Bottom,
        modifier = Modifier.height(14.dp),
    ) {
        Box(modifier = Modifier.width(2.5.dp).height(h1).clip(CircleShape).background(tint))
        Box(modifier = Modifier.width(2.5.dp).height(h2).clip(CircleShape).background(tint))
        Box(modifier = Modifier.width(2.5.dp).height(h3).clip(CircleShape).background(tint))
    }
}

/**
 * Hardware-accelerated H.264 + JPEG screen share stage for P2P group calls.
 */
@Composable
private fun GroupScreenShareStage(
    client: GroupVoiceCallClient,
    localSharing: Boolean,
    remoteShare: GroupScreenShareState?,
    viewerCount: Int,
    isFullscreen: Boolean,
    isLandscape: Boolean,
    controlsVisible: Boolean,
    onTapStage: () -> Unit,
    onToggleFullscreen: () -> Unit,
    onToggleRotate: () -> Unit,
    onStopLocalShare: () -> Unit,
    modifier: Modifier = Modifier,
) {
    if (localSharing) {
        val sharePulse = rememberInfiniteTransition(label = "local-share-halo")
        val haloAlpha by sharePulse.animateFloat(
            initialValue = 0.25f,
            targetValue = 0.72f,
            animationSpec = infiniteRepeatable(
                animation = tween(1100, easing = LinearEasing),
                repeatMode = RepeatMode.Reverse,
            ),
            label = "halo-alpha",
        )
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
            modifier = modifier
                .clip(RoundedCornerShape(22.dp))
                .background(
                    Brush.verticalGradient(
                        listOf(
                            Color(0xFF064E3B).copy(alpha = 0.42f),
                            Color(0xFF042F2E).copy(alpha = 0.28f),
                        ),
                    ),
                )
                .border(1.2.dp, Color(0xFF10B981).copy(alpha = 0.45f), RoundedCornerShape(22.dp))
                .padding(24.dp),
        ) {
            Box(contentAlignment = Alignment.Center) {
                Box(
                    modifier = Modifier
                        .size(74.dp)
                        .clip(CircleShape)
                        .border(1.5.dp, Color(0xFF34D399).copy(alpha = haloAlpha), CircleShape),
                )
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .size(58.dp)
                        .clip(CircleShape)
                        .background(Color(0xFF10B981).copy(alpha = 0.24f)),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_lucide_monitor_smartphone),
                        contentDescription = null,
                        tint = Color(0xFF34D399),
                        modifier = Modifier.size(28.dp),
                    )
                }
            }
            Spacer(modifier = Modifier.height(16.dp))
            Text(
                text = "正在共享你的手机屏幕",
                color = Color.White,
                fontSize = 17.sp,
                fontWeight = FontWeight.SemiBold,
            )
            Spacer(modifier = Modifier.height(8.dp))
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "硬件 H.264 · 30fps",
                    color = Color(0xFF6EE7B7),
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Medium,
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color(0xFF10B981).copy(alpha = 0.18f))
                        .padding(horizontal = 10.dp, vertical = 4.dp),
                )
                Text(
                    text = "${viewerCount} 位成员观看中",
                    color = Color(0xFFE2E8F0),
                    fontSize = 11.sp,
                    modifier = Modifier
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color.White.copy(alpha = 0.08f))
                        .padding(horizontal = 10.dp, vertical = 4.dp),
                )
            }
            Spacer(modifier = Modifier.height(10.dp))
            Text(
                text = "可直接切回桌面或其他 App 演示，P2P 语音、手机媒体声音与屏幕画面将持续传输",
                color = Color(0xFFA7F3D0).copy(alpha = 0.85f),
                fontSize = 12.sp,
                textAlign = TextAlign.Center,
            )
            Spacer(modifier = Modifier.height(20.dp))
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .clip(RoundedCornerShape(999.dp))
                    .background(Color(0xFFDC2626))
                    .clickable(onClick = onStopLocalShare)
                    .padding(horizontal = 24.dp, vertical = 10.dp),
            ) {
                Text(
                    text = "停止共享",
                    color = Color.White,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }
        return
    }

    var jpegBitmap by remember { mutableStateOf<Bitmap?>(null) }
    var activeCodec by remember { mutableIntStateOf(remoteShare?.codec ?: SCREEN_CODEC_H264) }
    var frameWidth by remember { mutableIntStateOf(remoteShare?.width ?: 1920) }
    var frameHeight by remember { mutableIntStateOf(remoteShare?.height ?: 1080) }
    var liveFps by remember { mutableIntStateOf(0) }
    var hasRenderedFrame by remember { mutableStateOf(false) }

    val mainHandler = remember { Handler(Looper.getMainLooper()) }
    val jpegDecodeExecutor = remember { java.util.concurrent.Executors.newSingleThreadExecutor() }
    val jpegBusy = remember { java.util.concurrent.atomic.AtomicBoolean(false) }

    // Reuse Astmora Remote Control's zero-copy hardware H.264 decoder (dedicated DISPLAY-priority HandlerThread,
    // KEY_LOW_LATENCY, KEY_PRIORITY=0, Surface.setFrameRate, automatic SPS/PPS & IDR recovery).
    val h264Decoder = remember(client) {
        H264SurfaceDecoder(
            onNeedKeyframe = { client.requestScreenKeyframe() },
            onFrameRendered = { w, h, fps ->
                mainHandler.post {
                    if (w > 0 && h > 0) {
                        frameWidth = w
                        frameHeight = h
                    }
                    liveFps = fps
                    hasRenderedFrame = true
                }
            },
            onFallbackToJpeg = { _ ->
                mainHandler.post {
                    client.requestScreenKeyframe()
                }
            },
        ).apply {
            setTargetFrameRate(60)
        }
    }

    DisposableEffect(client, h264Decoder) {
        client.setScreenFrameListener { frame ->
            if (frame.codec == SCREEN_CODEC_H264) {
                if (activeCodec != SCREEN_CODEC_H264) {
                    mainHandler.post { activeCodec = SCREEN_CODEC_H264 }
                }
                val ptsUs = SystemClock.elapsedRealtimeNanos() / 1000L
                h264Decoder.feedPacket(
                    keyframe = frame.isKeyframe,
                    width = frame.width,
                    height = frame.height,
                    ptsUs = ptsUs,
                    annexB = frame.payload,
                )
            } else if (frame.codec == SCREEN_CODEC_JPEG) {
                if (jpegBusy.compareAndSet(false, true)) {
                    jpegDecodeExecutor.execute {
                        try {
                            val bmp = runCatching {
                                BitmapFactory.decodeByteArray(frame.payload, 0, frame.payload.size)
                            }.getOrNull()
                            if (bmp != null) {
                                mainHandler.post {
                                    activeCodec = SCREEN_CODEC_JPEG
                                    frameWidth = bmp.width
                                    frameHeight = bmp.height
                                    jpegBitmap = bmp
                                    hasRenderedFrame = true
                                }
                            }
                        } finally {
                            jpegBusy.set(false)
                        }
                    }
                }
            }
        }
        onDispose {
            client.setScreenFrameListener(null)
            h264Decoder.release()
            jpegDecodeExecutor.shutdownNow()
        }
    }

    LaunchedEffect(remoteShare?.sharerNodeId) {
        h264Decoder.resetForDisplaySwitch()
        jpegBitmap = null
        liveFps = 0
        hasRenderedFrame = false
        client.requestScreenKeyframe()
    }

    val aspect = (frameWidth.toFloat() / frameHeight.coerceAtLeast(1).toFloat()).coerceIn(0.42f, 2.5f)
    var zoomScale by remember { mutableFloatStateOf(1f) }
    var panX by remember { mutableFloatStateOf(0f) }
    var panY by remember { mutableFloatStateOf(0f) }
    var stageSize by remember { mutableStateOf(IntSize.Zero) }

    LaunchedEffect(remoteShare?.sharerNodeId, isFullscreen, isLandscape) {
        zoomScale = 1f
        panX = 0f
        panY = 0f
    }

    val stageShape = if (isFullscreen) RoundedCornerShape(0.dp) else RoundedCornerShape(16.dp)
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .clip(stageShape)
            .background(if (isFullscreen) Color.Black else Color(0xFF020617))
            .then(
                if (isFullscreen) Modifier
                else Modifier.border(1.dp, Color.White.copy(alpha = 0.12f), stageShape),
            )
            .onSizeChanged { stageSize = it }
            .pointerInput(onTapStage) {
                detectTapGestures(
                    onTap = { onTapStage() },
                    onDoubleTap = {
                        if (zoomScale > 1.15f) {
                            zoomScale = 1f
                            panX = 0f
                            panY = 0f
                        } else {
                            zoomScale = 2.5f
                            panX = 0f
                            panY = 0f
                        }
                    },
                )
            }
            .pointerInput(Unit) {
                detectTransformGestures { centroid, pan, zoom, _ ->
                    val nextScale = (zoomScale * zoom).coerceIn(1f, 5f)
                    if (nextScale <= 1.02f) {
                        zoomScale = 1f
                        panX = 0f
                        panY = 0f
                    } else {
                        val scaleChange = nextScale / zoomScale
                        val cx = centroid.x - stageSize.width / 2f
                        val cy = centroid.y - stageSize.height / 2f
                        val maxOffsetX = (stageSize.width * (nextScale - 1f)) / 2f
                        val maxOffsetY = (stageSize.height * (nextScale - 1f)) / 2f
                        val nextPanX = (panX - cx) * scaleChange + cx + pan.x
                        val nextPanY = (panY - cy) * scaleChange + cy + pan.y
                        zoomScale = nextScale
                        panX = nextPanX.coerceIn(-maxOffsetX, maxOffsetX)
                        panY = nextPanY.coerceIn(-maxOffsetY, maxOffsetY)
                    }
                }
            },
    ) {
        val zoomModifier = Modifier.graphicsLayer(
            scaleX = zoomScale,
            scaleY = zoomScale,
            translationX = panX,
            translationY = panY,
        )
        if (activeCodec == SCREEN_CODEC_JPEG) {
            val bmp = jpegBitmap
            if (bmp != null) {
                Image(
                    bitmap = bmp.asImageBitmap(),
                    contentDescription = "远端共享屏幕",
                    contentScale = ContentScale.Fit,
                    modifier = Modifier
                        .fillMaxSize()
                        .then(zoomModifier),
                )
            }
        } else {
            BoxWithConstraints(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .fillMaxSize()
                    .then(zoomModifier),
            ) {
                val containerW = maxWidth
                val containerH = maxHeight
                val fitModifier = if (containerW / aspect <= containerH) {
                    Modifier.width(containerW).height(containerW / aspect)
                } else {
                    Modifier.width(containerH * aspect).height(containerH)
                }
                AndroidView(
                    factory = { ctx ->
                        TextureView(ctx).apply {
                            isOpaque = true
                            surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                                private var activeSurface: Surface? = null

                                override fun onSurfaceTextureAvailable(
                                    st: SurfaceTexture,
                                    width: Int,
                                    height: Int,
                                ) {
                                    val surf = Surface(st)
                                    activeSurface = surf
                                    h264Decoder.attachSurface(surf)
                                }

                                override fun onSurfaceTextureSizeChanged(
                                    st: SurfaceTexture,
                                    width: Int,
                                    height: Int,
                                ) {
                                    // Surface stays valid across TextureView layout resizes
                                }

                                override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                                    val surf = activeSurface
                                    activeSurface = null
                                    h264Decoder.detachSurface(surf, releaseAfterDetach = true)
                                    return true
                                }

                                override fun onSurfaceTextureUpdated(st: SurfaceTexture) = Unit
                            }
                        }
                    },
                    modifier = fitModifier,
                )
            }
        }

        if (!hasRenderedFrame) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Text(
                    text = "正在接收 ${remoteShare?.sharerName.orEmpty().ifBlank { "对方" }} 的屏幕画面…",
                    color = Color(0xFF94A3B8),
                    fontSize = 13.sp,
                )
                Spacer(modifier = Modifier.height(4.dp))
                Text(
                    text = "等待关键帧同步",
                    color = Color(0xFF64748B),
                    fontSize = 11.sp,
                )
            }
        }

        // Animated non-overlapping top scrim bar (sharer info left + zoom/rotate/fullscreen right)
        AnimatedVisibility(
            visible = controlsVisible,
            enter = fadeIn(tween(180)),
            exit = fadeOut(tween(220)),
            modifier = Modifier
                .align(Alignment.TopCenter)
                .fillMaxWidth(),
        ) {
            Row(
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .fillMaxWidth()
                    .background(
                        Brush.verticalGradient(
                            listOf(
                                Color.Black.copy(alpha = 0.74f),
                                Color.Black.copy(alpha = 0.28f),
                                Color.Transparent,
                            ),
                        ),
                    )
                    .then(if (isFullscreen) Modifier.statusBarsPadding() else Modifier)
                    .padding(horizontal = 10.dp, vertical = 10.dp),
            ) {
                // Left: sharer badge with graceful ellipsis on narrow portrait screens
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .weight(1f, fill = false)
                        .clip(RoundedCornerShape(999.dp))
                        .background(Color.Black.copy(alpha = 0.58f))
                        .border(1.dp, Color.White.copy(alpha = 0.14f), RoundedCornerShape(999.dp))
                        .padding(horizontal = 10.dp, vertical = 5.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .size(7.dp)
                            .clip(CircleShape)
                            .background(Color(0xFF34D399)),
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(
                        text = remoteShare?.sharerName.orEmpty().ifBlank { "对方" },
                        color = Color.White,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (frameWidth > 0 && frameHeight > 0) {
                        val fpsLabel = if (liveFps > 0) " ${liveFps}fps" else ""
                        Text(
                            text = " · ${frameWidth}×${frameHeight}$fpsLabel",
                            color = Color(0xFFCBD5E1),
                            fontSize = 10.sp,
                            maxLines = 1,
                        )
                    }
                }

                Spacer(modifier = Modifier.width(8.dp))

                // Right: zoom reset, rotate & fullscreen pills (never overlaps left badge)
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (zoomScale > 1.05f) {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .clip(RoundedCornerShape(999.dp))
                                .background(Color(0xFF059669).copy(alpha = 0.88f))
                                .border(1.dp, Color(0xFF34D399).copy(alpha = 0.65f), RoundedCornerShape(999.dp))
                                .clickable {
                                    zoomScale = 1f
                                    panX = 0f
                                    panY = 0f
                                }
                                .padding(horizontal = 9.dp, vertical = 5.dp),
                        ) {
                            Text(
                                text = "%.1fx".format(zoomScale),
                                color = Color.White,
                                fontSize = 11.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                    }
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color.Black.copy(alpha = 0.66f))
                            .border(1.dp, Color.White.copy(alpha = 0.18f), RoundedCornerShape(999.dp))
                            .clickable(onClick = onToggleRotate)
                            .padding(horizontal = 10.dp, vertical = 5.dp),
                    ) {
                        Text(
                            text = if (isLandscape) "竖屏" else "横屏",
                            color = Color.White,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(Color.Black.copy(alpha = 0.66f))
                            .border(1.dp, Color.White.copy(alpha = 0.18f), RoundedCornerShape(999.dp))
                            .clickable(onClick = onToggleFullscreen)
                            .padding(horizontal = 10.dp, vertical = 5.dp),
                    ) {
                        Text(
                            text = if (isFullscreen) "退出" else "全屏",
                            color = Color.White,
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Medium,
                        )
                    }
                }
            }
        }
    }
}
