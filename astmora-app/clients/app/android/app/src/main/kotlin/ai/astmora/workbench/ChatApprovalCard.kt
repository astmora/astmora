package ai.astmora.workbench

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch

@Composable
internal fun ChatApprovalCardStack(
    approvals: List<SecurityApprovalItem>,
    onChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier = Modifier
            .fillMaxWidth()
            .background(colors.chat)
            .padding(horizontal = 12.dp, vertical = 4.dp),
    ) {
        approvals.forEach { req ->
            ChatApprovalCardItem(request = req, onChanged = onChanged)
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ChatApprovalCardItem(
    request: SecurityApprovalItem,
    onChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val scope = rememberCoroutineScope()
    val dark = colors.background.luminance() <= 0.5f

    var denyReason by remember(request.id) { mutableStateOf("") }
    var showDenyReason by remember(request.id) { mutableStateOf(false) }
    var summaryExpanded by remember(request.id) { mutableStateOf(false) }
    var pendingDecision by remember(request.id) { mutableStateOf("") }
    var error by remember(request.id) { mutableStateOf("") }

    val riskLower = request.risk.lowercase()
    val highRisk = riskLower == "critical" || riskLower == "high"
    val riskColor = when (riskLower) {
        "critical", "high" -> colors.destructive
        "medium" -> colors.statusWarning
        else -> colors.brandBright
    }
    val projectColor = if (dark) Color(0xFFA78BFA) else Color(0xFF7C3AED)
    val dotAlpha = if (highRisk) {
        val transition = rememberInfiniteTransition(label = "approval-risk-pulse")
        transition.animateFloat(
            initialValue = 0.45f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 750, easing = LinearEasing),
                repeatMode = RepeatMode.Reverse,
            ),
            label = "approval-dot-alpha",
        ).value
    } else {
        1f
    }

    val allowedSet = remember(request.allowedDecisions) {
        val clean = request.allowedDecisions.filter { it.isNotBlank() }
        if (clean.isEmpty()) setOf("allow_once", "allow_session", "allow_project", "deny") else clean.toSet()
    }

    fun decide(decision: String) {
        if (pendingDecision.isNotEmpty()) return
        pendingDecision = decision
        error = ""
        if (decision == "deny") haptics.reject() else haptics.confirm()
        scope.launch {
            WorkbenchApi.resolveSecurityApproval(
                id = request.id,
                decision = decision,
                reason = if (decision == "deny" || decision == "downgrade") denyReason.trim() else "",
            ).fold(
                onSuccess = {
                    pendingDecision = ""
                    onChanged()
                },
                onFailure = {
                    pendingDecision = ""
                    error = it.message ?: "提交审批失败"
                },
            )
        }
    }

    val submitting = pendingDecision.isNotEmpty()
    val summaryExpandable = request.summary.length > 180 || request.summary.lines().size > 4

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .background(colors.card)
            .border(1.dp, riskColor.copy(alpha = 0.55f), RoundedCornerShape(16.dp))
            .animateContentSize(
                animationSpec = spring(
                    dampingRatio = Spring.DampingRatioNoBouncy,
                    stiffness = Spring.StiffnessMediumLow,
                ),
            )
            .padding(horizontal = 14.dp, vertical = 12.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Box(
                modifier = Modifier
                    .size(7.dp)
                    .clip(CircleShape)
                    .background(riskColor.copy(alpha = dotAlpha)),
            )
            Spacer(modifier = Modifier.width(8.dp))
            Text(
                text = request.title.ifBlank { "安全操作审批 · ${request.toolName}" },
                color = colors.foreground,
                fontSize = 14.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Text(
                text = request.risk.uppercase(),
                color = riskColor,
                fontSize = 10.sp,
                fontWeight = FontWeight.SemiBold,
                modifier = Modifier
                    .clip(RoundedCornerShape(6.dp))
                    .background(riskColor.copy(alpha = 0.14f))
                    .border(1.dp, riskColor.copy(alpha = 0.35f), RoundedCornerShape(6.dp))
                    .padding(horizontal = 6.dp, vertical = 2.dp),
            )
        }

        val hasBadges = request.stageTotal > 1 ||
            request.source.isNotBlank() ||
            request.category.isNotBlank() ||
            request.approvalKey.isNotBlank()
        if (hasBadges) {
            Spacer(modifier = Modifier.height(6.dp))
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                if (request.stageTotal > 1) {
                    val stageIdx = request.stageIndex.coerceAtLeast(1)
                    val stageText = buildString {
                        append("第 ").append(stageIdx).append('/').append(request.stageTotal).append(" 步")
                        if (request.stageLabel.isNotBlank()) append(" · ").append(request.stageLabel)
                    }
                    Text(
                        text = stageText,
                        color = colors.brandBright,
                        fontSize = 10.5.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(colors.brandBright.copy(alpha = 0.14f))
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
                if (request.source.isNotBlank()) {
                    Text(
                        text = request.source,
                        color = colors.mutedForeground,
                        fontSize = 10.5.sp,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(colors.muted)
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
                if (request.category.isNotBlank()) {
                    Text(
                        text = request.category,
                        color = colors.mutedForeground,
                        fontSize = 10.5.sp,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(colors.muted)
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
                if (request.approvalKey.isNotBlank()) {
                    Text(
                        text = request.approvalKey,
                        color = colors.mutedForeground,
                        fontSize = 10.5.sp,
                        fontFamily = FontFamily.Monospace,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier
                            .clip(RoundedCornerShape(6.dp))
                            .background(colors.muted)
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    )
                }
            }
        }

        if (request.summary.isNotBlank()) {
            Spacer(modifier = Modifier.height(8.dp))
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.codeBg)
                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                    .then(
                        if (summaryExpandable) {
                            Modifier.bouncyClickable(pressedScale = 0.99f) {
                                haptics.tick()
                                summaryExpanded = !summaryExpanded
                            }
                        } else {
                            Modifier
                        },
                    )
                    .padding(horizontal = 10.dp, vertical = 8.dp),
            ) {
                Text(
                    text = request.summary,
                    color = colors.foreground,
                    fontSize = 12.sp,
                    lineHeight = 17.sp,
                    fontFamily = FontFamily.Monospace,
                    maxLines = if (summaryExpanded) Int.MAX_VALUE else 4,
                    overflow = TextOverflow.Ellipsis,
                )
                if (summaryExpandable) {
                    Text(
                        text = if (summaryExpanded) "收起命令预览" else "展开完整命令",
                        color = colors.brandBright,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier.padding(top = 5.dp),
                    )
                }
            }
        }

        if (request.details.isNotEmpty()) {
            Spacer(modifier = Modifier.height(8.dp))
            Column(
                verticalArrangement = Arrangement.spacedBy(4.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.background)
                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                    .padding(horizontal = 10.dp, vertical = 8.dp),
            ) {
                request.details.forEach { (key, value) ->
                    val isCode = key.equals("sql", ignoreCase = true) ||
                        key.equals("command", ignoreCase = true) ||
                        key.equals("query", ignoreCase = true)
                    if (isCode) {
                        Text(
                            text = "$key:",
                            color = colors.mutedForeground,
                            fontSize = 10.5.sp,
                            fontWeight = FontWeight.Medium,
                        )
                        Text(
                            text = value,
                            color = colors.foreground,
                            fontSize = 11.5.sp,
                            lineHeight = 16.sp,
                            fontFamily = FontFamily.Monospace,
                        )
                    } else {
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text(
                                text = "$key:",
                                color = colors.mutedForeground,
                                fontSize = 11.sp,
                                fontWeight = FontWeight.Medium,
                            )
                            Text(
                                text = value,
                                color = colors.foreground,
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }
                }
            }
        }

        if (request.reason.isNotBlank()) {
            Spacer(modifier = Modifier.height(6.dp))
            Text(
                text = request.reason,
                color = colors.mutedForeground,
                fontSize = 12.sp,
                lineHeight = 17.sp,
            )
        }

        val isRemoteControl = request.category.equals("remote_control", ignoreCase = true) ||
            request.source.equals("mesh_control", ignoreCase = true)
        val actionSpecs = buildList {
            if ("allow_once" in allowedSet) add(Triple("allow_once", "允许本次", colors.statusOnline))
            if ("downgrade" in allowedSet) {
                add(Triple("downgrade", request.downgradeLabel.ifBlank { "降级为安全执行" }, colors.brandBright))
            }
            if ("allow_session" in allowedSet) {
                add(Triple("allow_session", if (isRemoteControl) "本次会话允许" else "本会话放行", colors.brandBright))
            }
            if ("allow_project" in allowedSet) {
                add(Triple("allow_project", if (isRemoteControl) "永久信任设备" else "本项目永久", projectColor))
            }
            if ("deny" in allowedSet) {
                add(Triple("deny", if (isRemoteControl) "拒绝请求" else "拒绝执行", colors.destructive))
            }
        }
        actionSpecs.chunked(2).forEachIndexed { idx, rowSpecs ->
            Spacer(modifier = Modifier.height(if (idx == 0) 10.dp else 6.dp))
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                rowSpecs.forEach { (decisionKey, label, accent) ->
                    ApprovalActionChip(
                        label = label,
                        accent = accent,
                        enabled = !submitting,
                        loading = pendingDecision == decisionKey,
                        modifier = Modifier.weight(1f),
                        onClick = { decide(decisionKey) },
                    )
                }
            }
        }

        Spacer(modifier = Modifier.height(8.dp))
        Text(
            text = if (showDenyReason) "收起拒绝理由" else "+ 附加拒绝理由",
            color = colors.mutedForeground,
            fontSize = 11.sp,
            modifier = Modifier
                .clip(RoundedCornerShape(6.dp))
                .bouncyClickable(enabled = !submitting, pressedScale = 0.95f) {
                    haptics.tick()
                    showDenyReason = !showDenyReason
                }
                .padding(horizontal = 6.dp, vertical = 2.dp),
        )
        AnimatedVisibility(
            visible = showDenyReason,
            enter = expandVertically(tween(160)) + fadeIn(tween(140)),
            exit = shrinkVertically(tween(130)) + fadeOut(tween(100)),
        ) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 6.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(colors.background)
                    .border(1.dp, colors.border, RoundedCornerShape(10.dp))
                    .padding(horizontal = 10.dp, vertical = 7.dp),
            ) {
                if (denyReason.isEmpty()) {
                    Text(
                        text = "可选：填写拒绝理由（点「拒绝执行」附带发送）",
                        color = colors.mutedForeground,
                        fontSize = 11.5.sp,
                    )
                }
                BasicTextField(
                    value = denyReason,
                    onValueChange = { denyReason = it },
                    enabled = !submitting,
                    singleLine = true,
                    textStyle = TextStyle(color = colors.foreground, fontSize = 12.sp),
                    cursorBrush = SolidColor(colors.brandBright),
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }

        if (error.isNotBlank()) {
            Spacer(modifier = Modifier.height(6.dp))
            Text(
                text = error,
                color = colors.destructive,
                fontSize = 11.5.sp,
            )
        }
    }
}

@Composable
private fun ApprovalActionChip(
    label: String,
    accent: Color,
    enabled: Boolean,
    loading: Boolean = false,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.Center,
        modifier = modifier
            .height(34.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(accent.copy(alpha = if (enabled || loading) 0.14f else 0.06f))
            .border(1.dp, accent.copy(alpha = if (enabled || loading) 0.45f else 0.2f), RoundedCornerShape(10.dp))
            .bouncyClickable(enabled = enabled, pressedScale = 0.96f, onClick = onClick)
            .padding(horizontal = 8.dp),
    ) {
        if (loading) {
            CircularProgressIndicator(
                color = accent,
                strokeWidth = 1.6.dp,
                modifier = Modifier
                    .padding(end = 6.dp)
                    .size(12.dp),
            )
        }
        Text(
            text = label,
            color = accent.copy(alpha = if (enabled || loading) 1f else 0.5f),
            fontSize = 12.sp,
            fontWeight = FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
