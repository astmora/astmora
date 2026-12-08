package ai.astmora.workbench

internal const val CHAT_BOTTOM_SNAP_THRESHOLD_PX = 24

internal enum class ChatScrollAction {
    None,
    JumpToLatest,
    FollowLatestImmediately,
    AnimateToLatest,
}

internal enum class ScrollToBottomPillMode {
    Hidden,
    BackToBottom,
    LatestReply,
}

internal fun chatScrollAction(
    initialPositioned: Boolean,
    contentReady: Boolean,
    followBottom: Boolean,
    streaming: Boolean,
    imeVisible: Boolean = false,
    itemCount: Int,
): ChatScrollAction = when {
    itemCount <= 0 -> ChatScrollAction.None
    !initialPositioned && !contentReady -> ChatScrollAction.None
    !initialPositioned -> ChatScrollAction.JumpToLatest
    !followBottom -> ChatScrollAction.None
    streaming || imeVisible -> ChatScrollAction.FollowLatestImmediately
    else -> ChatScrollAction.AnimateToLatest
}

/**
 * Detach auto-follow immediately when the user drags their finger downward (`availableY > 0f`)
 * to browse earlier messages in a scrollable chat list.
 */
internal fun shouldDetachFollowOnPreScroll(
    availableY: Float,
    isUserInput: Boolean,
    canScroll: Boolean = true,
): Boolean = isUserInput && canScroll && availableY > 0f

/**
 * Exact pixel distance from the bottom edge of the viewport to the bottom edge of the final item
 * (accounting for `afterContentPadding`). Returns `Int.MAX_VALUE` when the last item is not laid out.
 */
internal fun distanceToChatBottomPx(
    totalItemsCount: Int,
    lastVisibleIndex: Int?,
    lastVisibleEndOffset: Int?,
    viewportEndOffset: Int,
    canScrollForward: Boolean,
    afterContentPadding: Int = 0,
): Int {
    if (totalItemsCount <= 0) return 0
    if (!canScrollForward) return 0
    if (lastVisibleIndex == null || lastVisibleEndOffset == null) return Int.MAX_VALUE
    if (lastVisibleIndex < totalItemsCount - 1) return Int.MAX_VALUE
    return (lastVisibleEndOffset + afterContentPadding - viewportEndOffset).coerceAtLeast(0)
}

internal fun isWithinChatBottomThreshold(
    totalItemsCount: Int,
    lastVisibleIndex: Int?,
    lastVisibleEndOffset: Int?,
    viewportEndOffset: Int,
    canScrollForward: Boolean,
    afterContentPadding: Int = 0,
    thresholdPx: Int = CHAT_BOTTOM_SNAP_THRESHOLD_PX,
): Boolean {
    if (totalItemsCount <= 0) return true
    if (!canScrollForward) return true
    val distance = distanceToChatBottomPx(
        totalItemsCount = totalItemsCount,
        lastVisibleIndex = lastVisibleIndex,
        lastVisibleEndOffset = lastVisibleEndOffset,
        viewportEndOffset = viewportEndOffset,
        canScrollForward = canScrollForward,
        afterContentPadding = afterContentPadding,
    )
    return distance <= thresholdPx.coerceAtLeast(0)
}

/**
 * Only re-attach `followBottom = true` after the user manually scrolled back toward the bottom
 * and settled within the bottom pixel threshold (never while programmatic scroll or loadingEarlier runs).
 */
internal fun shouldReattachFollowOnSettle(
    followBottom: Boolean,
    isScrollInProgress: Boolean,
    suppressFollow: Boolean,
    loadingEarlier: Boolean,
    userDraggedTowardBottom: Boolean,
    withinBottomThreshold: Boolean,
): Boolean = !followBottom &&
    !isScrollInProgress &&
    !suppressFollow &&
    !loadingEarlier &&
    userDraggedTowardBottom &&
    withinBottomThreshold

/**
 * When the IME shrinks the viewport, only push content down by `previousHeightPx - currentHeightPx`
 * if the user is actively following the bottom; when reading history, keep the top anchor still.
 */
