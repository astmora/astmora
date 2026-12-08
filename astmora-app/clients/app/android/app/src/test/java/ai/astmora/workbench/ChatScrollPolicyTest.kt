package ai.astmora.workbench

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ChatScrollPolicyTest {
    @Test
    fun initialHistoryUsesAnImmediateJumpInsteadOfAnAnimatedSweep() {
        assertEquals(
            ChatScrollAction.JumpToLatest,
            chatScrollAction(
                initialPositioned = false,
                contentReady = true,
                followBottom = false,
                streaming = false,
                itemCount = 12,
            ),
        )
    }

    @Test
    fun streamUpdatesFollowImmediatelyWithoutRestartingAnAnimation() {
        assertEquals(
            ChatScrollAction.FollowLatestImmediately,
            chatScrollAction(
                initialPositioned = true,
                contentReady = true,
                followBottom = true,
                streaming = true,
                itemCount = 12,
            ),
        )
    }

    @Test
    fun openingTheKeyboardKeepsTheFollowedLatestMessageVisible() {
        assertEquals(
            ChatScrollAction.FollowLatestImmediately,
            chatScrollAction(
                initialPositioned = true,
                contentReady = true,
                followBottom = true,
                streaming = false,
                imeVisible = true,
                itemCount = 12,
            ),
        )
    }

    @Test
    fun openingTheKeyboardDoesNotFightAUserScrolledAwayFromBottom() {
        assertEquals(
            ChatScrollAction.None,
            chatScrollAction(
                initialPositioned = true,
                contentReady = true,
                followBottom = false,
                streaming = false,
                imeVisible = true,
                itemCount = 12,
            ),
        )
    }

    @Test
    fun userScrollAwayFromBottomDisablesAutomaticFollowing() {
        assertEquals(
            ChatScrollAction.None,
            chatScrollAction(
                initialPositioned = true,
                contentReady = true,
                followBottom = false,
                streaming = true,
                itemCount = 12,
            ),
        )
    }

    @Test
    fun stableNewContentKeepsTheSmallSmoothFollowAnimation() {
        assertEquals(
            ChatScrollAction.AnimateToLatest,
            chatScrollAction(
                initialPositioned = true,
                contentReady = true,
                followBottom = true,
                streaming = false,
                itemCount = 12,
            ),
        )
    }

    @Test
    fun emptyJournalDoesNotScroll() {
        assertEquals(
            ChatScrollAction.None,
            chatScrollAction(
                initialPositioned = false,
                contentReady = true,
                followBottom = true,
                streaming = false,
                itemCount = 0,
            ),
        )
    }

    @Test
    fun loadingPlaceholderDoesNotConsumeTheInitialPosition() {
        assertEquals(
            ChatScrollAction.None,
            chatScrollAction(
                initialPositioned = false,
                contentReady = false,
                followBottom = true,
                streaming = false,
                itemCount = 1,
            ),
        )
    }

    @Test
    fun tailGapIsMeasuredInPixelsAndNeverNegative() {
        assertEquals(0, chatTailGapPx(lastItemBottomPx = 1200, viewportEndOffsetPx = 1200))
        assertEquals(40, chatTailGapPx(lastItemBottomPx = 1240, viewportEndOffsetPx = 1200))
        assertEquals(0, chatTailGapPx(lastItemBottomPx = 1100, viewportEndOffsetPx = 1200))
    }

    @Test
    fun nearTailFollowPinsWithinThresholdLikeTheWeb48pxRule() {
        assertTrue(isChatNearTail(gapPx = 48))
        assertTrue(isChatNearTail(gapPx = 0))
        assertFalse(isChatNearTail(gapPx = 49))
        // 自定义阈值同样生效
        assertTrue(isChatNearTail(gapPx = 64, nearTailThresholdPx = 72))
    }

    @Test
    fun scrollBackButtonOnlyAppearsWhenFarFromTail() {
        assertFalse(isChatFarFromTail(gapPx = 100))
        assertTrue(isChatFarFromTail(gapPx = 101))
        assertTrue(isChatFarFromTail(gapPx = 800))
    }

    @Test
    fun downwardUserPreScrollImmediatelyDetachesFollow() {
        assertTrue(shouldDetachFollowOnPreScroll(availableY = 1f, isUserInput = true, canScroll = true))
        assertFalse(shouldDetachFollowOnPreScroll(availableY = 12f, isUserInput = false, canScroll = true))
        assertFalse(shouldDetachFollowOnPreScroll(availableY = -12f, isUserInput = true, canScroll = true))
        assertFalse(shouldDetachFollowOnPreScroll(availableY = 0f, isUserInput = true, canScroll = true))
        assertFalse(shouldDetachFollowOnPreScroll(availableY = 12f, isUserInput = true, canScroll = false))
    }

    @Test
    fun distanceToChatBottomAccountsForAfterContentPaddingAndMissingTail() {
        assertEquals(
            0,
            distanceToChatBottomPx(
                totalItemsCount = 10,
                lastVisibleIndex = 9,
                lastVisibleEndOffset = 920,
                viewportEndOffset = 960,
                canScrollForward = false,
                afterContentPadding = 40,
            ),
        )
        assertEquals(
            100,
            distanceToChatBottomPx(
                totalItemsCount = 10,
                lastVisibleIndex = 9,
                lastVisibleEndOffset = 1020,
                viewportEndOffset = 960,
                canScrollForward = true,
                afterContentPadding = 40,
            ),
        )
        assertEquals(
            Int.MAX_VALUE,
            distanceToChatBottomPx(
                totalItemsCount = 10,
                lastVisibleIndex = 7,
                lastVisibleEndOffset = 960,
                viewportEndOffset = 960,
                canScrollForward = true,
                afterContentPadding = 40,
            ),
        )
    }

    @Test
    fun bottomThresholdAndSettleReattachOnlyWhenUserDraggedBackToBottom() {
        assertTrue(
            isWithinChatBottomThreshold(
                totalItemsCount = 10,
                lastVisibleIndex = 9,
                lastVisibleEndOffset = 944,
                viewportEndOffset = 960,
                canScrollForward = true,
                afterContentPadding = 40,
                thresholdPx = 24,
            ),
        )
        assertFalse(
            isWithinChatBottomThreshold(
                totalItemsCount = 10,
                lastVisibleIndex = 9,
                lastVisibleEndOffset = 945,
                viewportEndOffset = 960,
                canScrollForward = true,
                afterContentPadding = 40,
                thresholdPx = 24,
            ),
        )
        assertTrue(
            shouldReattachFollowOnSettle(
                followBottom = false,
                isScrollInProgress = false,
                suppressFollow = false,
                loadingEarlier = false,
                userDraggedTowardBottom = true,
                withinBottomThreshold = true,
            ),
        )
        assertFalse(
            shouldReattachFollowOnSettle(
                followBottom = false,
                isScrollInProgress = false,
                suppressFollow = false,
                loadingEarlier = false,
                userDraggedTowardBottom = false,
                withinBottomThreshold = true,
            ),
        )
        assertFalse(
            shouldReattachFollowOnSettle(
                followBottom = false,
                isScrollInProgress = true,
                suppressFollow = false,
                loadingEarlier = false,
                userDraggedTowardBottom = true,
                withinBottomThreshold = true,
            ),
        )
    }

    @Test
    fun imeViewportShrinkOnlyScrollsWhenFollowingBottom() {
        assertEquals(
            320f,
            viewportShrinkScrollDeltaPx(
                previousHeightPx = 1200,
                currentHeightPx = 880,
                initialPositioned = true,
                followBottom = true,
            ),
            0.001f,
        )
        assertEquals(
            0f,
            viewportShrinkScrollDeltaPx(
                previousHeightPx = 1200,
                currentHeightPx = 880,
                initialPositioned = true,
                followBottom = false,
            ),
            0.001f,
        )
        assertEquals(
            0f,
            viewportShrinkScrollDeltaPx(
                previousHeightPx = 880,
                currentHeightPx = 1200,
                initialPositioned = true,
                followBottom = true,
            ),
            0.001f,
        )
    }

    @Test
    fun prependedAnchorIndexPreservesMessagePositionWithAndWithoutEarlierHeader() {
        val updatedKeys = listOf("m1", "m2", "m3", "m4", "m5")
        assertEquals(
            4,
            computePrependedAnchorIndex(
                anchorKey = "m4",
                updatedMessageKeys = updatedKeys,
                hasEarlierHeader = true,
                fallbackFirstVisibleIndex = 1,
                beforeTotalCount = 3,
                afterTotalCount = 6,
            ),
        )
        assertEquals(
            3,
            computePrependedAnchorIndex(
                anchorKey = "m4",
                updatedMessageKeys = updatedKeys,
                hasEarlierHeader = false,
                fallbackFirstVisibleIndex = 1,
                beforeTotalCount = 3,
                afterTotalCount = 5,
            ),
        )
        assertEquals(
            4,
            computePrependedAnchorIndex(
                anchorKey = "missing",
                updatedMessageKeys = updatedKeys,
                hasEarlierHeader = true,
                fallbackFirstVisibleIndex = 1,
                beforeTotalCount = 3,
                afterTotalCount = 6,
            ),
        )
    }

    @Test
    fun autoLoadEarlierPreventsRetriggerForSameOldestMessageAndRequiresDetachedScroll() {
        assertTrue(
            shouldAutoLoadEarlier(
                initialPositioned = true,
                hasMore = true,
                loadingEarlier = false,
                suppressFollow = false,
                followBottom = false,
                firstVisibleIndex = 0,
                firstVisibleOffset = 12,
                oldestMessageId = "msg-20",
                lastAttemptedOldestId = "",
            ),
        )
        assertFalse(
            shouldAutoLoadEarlier(
                initialPositioned = true,
                hasMore = true,
                loadingEarlier = false,
                suppressFollow = false,
                followBottom = true,
                firstVisibleIndex = 0,
                firstVisibleOffset = 0,
                oldestMessageId = "msg-20",
                lastAttemptedOldestId = "",
            ),
        )
        assertFalse(
            shouldAutoLoadEarlier(
                initialPositioned = true,
                hasMore = true,
                loadingEarlier = false,
                suppressFollow = false,
                followBottom = false,
                firstVisibleIndex = 0,
                firstVisibleOffset = 0,
                oldestMessageId = "msg-20",
                lastAttemptedOldestId = "msg-20",
            ),
        )
    }

    @Test
    fun scrollToBottomPillHidesWhenShortOrAtBottomAndSwitchesToLatestReply() {
        // Short conversation (< 1 screen, cannot scroll forward) never shows the pill.
        assertEquals(
            ScrollToBottomPillMode.Hidden,
            resolveScrollToBottomPillMode(
                initialPositioned = true,
                followBottom = false,
                canScrollForward = false,
                distanceToBottomPx = 0,
                streaming = false,
                hasUnreadReply = false,
            ),
        )
        // Pinned to bottom never shows the pill.
        assertEquals(
            ScrollToBottomPillMode.Hidden,
            resolveScrollToBottomPillMode(
                initialPositioned = true,
                followBottom = true,
                canScrollForward = true,
                distanceToBottomPx = 300,
                streaming = true,
                hasUnreadReply = true,
            ),
        )
        // Scrolled up while idle shows "回到底部".
        val backMode = resolveScrollToBottomPillMode(
            initialPositioned = true,
            followBottom = false,
            canScrollForward = true,
            distanceToBottomPx = 220,
            streaming = false,
            hasUnreadReply = false,
        )
        assertEquals(ScrollToBottomPillMode.BackToBottom, backMode)
        assertEquals("回到底部", scrollToBottomPillLabel(backMode))

        // Streaming while away shows "最新回复".
        val streamingMode = resolveScrollToBottomPillMode(
            initialPositioned = true,
            followBottom = false,
            canScrollForward = true,
            distanceToBottomPx = 220,
            streaming = true,
            hasUnreadReply = false,
        )
        assertEquals(ScrollToBottomPillMode.LatestReply, streamingMode)
        assertEquals("最新回复", scrollToBottomPillLabel(streamingMode))

        // Newly arrived reply while away shows "最新回复".
        val unreadMode = resolveScrollToBottomPillMode(
            initialPositioned = true,
            followBottom = false,
            canScrollForward = true,
            distanceToBottomPx = 220,
            streaming = false,
            hasUnreadReply = true,
        )
        assertEquals(ScrollToBottomPillMode.LatestReply, unreadMode)
        assertEquals("最新回复", scrollToBottomPillLabel(unreadMode))
    }
}
