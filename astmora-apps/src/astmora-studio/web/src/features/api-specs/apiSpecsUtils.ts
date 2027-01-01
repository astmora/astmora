import { resolveApiUrl } from "@/lib/apiClient";
import type { ApiKeyValue, ApiRequest } from "@/types";

export function buildCurlCommand(req: ApiRequest, baseUrl?: string): string {
  const resolved = req.url.startsWith("http")
    ? req.url
    : `${(baseUrl || "http://127.0.0.1:3740").replace(/\/$/, "")}${
        req.url.startsWith("/") ? "" : "/"
      }${req.url}`;
  const qs = req.queryParams
    .filter((p) => p.enabled && p.key.trim())
    .map((p) => `${encodeURIComponent(p.key)}=${encodeURIComponent(p.value)}`)
    .join("&");
  const fullUrl = qs ? `${resolved}${resolved.includes("?") ? "&" : "?"}${qs}` : resolved;
  const parts = [`curl -X ${req.method} '${fullUrl}'`];
  for (const h of req.headers.filter((x) => x.enabled && x.key.trim())) {
    parts.push(`  -H '${h.key}: ${h.value}'`);
  }
  if (req.bodyType !== "none" && req.bodyContent.trim()) {
    parts.push(`  -d '${req.bodyContent.replace(/'/g, "'\\''")}'`);
  }
  return parts.join(" \\\n");
}

export function tokenizeShellArgs(input: string): string[] {
  const cleaned = input.replace(/\\\r?\n/g, " ");
  const tokens: string[] = [];
  let cur = "";
  let quote: "'" | '"' | null = null;
  let escaping = false;

  for (let i = 0; i < cleaned.length; i += 1) {
    const ch = cleaned[i];
    if (escaping) {
      cur += ch;
      escaping = false;
      continue;
    }
    if (quote === "'") {
      if (ch === "'") quote = null;
      else cur += ch;
      continue;
    }
    if (quote === '"') {
      if (ch === "\\") {
        escaping = true;
      } else if (ch === '"') {
        quote = null;
      } else {
        cur += ch;
      }
      continue;
    }
    if (ch === "\\") {
      escaping = true;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      continue;
    }
    if (/\s/.test(ch)) {
      if (cur.length > 0) {
        tokens.push(cur);
        cur = "";
      }
      continue;
    }
    cur += ch;
  }
  if (cur.length > 0) tokens.push(cur);
  return tokens;
}

