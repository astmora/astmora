import { useState } from "react";
import { KeyRound, Plus, Trash2 } from "lucide-react";
import type { ApiAssertion, ApiExtractor, ApiKeyValue } from "@/types";

export function KvEditorTable({
  rows,
  onChange,
  presetAction,
}: {
  rows: ApiKeyValue[];
  onChange: (rows: ApiKeyValue[]) => void;
  presetAction?: { label: string; onAdd: () => void };
}) {
  return (
    <div className="space-y-2">
      {rows.map((row, idx) => (
        <div key={idx} className="grid grid-cols-12 gap-2 items-center">
          <input
            type="checkbox"
            checked={row.enabled}
            onChange={(e) =>
              onChange(rows.map((r, i) => (i === idx ? { ...r, enabled: e.target.checked } : r)))
            }
            className="col-span-1 h-4 w-4 accent-[var(--accent)]"
          />
          <input
            value={row.key}
            onChange={(e) =>
              onChange(rows.map((r, i) => (i === idx ? { ...r, key: e.target.value } : r)))
            }
            placeholder="Key"
            className="col-span-4 studio-input !h-8 font-mono !text-[12px]"
          />
          <input
            value={row.value}
            onChange={(e) =>
              onChange(rows.map((r, i) => (i === idx ? { ...r, value: e.target.value } : r)))
            }
            placeholder="Value (支持 {{var}})"
            className="col-span-6 studio-input !h-8 font-mono !text-[12px]"
          />
          <button
            type="button"
            onClick={() => onChange(rows.filter((_, i) => i !== idx))}
            className="col-span-1 p-1.5 text-rose-600 hover:bg-rose-500/10 rounded"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        </div>
      ))}
      <div className="flex items-center gap-2 pt-1">
        <button
          type="button"
          onClick={() => onChange([...rows, { key: "", value: "", enabled: true, description: "" }])}
          className="studio-btn-secondary !h-7 !text-[11.5px]"
        >
          <Plus className="w-3 h-3" />
          添加参数行
        </button>
        {presetAction && (
          <button
            type="button"
            onClick={presetAction.onAdd}
            className="studio-btn-ghost !h-7 !text-[11.5px]"
          >
            {presetAction.label}
          </button>
        )}
      </div>
    </div>
  );
}

export function AssertionsEditor({
  assertions,
  onChange,
}: {
  assertions: ApiAssertion[];
  onChange: (next: ApiAssertion[]) => void;
}) {
  return (
    <div className="space-y-2">
      {assertions.map((a, idx) => (
        <div key={a.id} className="grid grid-cols-12 gap-2 items-center">
          <input
            type="checkbox"
            checked={a.enabled}
            onChange={(e) =>
              onChange(
                assertions.map((x, i) => (i === idx ? { ...x, enabled: e.target.checked } : x))
              )
            }
            className="col-span-1 h-4 w-4 accent-[var(--accent)]"
          />
          <select
            value={a.kind}
            onChange={(e) =>
              onChange(assertions.map((x, i) => (i === idx ? { ...x, kind: e.target.value } : x)))
            }
            className="col-span-4 studio-select !h-8 !text-[12px]"
          >
            <option value="status_2xx">状态码 2xx 成功</option>
            <option value="status_equals">状态码等于</option>
            <option value="json_path_exists">JSONPath 存在且非空</option>
            <option value="json_path_equals">JSONPath 等于预期值</option>
            <option value="body_contains">响应正文包含文本</option>
            <option value="response_time_lt">响应耗时小于 (ms)</option>
          </select>
          <input
            value={a.target}
            disabled={a.kind !== "json_path_exists" && a.kind !== "json_path_equals"}
            onChange={(e) =>
              onChange(assertions.map((x, i) => (i === idx ? { ...x, target: e.target.value } : x)))
            }
            placeholder="$.data.id"
            className="col-span-3 studio-input !h-8 font-mono !text-[12px] disabled:opacity-40"
          />
          <input
            value={a.expected}
            disabled={a.kind === "status_2xx" || a.kind === "json_path_exists"}
            onChange={(e) =>
              onChange(
                assertions.map((x, i) => (i === idx ? { ...x, expected: e.target.value } : x))
              )
            }
            placeholder="期望值"
            className="col-span-3 studio-input !h-8 font-mono !text-[12px] disabled:opacity-40"
          />
          <button
            type="button"
            onClick={() => onChange(assertions.filter((_, i) => i !== idx))}
            className="col-span-1 p-1.5 text-rose-600 hover:bg-rose-500/10 rounded"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        </div>
      ))}
      <button
        type="button"
        onClick={() =>
          onChange([
            ...assertions,
            {
              id: `asrt-${Date.now().toString(36)}`,
              kind: "json_path_equals",
              target: "$.ok",
              expected: "true",
              enabled: true,
            },
          ])
        }
        className="studio-btn-secondary !h-7 !text-[11.5px]"
      >
        <Plus className="w-3 h-3" />
        添加断言规则
      </button>
    </div>
  );
}

