import { notifyToast } from "@/stores/feedbackStore";

export interface StudioLiveContextPayload {
  subtitle?: string;
  details: Record<string, string>;
}

export interface AgentDispatchRequest {
  prompt: string;
  label?: string;
  mode?: "send" | "insert";
}

export interface AgentDispatchResult {
  channel: "astmora-host" | "clipboard";
}

let lastContextHash = "";

export function isEmbeddedInAstmora(): boolean {
  return typeof window !== "undefined" && Boolean(window.parent && window.parent !== window);
}

/**
 * Push live user focus (current project, epic, PRD block, canvas screen, selected element)
 * into Astmora's host PageContext so the sidebar/chat AI always sees what the user sees.
 */
export function publishStudioContext(payload: StudioLiveContextPayload): void {
  if (!isEmbeddedInAstmora()) return;
  const serialized = JSON.stringify(payload);
  if (serialized === lastContextHash) return;
  lastContextHash = serialized;
  try {
    window.parent.postMessage(
      {
        type: "astmora:studio:context",
        subtitle: payload.subtitle || "",
        details: payload.details,
      },
      "*"
    );
  } catch {
    // ignore cross-origin transient error
  }
}

/**
 * Dispatch an interactive AI collaboration instruction directly to Astmora's host Agent
 * when embedded inside Astmora; gracefully falls back to clipboard when opened standalone.
 */
export async function dispatchAgentPrompt(
  req: AgentDispatchRequest
): Promise<AgentDispatchResult> {
  const prompt = req.prompt.trim();
  const label = req.label?.trim() || "已派发给 Astmora 智能体";
  const mode = req.mode ?? "send";

  if (isEmbeddedInAstmora()) {
    const requestId = `req_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 7)}`;
    const acked = await new Promise<boolean>((resolve) => {
      let done = false;
      const finish = (ok: boolean) => {
        if (done) return;
        done = true;
        window.removeEventListener("message", onAck);
        clearTimeout(timer);
        resolve(ok);
      };
      const onAck = (ev: MessageEvent) => {
        if (ev.source !== window.parent) return;
        const d = ev.data as { type?: string; requestId?: string; ok?: boolean } | null;
        if (d?.type === "astmora:agent:dispatched" && d.requestId === requestId) {
          finish(Boolean(d.ok));
        }
      };
      const timer = setTimeout(() => finish(false), 320);
      window.addEventListener("message", onAck);
      try {
        window.parent.postMessage(
          {
            type: "astmora:agent:dispatch",
            requestId,
            prompt,
            label,
            mode,
          },
          "*"
        );
      } catch {
        finish(false);
      }
    });

    if (acked) {
      notifyToast(`${label}（实时协作已直连 Astmora，完成后画布与文档将自动刷新）`, "success");
      return { channel: "astmora-host" };
    }
  }

  // Standalone browser mode fallback
  try {
    await navigator.clipboard?.writeText(prompt);
    notifyToast(`${label}（独立浏览模式：已复制协同指令到剪贴板，粘贴到 Astmora 对话框即可执行）`, "info");
  } catch {
    notifyToast("无法访问剪贴板，请在 Astmora 工作台内打开以启用一键直连 AI", "warning");
  }
  return { channel: "clipboard" };
}
