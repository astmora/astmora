package ai.astmora.workbench

import org.junit.Assert.assertEquals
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
}