export function ExtractorsEditor({
  extractors,
  onChange,
}: {
  extractors: ApiExtractor[];
  onChange: (next: ApiExtractor[]) => void;
}) {
  return (
    <div className="space-y-2">
      {extractors.map((ex, idx) => (
        <div key={ex.id} className="grid grid-cols-12 gap-2 items-center">
          <input
            type="checkbox"
            checked={ex.enabled}
            onChange={(e) =>
              onChange(
                extractors.map((x, i) => (i === idx ? { ...x, enabled: e.target.checked } : x))
              )
            }
            className="col-span-1 h-4 w-4 accent-[var(--accent)]"
          />
          <input
            value={ex.varName}
            onChange={(e) =>
              onChange(extractors.map((x, i) => (i === idx ? { ...x, varName: e.target.value } : x)))
            }
            placeholder="变量名 (如 token)"
            className="col-span-3 studio-input !h-8 font-mono !text-[12px]"
          />
          <select
            value={ex.source}
            onChange={(e) =>
              onChange(extractors.map((x, i) => (i === idx ? { ...x, source: e.target.value } : x)))
            }
            className="col-span-3 studio-select !h-8 !text-[12px]"
          >
            <option value="json_path">JSON Body (JSONPath)</option>
            <option value="header">Response Header</option>
          </select>
          <input
            value={ex.expression}
            onChange={(e) =>
              onChange(
                extractors.map((x, i) => (i === idx ? { ...x, expression: e.target.value } : x))
              )
            }
            placeholder={ex.source === "header" ? "x-request-id" : "$.data.token"}
            className="col-span-4 studio-input !h-8 font-mono !text-[12px]"
          />
          <button
            type="button"
            onClick={() => onChange(extractors.filter((_, i) => i !== idx))}
            className="col-span-1 p-1.5 text-rose-600 hover:bg-rose-500/10 rounded"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        </div>
      ))}
      <button
        type="button"
        onClick={() =>
          onChange([
            ...extractors,
            {
              id: `ext-${Date.now().toString(36)}`,
              varName: "extractedId",
              source: "json_path",
              expression: "$.id",
              enabled: true,
            },
          ])
        }
        className="studio-btn-secondary !h-7 !text-[11.5px]"
      >
        <Plus className="w-3 h-3" />
        添加变量提取器
      </button>
    </div>
  );
}

export function ApiAuthHelperPanel({
  headers,
  onApplyHeader,
}: {
  headers: ApiKeyValue[];
  onApplyHeader: (key: string, value: string | null) => void;
}) {
  const existingAuth = headers.find((h) => h.key.toLowerCase() === "authorization")?.value || "";
  const [authType, setAuthType] = useState<"bearer" | "basic" | "apikey">(() =>
    existingAuth.startsWith("Basic ") ? "basic" : "bearer"
  );
  const [bearerToken, setBearerToken] = useState(() =>
    existingAuth.startsWith("Bearer ") ? existingAuth.slice(7) : "{{token}}"
  );
  const [basicUser, setBasicUser] = useState("");
  const [basicPass, setBasicPass] = useState("");
  const [apiKeyName, setApiKeyName] = useState("X-API-Key");
  const [apiKeyVal, setApiKeyVal] = useState("{{apiKey}}");

  return (
    <div className="space-y-3 text-[12px]">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <KeyRound className="w-4 h-4 text-[var(--accent)]" />
          <span className="font-semibold">鉴权头快捷生成（自动同步至 Headers，支持 &#123;&#123;环境变量&#125;&#125;）</span>
        </div>
        <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[11.5px]">
          {[
            { id: "bearer" as const, label: "Bearer Token" },
            { id: "basic" as const, label: "Basic Auth" },
            { id: "apikey" as const, label: "API Key Header" },
          ].map((m) => (
            <button
              key={m.id}
              type="button"
              onClick={() => setAuthType(m.id)}
              className={`px-2.5 py-0.5 rounded-md transition ${
                authType === m.id
                  ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                  : "text-[var(--muted)]"
              }`}
            >
              {m.label}
            </button>
          ))}
        </div>
      </div>

      {authType === "bearer" && (
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={bearerToken}
            onChange={(e) => setBearerToken(e.target.value)}
            placeholder="输入 Token 或 {{accessToken}}"
            className="studio-input flex-1 min-w-[240px] font-mono"
          />
          <button
            type="button"
            onClick={() => onApplyHeader("Authorization", `Bearer ${bearerToken.trim()}`)}
            className="studio-btn-primary !h-8"
          >
            注入 Bearer Header
          </button>
          {existingAuth && (
            <button
              type="button"
              onClick={() => onApplyHeader("Authorization", null)}
              className="studio-btn-ghost !h-8 text-rose-600 dark:text-rose-400"
            >
              清除鉴权头
            </button>
          )}
        </div>
      )}

      {authType === "basic" && (
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={basicUser}
            onChange={(e) => setBasicUser(e.target.value)}
            placeholder="用户名"
            className="studio-input flex-1 min-w-[140px]"
          />
          <input
            type="password"
            value={basicPass}
            onChange={(e) => setBasicPass(e.target.value)}
            placeholder="密码"
            className="studio-input flex-1 min-w-[140px]"
          />
          <button
            type="button"
            onClick={() => {
              const encoded = btoa(`${basicUser}:${basicPass}`);
              onApplyHeader("Authorization", `Basic ${encoded}`);
            }}
            className="studio-btn-primary !h-8"
          >
            生成 Basic Header
          </button>
        </div>
      )}

      {authType === "apikey" && (
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={apiKeyName}
            onChange={(e) => setApiKeyName(e.target.value)}
            placeholder="Header 名称 (如 X-API-Key)"
            className="studio-input w-48 font-mono"
          />
          <input
            value={apiKeyVal}
            onChange={(e) => setApiKeyVal(e.target.value)}
            placeholder="Key 值或 {{apiKey}}"
            className="studio-input flex-1 min-w-[200px] font-mono"
          />
          <button
            type="button"
            onClick={() => {
              if (apiKeyName.trim()) onApplyHeader(apiKeyName.trim(), apiKeyVal.trim());
            }}
            className="studio-btn-primary !h-8"
          >
            写入 Header
          </button>
        </div>
      )}
    </div>
  );
}
