package ai.astmora.workbench

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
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
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch

@Composable
internal fun ChatChoiceCardStack(
    cards: List<ChoiceCardItem>,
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
        cards.forEach { card ->
            ChatChoiceCardItem(card = card, onChanged = onChanged)
        }
    }
}

@Composable
internal fun ChatChoiceCardItem(
    card: ChoiceCardItem,
    onChanged: () -> Unit,
) {
    val colors = LocalWorkbenchColors.current
    val haptics = rememberWorkbenchHaptics()
    val scope = rememberCoroutineScope()
    val isMulti = card.mode == "multi"

    var selectedIds by remember(card.id) { mutableStateOf<Set<String>>(emptySet()) }
    var customText by remember(card.id) { mutableStateOf("") }
    var customFocused by remember(card.id) { mutableStateOf(false) }
    var submitting by remember(card.id) { mutableStateOf(false) }
    var submittingOptionId by remember(card.id) { mutableStateOf("") }
    var error by remember(card.id) { mutableStateOf("") }

    fun submit(ids: List<String>, custom: String, optionId: String = "") {
        if (submitting) return
        submitting = true
        submittingOptionId = optionId
        error = ""
        haptics.confirm()
        scope.launch {
            WorkbenchApi.answerChoice(card.id, ids, custom).fold(
                onSuccess = {
                    submitting = false
                    submittingOptionId = ""
                    onChanged()
                },
                onFailure = {
                    submitting = false
                    submittingOptionId = ""
                    error = it.message ?: "提交失败"
                },
            )
        }
    }

    Column(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .background(colors.card)
            .border(1.dp, colors.borderAccent, RoundedCornerShape(16.dp))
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
                    .background(colors.brandBright),
            )
            Spacer(modifier = Modifier.width(8.dp))
            Text(
                text = card.title,
                color = colors.foreground,
                fontSize = 14.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            Text(
                text = if (isMulti) "可多选" else "点选即提交",
                color = colors.mutedForeground,
                fontSize = 11.sp,
                modifier = Modifier
                    .clip(RoundedCornerShape(6.dp))
                    .background(colors.muted)
                    .padding(horizontal = 6.dp, vertical = 2.dp),
            )
            Spacer(modifier = Modifier.width(8.dp))
            Text(
                text = "跳过",
                color = colors.mutedForeground,
                fontSize = 12.sp,
                modifier = Modifier
                    .clip(RoundedCornerShape(6.dp))
                    .bouncyClickable(enabled = !submitting, pressedScale = 0.92f) {
                        haptics.tick()
                        submitting = true
                        error = ""
                        scope.launch {
                            WorkbenchApi.cancelChoice(card.id).fold(
                                onSuccess = {
                                    submitting = false
                                    onChanged()
                                },
                                onFailure = { err ->
                                    submitting = false
                                    error = err.message ?: "跳过失败"
                                },
                            )
                        }
                    }
                    .padding(horizontal = 6.dp, vertical = 2.dp),
            )
        }

        if (card.prompt.isNotBlank()) {
            Spacer(modifier = Modifier.height(4.dp))
            Text(
                text = card.prompt,
                color = colors.mutedForeground,
                fontSize = 12.sp,
                lineHeight = 17.sp,
            )
        }

        Spacer(modifier = Modifier.height(10.dp))
        Column(
            verticalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = 220.dp)
                .verticalScroll(rememberScrollState()),
        ) {
            card.options.forEach { opt ->
                val active = opt.id in selectedIds
                val spinning = submitting && submittingOptionId == opt.id
                val borderColor by animateColorAsState(
                    targetValue = when {
                        active || spinning -> colors.brandBright
                        opt.recommended -> colors.brandBright.copy(alpha = 0.5f)
                        else -> colors.border
                    },
                    animationSpec = tween(160),
                    label = "choice-border",
                )
                val bgColor by animateColorAsState(
                    targetValue = when {
                        active || spinning -> colors.brand.copy(alpha = 0.14f)
                        opt.recommended -> colors.brandBright.copy(alpha = 0.08f)
                        else -> colors.background
                    },
                    animationSpec = tween(160),
                    label = "choice-bg",
                )
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(bgColor)
                        .border(1.dp, borderColor, RoundedCornerShape(12.dp))
                        .bouncyClickable(enabled = !submitting, pressedScale = 0.98f) {
                            if (!isMulti) {
                                submit(listOf(opt.id), "", optionId = opt.id)
                            } else {
                                haptics.tick()
                                selectedIds = if (active) selectedIds - opt.id else selectedIds + opt.id
                            }
                        }
                        .padding(horizontal = 12.dp, vertical = 9.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        if (isMulti) {
                            val checkBg by animateColorAsState(
                                targetValue = if (active) colors.brandBright else Color.Transparent,
                                animationSpec = tween(140),
                                label = "choice-check-bg",
                            )
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .size(17.dp)
                                    .clip(RoundedCornerShape(5.dp))
                                    .background(checkBg)
                                    .border(
                                        1.dp,
                                        if (active) colors.brandBright else colors.borderAccent,
                                        RoundedCornerShape(5.dp),
                                    ),
                            ) {
                                androidx.compose.animation.AnimatedVisibility(
                                    visible = active,
                                    enter = scaleIn(tween(120)) + fadeIn(tween(100)),
                                    exit = scaleOut(tween(100)) + fadeOut(tween(90)),
                                ) {
                                    Icon(
                                        imageVector = Icons.Filled.Check,
                                        contentDescription = null,
                                        tint = colors.onBrand,
                                        modifier = Modifier.size(12.dp),
                                    )
                                }
                            }
                        }
                        Text(
                            text = opt.label,
                            color = colors.foreground,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                            modifier = Modifier.weight(1f),
                        )
                        if (spinning) {
                            CircularProgressIndicator(
                                color = colors.brandBright,
                                strokeWidth = 1.6.dp,
                                modifier = Modifier.size(14.dp),
                            )
                        } else if (opt.recommended) {
                            Text(
                                text = "推荐",
                                color = colors.brandBright,
                                fontSize = 10.sp,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(5.dp))
                                    .background(colors.brandBright.copy(alpha = 0.14f))
                                    .padding(horizontal = 5.dp, vertical = 1.dp),
                            )
                        }
                    }
                    if (opt.desc.isNotBlank()) {
                        Spacer(modifier = Modifier.height(2.dp))
                        Text(
                            text = opt.desc,
                            color = colors.mutedForeground,
                            fontSize = 11.sp,
                            lineHeight = 15.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            modifier = if (isMulti) Modifier.padding(start = 25.dp) else Modifier,
                        )
                    }
                }
            }
        }

        if (card.allowCustom || isMulti) {
            Spacer(modifier = Modifier.height(10.dp))
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                if (card.allowCustom) {
                    val inputBorder by animateColorAsState(
                        targetValue = if (customFocused) colors.brandBright.copy(alpha = 0.6f) else colors.border,
                        animationSpec = tween(150),
                        label = "choice-input-border",
                    )
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .clip(RoundedCornerShape(10.dp))
                            .background(colors.background)
                            .border(1.dp, inputBorder, RoundedCornerShape(10.dp))
                            .padding(horizontal = 10.dp, vertical = 8.dp),
                    ) {
                        if (customText.isEmpty()) {
                            Text(
                                text = "其他想法，直接输入一句…",
                                color = colors.mutedForeground,
                                fontSize = 12.sp,
                            )
                        }
                        BasicTextField(
                            value = customText,
                            onValueChange = { customText = it },
                            enabled = !submitting,
                            singleLine = true,
                            textStyle = TextStyle(color = colors.foreground, fontSize = 12.sp),
                            cursorBrush = SolidColor(colors.brandBright),
                            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                            keyboardActions = KeyboardActions(
                                onSend = {
                                    if (!submitting && (selectedIds.isNotEmpty() || customText.isNotBlank())) {
                                        submit(selectedIds.toList(), customText)
                                    }
                                },
                            ),
                            modifier = Modifier
                                .fillMaxWidth()
                                .onFocusChanged { customFocused = it.isFocused },
                        )
                    }
                } else {
                    Spacer(modifier = Modifier.weight(1f))
                }
                val canSubmit = !submitting && (selectedIds.isNotEmpty() || customText.isNotBlank())
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    modifier = Modifier
                        .clip(RoundedCornerShape(10.dp))
                        .background(if (canSubmit) colors.brand else colors.muted)
                        .bouncyClickable(enabled = canSubmit, pressedScale = 0.94f) {
                            submit(selectedIds.toList(), customText)
                        }
                        .padding(horizontal = 14.dp, vertical = 8.dp),
                ) {
                    if (submitting && submittingOptionId.isEmpty()) {
                        CircularProgressIndicator(
                            color = colors.onBrand,
                            strokeWidth = 1.6.dp,
                            modifier = Modifier.size(12.dp),
                        )
                    }
                    Text(
                        text = if (submitting && submittingOptionId.isEmpty()) "提交中…" else "确认",
                        color = if (canSubmit) colors.onBrand else colors.mutedForeground,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                }
            }
        }

        if (error.isNotBlank()) {
            Spacer(modifier = Modifier.height(6.dp))
            Text(text = error, color = colors.destructive, fontSize = 11.sp)
        }
    }
}