export function parseCurlCommand(raw: string): {
  method: string;
  url: string;
  headers: ApiKeyValue[];
  queryParams: ApiKeyValue[];
  bodyType: ApiRequest["bodyType"];
  bodyContent: string;
} {
  const tokens = tokenizeShellArgs(raw.trim());
  let method = "";
  let forceGet = false;
  let rawUrl = "";
  const headers: ApiKeyValue[] = [];
  const dataParts: string[] = [];
  let formEncoded = false;

  for (let i = 0; i < tokens.length; i += 1) {
    const tok = tokens[i];
    if (i === 0 && tok.toLowerCase() === "curl") continue;
    if (tok === "-X" || tok === "--request") {
      method = (tokens[++i] || "GET").toUpperCase();
    } else if (tok.startsWith("-X") && tok.length > 2) {
      method = tok.slice(2).toUpperCase();
    } else if (tok === "-G" || tok === "--get") {
      forceGet = true;
    } else if (tok === "-H" || tok === "--header") {
      const h = tokens[++i] || "";
      const sep = h.indexOf(":");
      if (sep > 0) {
        headers.push({
          key: h.slice(0, sep).trim(),
          value: h.slice(sep + 1).trim(),
          enabled: true,
          description: "",
        });
      }
    } else if (
      tok === "-d" ||
      tok === "--data" ||
      tok === "--data-raw" ||
      tok === "--data-binary" ||
      tok === "--data-ascii"
    ) {
      dataParts.push(tokens[++i] ?? "");
    } else if (tok === "--data-urlencode") {
      formEncoded = true;
      dataParts.push(tokens[++i] ?? "");
    } else if (tok === "--url") {
      rawUrl = tokens[++i] ?? rawUrl;
    } else if (tok === "-u" || tok === "--user") {
      const creds = tokens[++i] ?? "";
      headers.push({
        key: "Authorization",
        value: `Basic ${btoa(creds)}`,
        enabled: true,
        description: "from -u",
      });
    } else if (!tok.startsWith("-") && !rawUrl && (/^https?:\/\//i.test(tok) || tok.startsWith("/"))) {
      rawUrl = tok;
    }
  }

  const queryParams: ApiKeyValue[] = [];
  let cleanUrl = rawUrl || "/api/health";
  const qIdx = cleanUrl.indexOf("?");
  if (qIdx >= 0) {
    const qs = cleanUrl.slice(qIdx + 1);
    cleanUrl = cleanUrl.slice(0, qIdx);
    const sp = new URLSearchParams(qs);
    sp.forEach((value, key) => {
      queryParams.push({ key, value, enabled: true, description: "" });
    });
  }

  const joinedData = dataParts.join("&");
  const finalMethod = forceGet ? "GET" : method || (joinedData ? "POST" : "GET");
  let bodyType: ApiRequest["bodyType"] = "none";
  let bodyContent = "";

  if (forceGet && joinedData) {
    const sp = new URLSearchParams(joinedData);
    sp.forEach((value, key) => queryParams.push({ key, value, enabled: true, description: "" }));
  } else if (joinedData) {
    const ct = headers.find((h) => h.key.toLowerCase() === "content-type")?.value.toLowerCase() || "";
    if (formEncoded || ct.includes("x-www-form-urlencoded")) {
      bodyType = "form-urlencoded";
    } else if (ct.includes("json") || /^\s*[{[]/.test(joinedData)) {
      bodyType = "json";
    } else {
      bodyType = "raw";
    }
    bodyContent = joinedData;
  }

  return { method: finalMethod, url: cleanUrl, headers, queryParams, bodyType, bodyContent };
}

export function synthesizeExampleFromSchema(
  schema: Record<string, unknown> | undefined,
  schemas: Record<string, Record<string, unknown>>,
  depth = 0
): unknown {
  if (!schema || depth > 5) return {};
  if (typeof schema.$ref === "string") {
    const refName = schema.$ref.split("/").pop() || "";
    return synthesizeExampleFromSchema(schemas[refName], schemas, depth + 1);
  }
  if (schema.example !== undefined) return schema.example;
  if (schema.default !== undefined) return schema.default;
  const typ = schema.type;
  if (typ === "object" || schema.properties) {
    const props = (schema.properties as Record<string, Record<string, unknown>>) || {};
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(props)) {
      out[k] = synthesizeExampleFromSchema(v, schemas, depth + 1);
    }
    return out;
  }
  if (typ === "array") {
    return [
      synthesizeExampleFromSchema(
        schema.items as Record<string, unknown> | undefined,
        schemas,
        depth + 1
      ),
    ];
  }
  if (typ === "integer" || typ === "number") return 0;
  if (typ === "boolean") return true;
  if (Array.isArray(schema.enum) && schema.enum.length > 0) return schema.enum[0];
  return "";
}

export function buildMockUrl(projectId: string, reqUrl: string): string {
  const clean = reqUrl
    .trim()
    .replace(/^\{\{baseUrl\}\}/, "")
    .replace(/^https?:\/\/[^/]+/, "")
    .replace(new RegExp(`^/?api/mock/${projectId}/?`), "")
    .replace(/^\/+/, "");
  return `${window.location.origin}${resolveApiUrl(`/api/mock/${projectId}/${clean || "mock-endpoint"}`)}`;
}
