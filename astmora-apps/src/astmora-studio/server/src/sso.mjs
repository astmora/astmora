import crypto from "node:crypto";
import { httpErr } from "./repo.mjs";

const SSO_MAX_SKEW_SECS = 300;

function decodeHeaderValue(raw) {
  const s = String(raw || "").trim();
  if (!s) return "";
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

function getHeader(req, name) {
  const v = req.headers[name.toLowerCase()];
  if (Array.isArray(v)) return String(v[0] || "").trim();
  return String(v || "").trim();
}

export function computeSsoSignature(secret, pluginId, ts, userId, handle, role, relation) {
  const payload = `${ts}\n${pluginId}\n${userId}\n${handle}\n${role}\n${relation}`;
  return crypto.createHmac("sha256", secret).update(payload, "utf8").digest("hex");
}

function isLoopbackAddress(addr) {
  const ip = String(addr || "").trim().toLowerCase();
  return ip === "127.0.0.1" || ip === "::1" || ip === "::ffff:127.0.0.1";
}

function timingSafeHexEqual(a, b) {
  const sa = String(a || "").trim().toLowerCase();
  const sb = String(b || "").trim().toLowerCase();
  if (!sa || sa.length !== sb.length) return false;
  try {
    return crypto.timingSafeEqual(Buffer.from(sa, "utf8"), Buffer.from(sb, "utf8"));
  } catch {
    return false;
  }
}

/**
 * Resolves the authenticated Studio actor from Astmora Private App Gateway / Desktop Proxy
 * HMAC-SHA256 signed `X-Astmora-*` SSO headers, falling back to `repo.localActor(wsId)` only
 * when no SSO headers are present (direct local CLI/RPC or standalone dev mode).
 */
export function resolveRequestActor(req, repo, workspaceId) {
  const wsId = workspaceId || repo.defaultWorkspaceId();
  const ssoSecret = String(process.env.ASTMORA_APP_SSO_SECRET || "").trim();
  const pluginId = String(process.env.ASTMORA_PLUGIN_ID || "astmora-studio").trim() || "astmora-studio";

  const userId = getHeader(req, "x-astmora-user-id");
  const handle = getHeader(req, "x-astmora-user-handle");
  const displayName = decodeHeaderValue(getHeader(req, "x-astmora-user-name"));
  const avatarUrl = getHeader(req, "x-astmora-user-avatar");
  const nodeId = getHeader(req, "x-astmora-node-id");
  const deviceName = decodeHeaderValue(getHeader(req, "x-astmora-device-name"));
  const relation = (getHeader(req, "x-astmora-user-relation") || "member").toLowerCase();
  const headerRole = (getHeader(req, "x-astmora-user-role") || "member").toLowerCase();
  const tsRaw = getHeader(req, "x-astmora-auth-ts");
  const sig = getHeader(req, "x-astmora-auth-sig");

  const hasAnySsoHeader = Boolean(
    userId ||
      handle ||
      displayName ||
      avatarUrl ||
      tsRaw ||
      sig ||
      getHeader(req, "x-astmora-user-role") ||
      getHeader(req, "x-astmora-user-relation")
  );

  if (!hasAnySsoHeader) {
    const requireSso = String(process.env.ASTMORA_STUDIO_REQUIRE_SSO || "").trim() === "1";
    const remoteAddr = req.socket?.remoteAddress || "";
    const nonLoopbackWithSecret = Boolean(ssoSecret && remoteAddr && !isLoopbackAddress(remoteAddr));
    if (requireSso || nonLoopbackWithSecret) {
      throw httpErr(401, "协作模式拒绝无签名身份请求，请通过 Astmora 网关免登访问");
    }
    return repo.localActor(wsId);
  }

  if (!userId) {
    throw httpErr(401, "无效的 Astmora 免登请求（缺少用户标识）");
  }

  if (!ssoSecret) {
    throw httpErr(401, "服务端未配置 ASTMORA_APP_SSO_SECRET，拒绝未签名的免登请求头");
  }

  const ts = Number.parseInt(tsRaw, 10);
  if (!Number.isFinite(ts)) {
    throw httpErr(401, "无效的 Astmora 免登时间戳");
  }
  const nowSec = Math.floor(Date.now() / 1000);
  if (Math.abs(nowSec - ts) > SSO_MAX_SKEW_SECS) {
    throw httpErr(401, "Astmora 免登签名已过期，请刷新页面重试");
  }
  const expectedSig = computeSsoSignature(
    ssoSecret,
    pluginId,
    String(ts),
    userId,
    handle,
    headerRole,
    relation
  );
  if (!timingSafeHexEqual(sig, expectedSig)) {
    throw httpErr(401, "Astmora 免登签名校验失败");
  }

  const member = repo.upsertSsoMember(wsId, {
    id: userId,
    handle: handle || userId,
    displayName: displayName || handle || userId,
    avatarUrl,
    relation,
    defaultRole: headerRole,
    lastDevice: deviceName || nodeId.slice(0, 12) || "astmora",
  });

  const role = member.role;
  return {
    actorType: "human",
    actorId: member.id,
    actorName: member.displayName || member.handle,
    handle: member.handle,
    avatarUrl: member.avatarUrl || "",
    workspaceId: wsId,
    role,
    relation: member.relation,
    lastDevice: member.lastDevice,
    ssoAuthenticated: true,
    canWrite: role !== "viewer" && role !== "guest",
    canAdmin: role === "owner" || role === "admin",
    agentRunId: null,
  };
}
