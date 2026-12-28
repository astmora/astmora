import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  Check,
  ChevronDown,
  ChevronUp,
  Cloud,
  Cpu,
  Database,
  Eye,
  GitBranch,
  Hand,
  Mic,
  RefreshCw,
  SlidersHorizontal,
  Sparkles,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import {
  batchUpsertConfigItems,
  loadConfigCenter,
  upsertConfigItem,
  type CapabilityRunMode,
  type ConfigItemView,
  type UpsertConfigItemInput,
} from '@/api'
import { Input } from '@/components/ui/input'
import { Select } from '@/components/ui/select'
import {
  SYSTEM_CAPABILITIES_QUERY_KEY,
  useSystemCapabilities,
} from '@/lib/system-capabilities'

type CapabilityId =
  | 'voice'
  | 'decisionRouter'
  | 'embedding'
  | 'reranker'
  | 'screenVlm'
  | 'visualMotor'

const MODE_BADGE: Record<CapabilityRunMode, { label: string; tone: string }> = {
  cloud: { label: '云端 BYOK', tone: 'bg-sky-500/12 text-sky-600 dark:text-sky-400' },
  local: { label: '本地模型', tone: 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-400' },
  disabled: { label: '已关闭', tone: 'bg-muted text-muted-foreground' },
}

function readMapVal(map: Map<string, ConfigItemView>, key: string): string {
  const item = map.get(key)
  if (!item || !item.hasValue || item.isSecret) return ''
  return item.value
}

function hasStoredSecret(map: Map<string, ConfigItemView>, key: string): boolean {
  const item = map.get(key)
  return Boolean(item?.isSecret && item.hasValue)
}

export function EnhancedCapabilitiesCard() {
  const queryClient = useQueryClient()
  const capsQuery = useSystemCapabilities(false)
  const configQuery = useQuery({
    queryKey: ['config-center'],
    queryFn: () => loadConfigCenter(),
    staleTime: 10_000,
  })

  const [expanded, setExpanded] = useState<CapabilityId | null>(null)
  const [drafts, setDrafts] = useState<Record<string, string>>({})
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  const configMap = useMemo(() => {
    const map = new Map<string, ConfigItemView>()
    for (const item of configQuery.data?.items ?? []) {
      map.set(item.key, item)
    }
    return map
  }, [configQuery.data?.items])

  const invalidateAll = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: SYSTEM_CAPABILITIES_QUERY_KEY }),
      queryClient.invalidateQueries({ queryKey: ['config-center'] }),
    ])
  }

  const singleSave = useMutation({
    mutationFn: upsertConfigItem,
    onSuccess: async () => {
      setError('')
      setNotice('配置已保存并热生效')
      await invalidateAll()
    },
    onError: (err: Error) => setError(err.message),
  })

  const batchSave = useMutation({
    mutationFn: batchUpsertConfigItems,
    onSuccess: async () => {
      setError('')
      setNotice('增强能力配置已保存并立即生效')
      setDrafts({})
      await invalidateAll()
    },
    onError: (err: Error) => setError(err.message),
  })

  const snap = capsQuery.data
  const localModelsMode = snap?.localModelsMode ?? 'auto'
  const caps = snap?.capabilities

  function fieldValue(key: string, fallback = ''): string {
    if (Object.prototype.hasOwnProperty.call(drafts, key)) {
      return drafts[key]
    }
    return readMapVal(configMap, key) || fallback
  }

  function setField(key: string, value: string) {
    setDrafts((prev) => ({ ...prev, [key]: value }))
  }

  function saveItems(entries: Array<{ key: string; value: string; isSecret?: boolean }>) {
    const payload: UpsertConfigItemInput[] = entries.map((e) => ({
      key: e.key,
      value: e.value.trim(),
      category: 'capabilities',
      is_secret: e.isSecret,
      inject_env: true,
      enabled: true,
      preserve_secret_if_empty: true,
    }))
    batchSave.mutate(payload)
  }

  function handleToggleCloudOnly(nextMode: 'auto' | 'cloud_only') {
    singleSave.mutate({
      key: 'ASTMORA_LOCAL_MODELS_MODE',
      value: nextMode,
      category: 'capabilities',
      inject_env: true,
      enabled: true,
    })
  }

  function handleCapabilityToggle(
    id: CapabilityId,
    envKey: string,
    currentlyEnabled: boolean,
    isConfigured: boolean,
  ) {
    if (!currentlyEnabled && !isConfigured) {
      setExpanded(id)
      setError('')
      setNotice('请先填写云端 BYOK 或本地服务地址，点击「保存并生效」后自动开启')
      return
    }
    singleSave.mutate({
      key: envKey,
      value: currentlyEnabled ? 'false' : 'auto',
      category: 'capabilities',
      inject_env: true,
      enabled: true,
    })
  }

  const busy = singleSave.isPending || batchSave.isPending

  const rows: Array<{
    id: CapabilityId
    title: string
    desc: string
    fallbackNote: string
    icon: typeof Mic
    enabledKey: string
    enabled: boolean
    configured: boolean
    mode: CapabilityRunMode
    summary: string
    fields: Array<{
      key: string
      label: string
      placeholder: string
      isSecret?: boolean
      options?: Array<{ value: string; label: string }>
    }>
  }> = [
    {
      id: 'voice',
      title: '语音对话（ASR 识别 / TTS 播报）',
      desc: '支持任意 OpenAI 兼容云端语音 API（OpenAI / Groq / 硅基流动等）或自建流式语音服务；关闭后自动隐藏语音按钮。',
      fallbackNote: '纯文字对话完整可用',
      icon: Mic,
      enabledKey: 'ASTMORA_VOICE_ENABLED',
      enabled: Boolean(caps?.voice.enabled),
      configured: Boolean(caps?.voice.configured),
      mode: caps?.voice.mode ?? 'disabled',
      summary: caps?.voice.enabled
        ? [
            caps.voice.transport === 'http'
              ? '标准 HTTP 模式'
              : caps.voice.transport === 'stream_ws'
                ? '流式 WS (Silero VAD)'
                : '仅 TTS',
            caps.voice.asrModel,
            caps.voice.ttsModel,
          ]
            .filter(Boolean)
            .join(' · ')
        : '未配置或已关闭（主界面不显示语音入口）',
      fields: [
        {
          key: 'ASTMORA_ASR_ENDPOINT',
          label: 'ASR 接口地址',
          placeholder: '如 https://api.openai.com/v1/audio/transcriptions 或本地地址',
        },
        {
          key: 'ASTMORA_ASR_MODEL',
          label: 'ASR 模型',
          placeholder: '如 whisper-1 / FunAudioLLM/SenseVoiceSmall / qwen3-asr-1.7b',
        },
        {
          key: 'ASTMORA_ASR_API_KEY',
          label: 'ASR API Key',
          placeholder: hasStoredSecret(configMap, 'ASTMORA_ASR_API_KEY')
            ? '已保存（留空保持不变）'
            : '可选：云端 ASR Bearer Key',
          isSecret: true,
        },
        {
          key: 'ASTMORA_ASR_MODE',
          label: 'ASR 传输协议',
          placeholder: '',
          options: [
            { value: 'auto', label: '自动（云端走标准 HTTP，自建走流式 WS）' },
            { value: 'http', label: '标准 OpenAI HTTP（兼容 Whisper / 云端 API）' },
            { value: 'stream_ws', label: '自建流式 WebSocket（Silero VAD + 声纹）' },
          ],
        },
        {
          key: 'ASTMORA_TTS_ENDPOINT',
          label: 'TTS 接口地址',
          placeholder: '如 https://api.openai.com/v1/audio/speech 或本地地址',
        },
        {
          key: 'ASTMORA_TTS_MODEL',
          label: 'TTS 模型',
          placeholder: '如 tts-1 / gpt-4o-mini-tts / qwen3-tts-0.6b',
        },
        {
          key: 'ASTMORA_TTS_VOICE',
          label: 'TTS 音色',
          placeholder: '如 alloy / nova / Serena / Vivian',
        },
        {
          key: 'ASTMORA_TTS_API_KEY',
          label: 'TTS API Key',
          placeholder: hasStoredSecret(configMap, 'ASTMORA_TTS_API_KEY')
            ? '已保存（留空保持不变）'
            : '可选：云端 TTS Bearer Key',
          isSecret: true,
        },
        {
          key: 'ASTMORA_VOICE_FAST_LANE',
          label: '语音快通道策略',
          placeholder: '',
          options: [
            { value: 'greeting_only', label: '仅打招呼秒回，其余走完整主脑（推荐）' },
            { value: 'off', label: '关闭快通道（全部走完整主脑，最聪明）' },
            { value: 'chat', label: '闲聊走轻量快模型（延迟最低）' },
          ],
        },
        {
          key: 'ASTMORA_VOICE_REASONING_EFFORT',
          label: '语音主脑思考强度',
          placeholder: '',
          options: [
            { value: 'low', label: '低（平衡速度与理解力，推荐）' },
            { value: 'medium', label: '中（更强推理）' },
            { value: 'inherit', label: '沿用智能体默认思考强度' },
            { value: 'none', label: '关闭思考（极速但较弱）' },
          ],
        },
      ],
    },
    {
      id: 'decisionRouter',
      title: '前置意图决策路由（SystemOne）',
      desc: '可选轻量分类模型，在每轮对话前做闲聊/短任务/规划分流与风险预检。',
      fallbackNote: '关闭后自动退回 0-token 内置规则',
      icon: GitBranch,
      enabledKey: 'ASTMORA_DECISION_ROUTER_ENABLED',
      enabled: Boolean(caps?.decisionRouter.enabled),
      configured: Boolean(caps?.decisionRouter.configured),
      mode: caps?.decisionRouter.mode ?? 'disabled',
      summary: caps?.decisionRouter.enabled
        ? [caps.decisionRouter.endpointHost, caps.decisionRouter.model].filter(Boolean).join(' · ')
        : '关闭中（使用内置 0-token 路由规则）',
      fields: [
        {
          key: 'ASTMORA_DECISION_ROUTER_URL',
          label: '决策路由地址',
          placeholder: '如 http://127.0.0.1:8765/v1/systemone 或云端决策网关',
        },
        {
          key: 'ASTMORA_DECISION_ROUTER_MODEL',
          label: '模型标识（可选）',
          placeholder: '如 clef-flash',
        },
        {
          key: 'ASTMORA_DECISION_ROUTER_API_KEY',
          label: 'API Key（可选）',
          placeholder: hasStoredSecret(configMap, 'ASTMORA_DECISION_ROUTER_API_KEY')
            ? '已保存（留空保持不变）'
            : '托管决策网关密钥',
          isSecret: true,
        },
      ],
    },
    {
      id: 'embedding',
      title: '向量语义检索（Embedding）',
      desc: '提升长期记忆、知识库与技能搜索的跨语种语义召回率；支持 OpenAI / 硅基流动 / 本地服务。',
      fallbackNote: '关闭后自动使用内置 SQLite FTS5 检索',
      icon: Database,
      enabledKey: 'ASTMORA_EMBED_ENABLED',
      enabled: Boolean(caps?.embedding.enabled),
      configured: Boolean(caps?.embedding.configured),
      mode: caps?.embedding.mode ?? 'disabled',
      summary: caps?.embedding.enabled
        ? [caps.embedding.model, caps.embedding.endpointHost].filter(Boolean).join(' · ')
        : '关闭中（内置 SQLite FTS5 + BM25 正常工作）',
      fields: [
        {
          key: 'ASTMORA_EMBED_ENDPOINT',
          label: 'Embedding Base URL',
          placeholder: '如 https://api.openai.com/v1 或 http://127.0.0.1:11435/v1',
        },
        {
          key: 'ASTMORA_EMBED_MODEL',
          label: 'Embedding 模型',
          placeholder: '如 text-embedding-3-small / BAAI/bge-m3 / qwen3-embedding-4b',
        },
        {
          key: 'ASTMORA_EMBED_API_KEY',
          label: 'API Key（可选）',
          placeholder: hasStoredSecret(configMap, 'ASTMORA_EMBED_API_KEY')
            ? '已保存（留空保持不变）'
            : '云端 Embedding Bearer Key',
          isSecret: true,
        },
      ],
    },
    {
      id: 'reranker',
      title: '检索精排（Reranker）',
      desc: '对记忆和知识库召回的候选片段做 Cross-Encoder 二次打分重排。',
      fallbackNote: '关闭后自动跳过精排步骤',
      icon: Sparkles,
      enabledKey: 'ASTMORA_RERANK_ENABLED',
      enabled: Boolean(caps?.reranker.enabled),
      configured: Boolean(caps?.reranker.configured),
      mode: caps?.reranker.mode ?? 'disabled',
      summary: caps?.reranker.enabled
        ? [caps.reranker.model, caps.reranker.endpointHost].filter(Boolean).join(' · ')
        : '关闭中（直接使用初排结果）',
      fields: [
        {
          key: 'ASTMORA_RERANK_ENDPOINT',
          label: 'Rerank 接口地址',
          placeholder: '如 https://api.siliconflow.cn/v1 或 http://127.0.0.1:11438/v1',
        },
        {
          key: 'ASTMORA_RERANK_MODEL',
          label: 'Rerank 模型',
          placeholder: '如 BAAI/bge-reranker-v2-m3',
        },
        {
          key: 'ASTMORA_RERANK_API_KEY',
          label: 'API Key（可选）',
          placeholder: hasStoredSecret(configMap, 'ASTMORA_RERANK_API_KEY')
            ? '已保存（留空保持不变）'
            : '云端 Rerank Bearer Key',
          isSecret: true,
        },
      ],
    },
    {
      id: 'screenVlm',
      title: '独立视觉看屏与定位（Screen VLM）',
      desc: '用专用轻量 VLM 加速屏幕文字扫描与控件坐标定位；关闭时不探活本机端口，直接复用主 LLM 视觉。',
      fallbackNote: '关闭后自动使用主 LLM 多模态视觉',
      icon: Eye,
      enabledKey: 'ASTMORA_SCREEN_VLM_ENABLED',
      enabled: Boolean(caps?.screenVlm.enabled),
      configured: Boolean(caps?.screenVlm.configured),
      mode: caps?.screenVlm.mode ?? 'disabled',
      summary: caps?.screenVlm.enabled
        ? [caps.screenVlm.model, caps.screenVlm.endpointHost].filter(Boolean).join(' · ')
        : '关闭中（直接使用主 LLM 多模态视觉，零本地探活）',
      fields: [
        {
          key: 'ASTMORA_SCREEN_VLM_ENDPOINT',
          label: 'Screen VLM Base URL',
          placeholder: '如 http://127.0.0.1:11439/v1 或轻量云端多模态 /v1',
        },
        {
          key: 'ASTMORA_SCREEN_VLM_MODEL',
          label: 'Screen VLM 模型',
          placeholder: '如 Qwen3VL-4B-Instruct',
        },
        {
          key: 'ASTMORA_SCREEN_VLM_API_KEY',
          label: 'API Key（可选）',
          placeholder: hasStoredSecret(configMap, 'ASTMORA_SCREEN_VLM_API_KEY')
            ? '已保存（留空保持不变）'
            : '云端 VLM Bearer Key',
          isSecret: true,
        },
      ],
    },
    {
      id: 'visualMotor',
      title: '视觉-动作精细操控小脑（Visual-Motor）',
      desc: '仅用于极低延迟本地纯视觉滑块/时间轴拖拽；纯云端与常规桌面操控无需开启。',
      fallbackNote: '关闭后自动走无障碍树 + 云端规划',
      icon: Hand,
      enabledKey: 'ASTMORA_MOTOR_ENABLED',
      enabled: Boolean(caps?.visualMotor.enabled),
      configured: Boolean(caps?.visualMotor.configured),
      mode: caps?.visualMotor.mode ?? 'disabled',
      summary: caps?.visualMotor.enabled
        ? [caps.visualMotor.model, caps.visualMotor.endpointHost].filter(Boolean).join(' · ')
        : '关闭中（无障碍树 + 云端规划，零本地探活）',
      fields: [
        {
          key: 'ASTMORA_MOTOR_ENDPOINT',
          label: 'Visual-Motor Base URL',
          placeholder: '如 http://127.0.0.1:11440/v1',
        },
        {
          key: 'ASTMORA_MOTOR_MODEL',
          label: 'Visual-Motor 模型',
          placeholder: '如 OpenSkydive-9B-preview',
        },
        {
          key: 'ASTMORA_MOTOR_API_KEY',
          label: 'API Key（可选）',
          placeholder: hasStoredSecret(configMap, 'ASTMORA_MOTOR_API_KEY')
            ? '已保存（留空保持不变）'
            : '可选鉴权密钥',
          isSecret: true,
        },
      ],
    },
  ]

  return (
    <section
      className="space-y-3 rounded-xl border border-border bg-card p-4"
      aria-label="可选增强能力与本地模型"
    >
      <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
        <div className="min-w-0 flex-1 space-y-1">
          <h2 className="inline-flex items-center gap-1.5 text-sm font-medium text-foreground">
            <SlidersHorizontal size={14} strokeWidth={1.7} className="text-muted-foreground" />
            <span>可选增强能力（云端 BYOK / 本地模型开关）</span>
          </h2>
          <p className="text-xs leading-5 text-muted-foreground">
            只需配置上方 1 个主 LLM API Key 即可完整运行核心功能。以下增强能力默认按需开启，支持自带云端 API Key 或自建本地推理服务，修改后即时热生效。
          </p>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          <div className="inline-flex rounded-lg border border-border bg-muted/40 p-0.5 text-[11px]">
            <button
              type="button"
              disabled={busy}
              onClick={() => handleToggleCloudOnly('cloud_only')}
              className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 font-medium transition-colors ${
                localModelsMode === 'cloud_only'
                  ? 'bg-background text-foreground shadow-2xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Cloud size={11.5} />
              纯云端模式
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() => handleToggleCloudOnly('auto')}
              className={`inline-flex items-center gap-1 rounded-md px-2.5 py-1 font-medium transition-colors ${
                localModelsMode === 'auto'
                  ? 'bg-background text-foreground shadow-2xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Cpu size={11.5} />
              允许本地增强
            </button>
          </div>
          <button
            type="button"
            disabled={capsQuery.isFetching}
            onClick={() => void capsQuery.refetch()}
            title="刷新能力状态"
            className="inline-flex size-7 items-center justify-center rounded-lg border border-border text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
          >
            <RefreshCw size={12} className={capsQuery.isFetching ? 'animate-spin' : ''} />
          </button>
        </div>
      </div>

      {notice && (
        <div className="flex items-center gap-2 rounded-lg border border-border bg-muted/35 px-3 py-1.5 text-xs text-foreground">
          <Check size={12.5} className="shrink-0 text-status-online" />
          <span>{notice}</span>
        </div>
      )}
      {error && <p className="text-xs text-destructive">{error}</p>}

      <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-background/60">
        {rows.map((row) => {
          const Icon = row.icon
          const badge = MODE_BADGE[row.mode]
          const isOpen = expanded === row.id
          return (
            <div key={row.id} className="px-3.5 py-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <button
                  type="button"
                  onClick={() => setExpanded(isOpen ? null : row.id)}
                  className="flex min-w-0 flex-1 items-start gap-2.5 text-left"
                >
                  <div className="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-lg bg-muted/70 text-muted-foreground">
                    <Icon size={14} strokeWidth={1.65} />
                  </div>
                  <div className="min-w-0 flex-1 space-y-0.5">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-xs font-medium text-foreground">{row.title}</span>
                      <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${badge.tone}`}>
                        {badge.label}
                      </span>
                    </div>
                    <p className="truncate text-[11px] text-muted-foreground">{row.summary}</p>
                  </div>
                </button>

                <div className="flex shrink-0 items-center gap-2">
                  <button
                    type="button"
                    role="switch"
                    aria-checked={row.enabled}
                    disabled={busy}
                    onClick={() =>
                      handleCapabilityToggle(row.id, row.enabledKey, row.enabled, row.configured)
                    }
                    title={row.enabled ? '点击关闭此增强能力' : '点击启用（需已配置地址）'}
                    className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors disabled:opacity-50 ${
                      row.enabled ? 'bg-emerald-600' : 'bg-muted-foreground/30'
                    }`}
                  >
                    <span
                      className={`inline-block size-3.5 rounded-full bg-white shadow-xs transition-transform ${
                        row.enabled ? 'translate-x-4.5' : 'translate-x-0.5'
                      }`}
                    />
                  </button>
                  <button
                    type="button"
                    onClick={() => setExpanded(isOpen ? null : row.id)}
                    className="inline-flex h-6 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
                  >
                    <span>配置</span>
                    {isOpen ? <ChevronUp size={11} /> : <ChevronDown size={11} />}
                  </button>
                </div>
              </div>

              {isOpen && (
                <div className="mt-3 space-y-3 border-t border-border/70 pt-3">
                  <p className="text-[11px] leading-5 text-muted-foreground">
                    {row.desc}（降级策略：{row.fallbackNote}）
                  </p>
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                    {row.fields.map((field) => (
                      <label key={field.key} className="block space-y-1">
                        <span className="text-[11px] font-medium text-foreground/85">
                          {field.label}
                        </span>
                        {field.options ? (
                          <Select
                            value={
                              fieldValue(
                                field.key,
                                field.options[0]?.value ?? '',
                              )
                            }
                            onChange={(e) => setField(field.key, e.target.value)}
                            className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground"
                          >
                            {field.options.map((opt) => (
                              <option key={opt.value} value={opt.value}>
                                {opt.label}
                              </option>
                            ))}
                          </Select>
                        ) : (
                          <Input
                            type={field.isSecret ? 'password' : 'text'}
                            value={fieldValue(field.key)}
                            onChange={(e) => setField(field.key, e.target.value)}
                            placeholder={field.placeholder}
                            className="h-8 text-xs"
                          />
                        )}
                      </label>
                    ))}
                  </div>
                  <div className="flex items-center justify-end gap-2">
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => {
                        setDrafts({})
                        setExpanded(null)
                      }}
                      className="h-7 rounded-md border border-border px-2.5 text-xs text-muted-foreground hover:bg-muted hover:text-foreground"
                    >
                      取消
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        saveItems([
                          { key: row.enabledKey, value: 'auto' },
                          ...row.fields
                            .filter((f) =>
                              f.options
                                ? true
                                : Object.prototype.hasOwnProperty.call(drafts, f.key),
                            )
                            .map((f) => ({
                              key: f.key,
                              value: fieldValue(
                                f.key,
                                f.options?.[0]?.value ?? '',
                              ),
                              isSecret: f.isSecret,
                            })),
                        ])
                      }
                      className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
                    >
                      <Check size={12} />
                      <span>保存并生效</span>
                    </button>
                  </div>
                </div>
              )}
            </div>
          )
        })}
      </div>
    </section>
  )
}
