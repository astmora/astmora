/**
 * Project Group Chat Dock cross-project stale-content guard (工单 #79).
 *
 * 背景：Dock 的 `groupId` 来自 project-snapshot 数据，切换器只改 URL 参数，snapshot
 * 的 staleTime/refetch 窗口期内 Dock 仍持有旧 `project` prop，导致「新项目页头 + 旧项目
 * 群聊」的上下文撕裂。本模块把「该不该渲染聊天主体」收敛为可单测的纯函数。
 */

export type ChatDockProjectLike = {
  id: string
  chat_group_id?: string | null
}

/**
 * 是否应该挂起聊天主体渲染（切换窗口期）。
 * - routeProjectId 为空 → 未进项目，不渲染 dock；
 * - project prop 与路由项目不一致 → 快照未就绪，必须挂起（这是 #79 的核心守卫）；
 * - 一致 → 正常渲染（groupId 为空则由 Dock 自身进入「项目群配置」空态）。
 */
export function shouldSuspendChatDock(
  project: ChatDockProjectLike | null,
  routeProjectId: string | null | undefined,
): boolean {
  if (!routeProjectId) return true
  if (!project) return true
  return project.id !== routeProjectId
}

/**
 * 「聊天主体可用」= 项目与路由一致且已绑定群聊（否则渲染配置空态）。
 */
export function chatDockGroupReady(
  project: ChatDockProjectLike | null,
  routeProjectId: string | null | undefined,
): boolean {
  if (shouldSuspendChatDock(project, routeProjectId)) return false
  return Boolean(project?.chat_group_id?.trim())
}
