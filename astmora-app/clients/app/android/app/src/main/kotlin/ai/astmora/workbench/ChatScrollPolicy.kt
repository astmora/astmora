package ai.astmora.workbench

internal enum class ChatScrollAction {
    None,
    JumpToLatest,
    FollowLatestImmediately,
    AnimateToLatest,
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