internal fun viewportShrinkScrollDeltaPx(
    previousHeightPx: Int,
    currentHeightPx: Int,
    initialPositioned: Boolean,
    followBottom: Boolean,
): Float {
    if (!initialPositioned || !followBottom) return 0f
    if (previousHeightPx <= 0 || currentHeightPx <= 0) return 0f
    if (currentHeightPx >= previousHeightPx) return 0f
    return (previousHeightPx - currentHeightPx).toFloat()
}

/**
 * Resolve the target LazyColumn index for the previously anchored message after prepending earlier history.
 * Falls back to index-delta math when the anchor key is absent.
 */
internal fun computePrependedAnchorIndex(
    anchorKey: String?,
    updatedMessageKeys: List<String>,
    hasEarlierHeader: Boolean,
    fallbackFirstVisibleIndex: Int,
    beforeTotalCount: Int,
    afterTotalCount: Int,
): Int {
    if (!anchorKey.isNullOrBlank()) {
        val matched = updatedMessageKeys.indexOf(anchorKey)
        if (matched >= 0) {
            return (if (hasEarlierHeader) 1 else 0) + matched
        }
    }
    val added = (afterTotalCount - beforeTotalCount).coerceAtLeast(0)
    return (fallbackFirstVisibleIndex + added).coerceAtLeast(0)
}

internal fun shouldAutoLoadEarlier(
    initialPositioned: Boolean,
    hasMore: Boolean,
    loadingEarlier: Boolean,
    suppressFollow: Boolean,
    followBottom: Boolean,
    firstVisibleIndex: Int,
    firstVisibleOffset: Int,
    oldestMessageId: String,
    lastAttemptedOldestId: String,
): Boolean = initialPositioned &&
    hasMore &&
    !loadingEarlier &&
    !suppressFollow &&
    !followBottom &&
    firstVisibleIndex == 0 &&
    firstVisibleOffset <= 24 &&
    oldestMessageId.isNotBlank() &&
    oldestMessageId != lastAttemptedOldestId

internal fun resolveScrollToBottomPillMode(
    initialPositioned: Boolean,
    followBottom: Boolean,
    canScrollForward: Boolean,
    distanceToBottomPx: Int,
    streaming: Boolean,
    hasUnreadReply: Boolean,
    showThresholdPx: Int = CHAT_BOTTOM_SNAP_THRESHOLD_PX,
): ScrollToBottomPillMode {
    if (!initialPositioned || followBottom) return ScrollToBottomPillMode.Hidden
    if (!canScrollForward || distanceToBottomPx <= showThresholdPx.coerceAtLeast(0)) {
        return ScrollToBottomPillMode.Hidden
    }
    return if (streaming || hasUnreadReply) {
        ScrollToBottomPillMode.LatestReply
    } else {
        ScrollToBottomPillMode.BackToBottom
    }
}

internal fun scrollToBottomPillLabel(mode: ScrollToBottomPillMode): String = when (mode) {
    ScrollToBottomPillMode.Hidden -> ""
    ScrollToBottomPillMode.BackToBottom -> "回到底部"
    ScrollToBottomPillMode.LatestReply -> "最新回复"
}

/** Distance in px between the bottom of the last visible item and the viewport bottom edge. */
internal fun chatTailGapPx(lastItemBottomPx: Int, viewportEndOffsetPx: Int): Int =
    (lastItemBottomPx - viewportEndOffsetPx).coerceAtLeast(0)

/** 微信式近尾判定：滚动停在距尾部阈值内即恢复跟随（对齐 Web messages.tsx 的 48px 语义）。 */
internal fun isChatNearTail(gapPx: Int, nearTailThresholdPx: Int = 48): Boolean =
    gapPx <= nearTailThresholdPx

/** 仅当真正远离尾部（超过显示阈值，对齐 Web 的 100px 语义）才显示「回到底部」。 */
internal fun isChatFarFromTail(gapPx: Int, showButtonThresholdPx: Int = 100): Boolean =
    gapPx > showButtonThresholdPx
