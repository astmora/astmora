import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  AlertTriangle,
  Bot,
  Bug,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  CircleDashed,
  Clock,
  Download,
  Edit3,
  ExternalLink,
  FlaskConical,
  FolderTree,
  MessageSquare,
  MinusCircle,
  Play,
  Plus,
  Sparkles,
  Terminal,
  Trash2,
  Upload,
  X,
  XCircle,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import {
  aiGenerateProjectTestCasesApi,
  createBugFromTestCaseApi,
  createProjectTestCaseApi,
  createProjectTestRunApi,
  deleteProjectTestCaseApi,
  deleteProjectTestRunApi,
  dispatchProjectTestRunApi,
  exportProjectTestCasesApi,
  fetchProjectTestOverviewApi,
  fetchProjectTestRunDetailApi,
  importProjectTestCasesApi,
  recordProjectTestRunItemApi,
  updateProjectTestCaseApi,
  updateProjectTestRunApi,
  type ProjectRecord,
  type ProjectTaskRecord,
  type TestAutomationMode,
  type TestCasePriority,
  type TestCaseRecord,
  type TestCaseStep,
  type TestCaseType,
  type TestExecStatus,
  type TestRunItemView,
} from '@/lib/project-api'

const PRIO_BADGE: Record<TestCasePriority, string> = {
  P0: 'border-rose-500/40 bg-rose-500/15 text-rose-300',
  P1: 'border-amber-500/40 bg-amber-500/15 text-amber-300',
  P2: 'border-sky-500/40 bg-sky-500/15 text-sky-300',
  P3: 'border-zinc-500/35 bg-zinc-500/15 text-zinc-300',
}

const CASE_TYPE_LABEL: Record<TestCaseType, string> = {
  functional: '功能',
  api: '接口',
  e2e: '端到端/UI',
  unit: '单测',
  security: '安全/边界',
  performance: '性能',
}

const AUTO_LABEL: Record<TestAutomationMode, string> = {
  manual: '手工验收',
  agent: '智能体代跑',
  command: '脚本命令',
}

const STATUS_META: Record<
  TestExecStatus,
  { label: string; cls: string; icon: typeof CheckCircle2 }
> = {
  passed: {
    label: '通过',
    cls: 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300',
    icon: CheckCircle2,
  },
  failed: {
    label: '失败',
    cls: 'border-rose-500/40 bg-rose-500/15 text-rose-300',
    icon: XCircle,
  },
  blocked: {
    label: '阻塞',
    cls: 'border-amber-500/40 bg-amber-500/15 text-amber-300',
    icon: AlertTriangle,
  },
  skipped: {
    label: '跳过',
    cls: 'border-zinc-500/35 bg-zinc-500/15 text-zinc-300',
    icon: MinusCircle,
  },
  pending: {
    label: '待测',
    cls: 'border-border bg-muted/40 text-muted-foreground',
    icon: Clock,
  },
  untested: {
    label: '未测',
    cls: 'border-border bg-muted/40 text-muted-foreground',
    icon: CircleDashed,
  },
}

type CaseEditorState = {
  mode: 'create' | 'edit'
  caseId?: string
  module: string
  title: string
  priority: TestCasePriority
  case_type: TestCaseType
  automation: TestAutomationMode
  automation_cmd: string
  preconditions: string
  steps: TestCaseStep[]
  linked_task_id: string
}

export function ProjectTestCaseView({
  project,
  tasks,
  onOpenTask,
  onDiscussCase,
  onChanged,
}: {
  project: ProjectRecord
  tasks: ProjectTaskRecord[]
  onOpenTask: (taskId: string) => void
  onDiscussCase?: (tc: { id: string; code: string; title: string }) => void
  onChanged: () => void
}) {
  const qc = useQueryClient()
  const navigate = useNavigate()

  const [subTab, setSubTab] = useState<'cases' | 'runs'>('cases')
  const [selectedModule, setSelectedModule] = useState<string>('ALL')
  const [keyword, setKeyword] = useState('')
  const [prioFilter, setPrioFilter] = useState<string>('')
  const [statusFilter, setStatusFilter] = useState<string>('')
  const [autoFilter, setAutoFilter] = useState<string>('')

  const [selectedRunId, setSelectedRunId] = useState<string>('')
  const [runResultFilter, setRunResultFilter] = useState<string>('all')
  const [expandedRunCaseId, setExpandedRunCaseId] = useState<string>('')
  const [itemDrafts, setItemDrafts] = useState<
    Record<string, { actual_result: string; evidence: string }>
  >({})

  // Modals
  const [editor, setEditor] = useState<CaseEditorState | null>(null)
  const [editorBusy, setEditorBusy] = useState(false)
  const [editorErr, setEditorErr] = useState('')

  const [newRunOpen, setNewRunOpen] = useState(false)
  const [runName, setRunName] = useState('')
  const [runEnv, setRunEnv] = useState('dev')
  const [runDesc, setRunDesc] = useState('')
  const [runScope, setRunScope] = useState<'all' | 'p0p1' | 'module' | 'failed'>('all')
  const [runModule, setRunModule] = useState('')
  const [runBusy, setRunBusy] = useState(false)
  const [runErr, setRunErr] = useState('')

  const [aiModalOpen, setAiModalOpen] = useState(false)
  const [aiModule, setAiModule] = useState('')
  const [aiTaskId, setAiTaskId] = useState('')
  const [aiPrompt, setAiPrompt] = useState('')
  const [aiBusy, setAiBusy] = useState(false)

  const [importOpen, setImportOpen] = useState(false)
  const [importText, setImportText] = useState('')
  const [importBusy, setImportBusy] = useState(false)
  const [importErr, setImportErr] = useState('')

  const [banner, setBanner] = useState<{
    text: string
    agentId?: string
    sessionId?: string
  } | null>(null)

  const overviewQuery = useQuery({
    queryKey: ['project-test-overview', project.id],
    queryFn: () => fetchProjectTestOverviewApi(project.id),
    staleTime: 5_000,
  })

  const overview = overviewQuery.data
  const activeRunId = useMemo(() => {
    const runs = overview?.runs ?? []
    if (selectedRunId && runs.some((r) => r.id === selectedRunId)) {
      return selectedRunId
    }
    return runs[0]?.id ?? ''
  }, [overview?.runs, selectedRunId])

  const runDetailQuery = useQuery({
    queryKey: ['project-test-run', project.id, activeRunId],
    queryFn: () => fetchProjectTestRunDetailApi(project.id, activeRunId),
    enabled: subTab === 'runs' && Boolean(activeRunId),
    staleTime: 4_000,
  })

  // ESC closes active modal
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      if (editor && !editorBusy) setEditor(null)
      else if (newRunOpen && !runBusy) setNewRunOpen(false)
      else if (aiModalOpen && !aiBusy) setAiModalOpen(false)
      else if (importOpen && !importBusy) setImportOpen(false)
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [aiBusy, aiModalOpen, editor, editorBusy, importBusy, importOpen, newRunOpen, runBusy])

  const invalidateTests = () => {
    void qc.invalidateQueries({ queryKey: ['project-test-overview', project.id] })
    if (activeRunId) {
      void qc.invalidateQueries({ queryKey: ['project-test-run', project.id, activeRunId] })
    }
    onChanged()
  }

  const taskMap = useMemo(() => {
    const m = new Map<string, ProjectTaskRecord>()
    for (const t of tasks) m.set(t.id, t)
    return m
  }, [tasks])

  const filteredCases = useMemo(() => {
    const all = overview?.cases ?? []
    const kw = keyword.trim().toLowerCase()
    return all.filter((tc) => {
      if (
        selectedModule !== 'ALL' &&
        tc.module !== selectedModule &&
        !tc.module.startsWith(`${selectedModule}/`)
      ) {
        return false
      }
      if (prioFilter && tc.priority !== prioFilter) return false
      if (statusFilter && tc.last_status !== statusFilter) return false
      if (autoFilter && tc.automation !== autoFilter) return false
      if (kw) {
        const hit =
          tc.code.toLowerCase().includes(kw) ||
          tc.title.toLowerCase().includes(kw) ||
          tc.module.toLowerCase().includes(kw) ||
          tc.preconditions.toLowerCase().includes(kw)
        if (!hit) return false
      }
      return true
    })
  }, [autoFilter, keyword, overview?.cases, prioFilter, selectedModule, statusFilter])

  const openCreateCase = () => {
    setEditorErr('')
    setEditor({
      mode: 'create',
      module: selectedModule !== 'ALL' ? selectedModule : overview?.modules[0]?.name || '核心功能',
      title: '',
      priority: 'P1',
      case_type: 'functional',
      automation: 'manual',
      automation_cmd: '',
      preconditions: '',
      steps: [{ step: '', expected: '' }],
      linked_task_id: '',
    })
  }

  const openEditCase = (tc: TestCaseRecord) => {
    setEditorErr('')
    setEditor({
      mode: 'edit',
      caseId: tc.id,
      module: tc.module,
      title: tc.title,
      priority: tc.priority,
      case_type: tc.case_type,
      automation: tc.automation,
      automation_cmd: tc.automation_cmd,
      preconditions: tc.preconditions,
      steps: tc.steps.length > 0 ? tc.steps.map((s) => ({ ...s })) : [{ step: '', expected: '' }],
      linked_task_id: tc.linked_task_id,
    })
  }

  const submitCaseEditor = async () => {
    if (!editor) return
    if (!editor.title.trim()) {
      setEditorErr('请填写用例标题')
      return
    }
    setEditorBusy(true)
    setEditorErr('')
    try {
      const cleanSteps = editor.steps.filter((s) => s.step.trim() || s.expected.trim())
      if (editor.mode === 'create') {
        await createProjectTestCaseApi(project.id, {
          module: editor.module.trim() || '核心功能',
          title: editor.title.trim(),
          priority: editor.priority,
          case_type: editor.case_type,
          automation: editor.automation,
          automation_cmd: editor.automation_cmd.trim(),
          preconditions: editor.preconditions.trim(),
          steps: cleanSteps,
          linked_task_id: editor.linked_task_id,
        })
      } else if (editor.caseId) {
        await updateProjectTestCaseApi(project.id, editor.caseId, {
          module: editor.module.trim() || '核心功能',
          title: editor.title.trim(),
          priority: editor.priority,
          case_type: editor.case_type,
          automation: editor.automation,
          automation_cmd: editor.automation_cmd.trim(),
          preconditions: editor.preconditions.trim(),
          steps: cleanSteps,
          linked_task_id: editor.linked_task_id,
        })
      }
      setEditor(null)
      invalidateTests()
    } catch (e) {
      setEditorErr(e instanceof Error ? e.message : '保存用例失败')
    } finally {
      setEditorBusy(false)
    }
  }

  const handleExport = async (fmt: 'markdown' | 'json') => {
    const res = await exportProjectTestCasesApi(project.id, fmt)
    const blob = new Blob([res.data], {
      type: fmt === 'markdown' ? 'text/markdown;charset=utf-8' : 'application/json;charset=utf-8',
    })
    const url = URL.createObjectURL(blob)
    const a = document.createElement('a')
    a.href = url
    a.download = `${project.name}-testcases.${fmt === 'markdown' ? 'md' : 'json'}`
    a.click()
    URL.revokeObjectURL(url)
  }

  const handleCreateRun = async () => {
    if (!runName.trim()) {
      setRunErr('请输入测试轮次名称（例如：v1.2 发版冒烟回归）')
      return
    }
    setRunBusy(true)
    setRunErr('')
    try {
      const created = await createProjectTestRunApi(project.id, {
        name: runName.trim(),
        description: runDesc.trim(),
        environment: runEnv.trim() || 'dev',
        priorities: runScope === 'p0p1' ? ['P0', 'P1'] : [],
        module: runScope === 'module' ? runModule.trim() || undefined : undefined,
        only_failed_or_untested: runScope === 'failed',
      })
      setNewRunOpen(false)
      setSelectedRunId(created.run.id)
      setSubTab('runs')
      invalidateTests()
    } catch (e) {
      setRunErr(e instanceof Error ? e.message : '创建测试轮次失败')
    } finally {
      setRunBusy(false)
    }
  }

  const handleAiGenerate = async () => {
    setAiBusy(true)
    try {
      const res = await aiGenerateProjectTestCasesApi(project.id, {
        module: aiModule.trim() || undefined,
        task_id: aiTaskId || undefined,
        focus_prompt: aiPrompt.trim() || undefined,
      })
      setAiModalOpen(false)
      setBanner({
        text: '已唤醒项目负责人智能体生成测试用例，稍后刷新即可看到新用例落库。',
        agentId: res.agent_id,
        sessionId: res.session_id,
      })
    } catch (e) {
      alert(e instanceof Error ? e.message : '唤醒智能体失败')
    } finally {
      setAiBusy(false)
    }
  }

  const handleDispatchRun = async (agentOverride?: string) => {
    if (!activeRunId) return
    try {
      const res = await dispatchProjectTestRunApi(project.id, activeRunId, {
        agent_id: agentOverride,
      })
      invalidateTests()
      setBanner({
        text: `已将本轮测试派发给「${res.agent_name}」，执行结果将实时回填到当前轮次。`,
        agentId: res.agent_id,
        sessionId: res.session_id,
      })
    } catch (e) {
      alert(e instanceof Error ? e.message : '派发测试轮次失败')
    }
  }

  const handleRecordRunItem = async (
    item: TestRunItemView,
    result: 'pending' | 'passed' | 'failed' | 'blocked' | 'skipped',
  ) => {
    const draft = itemDrafts[item.case_id]
    await recordProjectTestRunItemApi(project.id, item.run_id, item.case_id, {
      result,
      actual_result: draft ? draft.actual_result : item.actual_result,
      evidence: draft ? draft.evidence : item.evidence,
    })
    invalidateTests()
  }

  const handleCreateBug = async (caseId: string, runId?: string, defaultActual?: string) => {
    const draft = itemDrafts[caseId]
    try {
      const res = await createBugFromTestCaseApi(project.id, caseId, {
        run_id: runId,
        actual_result: draft?.actual_result ?? defaultActual,
        evidence: draft?.evidence,
      })
      invalidateTests()
      setBanner({
        text: `已在看板自动创建缺陷任务「${res.task.title}」`,
      })
    } catch (e) {
      alert(e instanceof Error ? e.message : '创建缺陷卡失败')
    }
  }

  const summary = overview?.summary
  const runDetail = runDetailQuery.data
  const filteredRunItems = useMemo(() => {
    const items = runDetail?.items ?? []
    if (runResultFilter === 'all') return items
    return items.filter((it) => it.result === runResultFilter)
  }, [runDetail?.items, runResultFilter])

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {/* Top Summary & Sub-Tab Strip */}
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border bg-card/40 px-4 py-2.5 text-xs">
        <div className="flex flex-wrap items-center gap-3">
          {/* Sub-mode switcher */}
          <div className="inline-flex rounded-lg border border-border bg-background p-0.5">
            <button
              type="button"
              onClick={() => setSubTab('cases')}
              className={`inline-flex h-7 items-center gap-1.5 rounded-md px-3 font-medium transition-colors ${
                subTab === 'cases'
                  ? 'bg-primary text-primary-foreground'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <FolderTree size={13} />
              <span>用例库 ({summary?.total_cases ?? 0})</span>
            </button>
            <button
              type="button"
              onClick={() => setSubTab('runs')}
              className={`inline-flex h-7 items-center gap-1.5 rounded-md px-3 font-medium transition-colors ${
                subTab === 'runs'
                  ? 'bg-primary text-primary-foreground'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <FlaskConical size={13} />
              <span>测试轮次 ({overview?.runs.length ?? 0})</span>
            </button>
          </div>

          {/* Compact Metrics */}
          {summary && (
            <div className="hidden flex-wrap items-center gap-2 text-[11.5px] lg:flex">
              <span className="rounded-md border border-rose-500/30 bg-rose-500/10 px-2 py-0.5 text-rose-300">
                P0 核心：{summary.p0_cases}
              </span>
              <span className="rounded-md border border-violet-500/30 bg-violet-500/10 px-2 py-0.5 text-violet-300">
                AI/脚本覆盖：{summary.automated_cases}
              </span>
              <span className="rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 text-emerald-300">
                通过：{summary.passed_cases} ({summary.pass_rate}%)
              </span>
              {summary.failed_cases > 0 && (
                <span className="rounded-md border border-rose-500/40 bg-rose-500/15 px-2 py-0.5 font-medium text-rose-300">
                  失败：{summary.failed_cases}
                </span>
              )}
              {summary.untested_cases > 0 && (
                <span className="rounded-md border border-border bg-muted/40 px-2 py-0.5 text-muted-foreground">
                  未测：{summary.untested_cases}
                </span>
              )}
            </div>
          )}
        </div>

        {/* Actions */}
        <div className="flex flex-wrap items-center gap-1.5">
          {!project.is_template && project.owner_agent_id && (
            <button
              type="button"
              onClick={() => {
                setAiModule(selectedModule !== 'ALL' ? selectedModule : '')
                setAiModalOpen(true)
              }}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-violet-500/40 bg-violet-500/15 px-2.5 text-[11.5px] font-medium text-violet-300 hover:bg-violet-500/25"
            >
              <Sparkles size={12.5} />
              <span>AI 生成用例</span>
            </button>
          )}
          <button
            type="button"
            onClick={() => {
              setRunErr('')
              setRunName(`回归测试 · ${new Date().toISOString().slice(0, 10)}`)
              setRunModule(selectedModule !== 'ALL' ? selectedModule : '')
              setNewRunOpen(true)
            }}
            className="inline-flex h-7 items-center gap-1 rounded-md border border-emerald-500/40 bg-emerald-500/15 px-2.5 text-[11.5px] font-medium text-emerald-300 hover:bg-emerald-500/25"
          >
            <Play size={12} />
            <span>发起测试轮次</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setImportErr('')
              setImportOpen(true)
            }}
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-muted-foreground hover:bg-accent hover:text-foreground"
            title="导入 JSON 用例"
          >
            <Upload size={12.5} />
            <span className="hidden sm:inline">导入</span>
          </button>
          <button
            type="button"
            onClick={() => void handleExport('markdown')}
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-muted-foreground hover:bg-accent hover:text-foreground"
            title="导出 Markdown 测试规格文档"
          >
            <Download size={12.5} />
            <span className="hidden sm:inline">导出 MD</span>
          </button>
          <button
            type="button"
            onClick={openCreateCase}
            className="inline-flex h-7 items-center gap-1 rounded-md bg-primary px-2.5 text-[11.5px] font-medium text-primary-foreground hover:bg-primary/90"
          >
            <Plus size={13} />
            <span>新建用例</span>
          </button>
        </div>
      </div>

      {/* Live Dispatch / Notice Banner */}
      {banner && (
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-violet-500/30 bg-violet-500/10 px-4 py-1.5 text-xs text-violet-200">
          <span>{banner.text}</span>
          <div className="flex items-center gap-2">
            {banner.agentId && banner.sessionId && (
              <button
                type="button"
                onClick={() =>
                  void navigate({
                    to: '/',
                    search: { agent: banner.agentId!, window: banner.sessionId! },
                  })
                }
                className="inline-flex items-center gap-1 rounded border border-violet-400/40 bg-violet-500/20 px-2 py-0.5 text-[11px] font-medium text-white hover:bg-violet-500/35"
              >
                <ExternalLink size={11} />
                <span>打开执行窗口</span>
              </button>
            )}
            <button
              type="button"
              onClick={() => setBanner(null)}
              className="text-violet-300 hover:text-white"
            >
              <X size={13} />
            </button>
          </div>
        </div>
      )}

      {/* Main Content */}
      {overviewQuery.isLoading ? (
        <div className="p-6 text-sm text-muted-foreground">正在加载测试数据…</div>
      ) : subTab === 'cases' ? (
        <div className="flex min-h-0 flex-1 flex-col md:flex-row">
          {/* Module Tree Sidebar */}
          <aside className="flex shrink-0 gap-1 overflow-x-auto border-b border-border bg-panel/50 p-2 md:w-56 md:flex-col md:overflow-y-auto md:border-b-0 md:border-e md:p-3">
            <div className="hidden pb-1 text-[11px] font-semibold uppercase tracking-wider text-muted-foreground md:block">
              功能模块
            </div>
            <button
              type="button"
              onClick={() => setSelectedModule('ALL')}
              className={`flex shrink-0 items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-xs transition-colors ${
                selectedModule === 'ALL'
                  ? 'bg-accent font-medium text-foreground'
                  : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
              }`}
            >
              <span className="truncate">全部模块</span>
              <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] tabular-nums">
                {summary?.total_cases ?? 0}
              </span>
            </button>
            {(overview?.modules ?? []).map((m) => (
              <button
                key={m.name}
                type="button"
                onClick={() => setSelectedModule(m.name)}
                className={`flex shrink-0 items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-xs transition-colors ${
                  selectedModule === m.name
                    ? 'bg-accent font-medium text-foreground'
                    : 'text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                }`}
              >
                <span className="truncate">{m.name}</span>
                <span className="inline-flex items-center gap-1 text-[10.5px] tabular-nums">
                  {m.failed > 0 && (
                    <span className="rounded bg-rose-500/20 px-1 text-rose-300">{m.failed}败</span>
                  )}
                  <span className="rounded bg-muted px-1.5 py-0.5">{m.total}</span>
                </span>
              </button>
            ))}
          </aside>

          {/* Cases List Body */}
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
            {/* Case Filters */}
            <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border bg-background/60 px-4 py-2 text-xs">
              <input
                value={keyword}
                onChange={(e) => setKeyword(e.target.value)}
                placeholder="按编号 TC-x / 标题 / 前置条件过滤…"
                className="h-7 w-48 rounded-md border border-border bg-background px-2.5 text-xs outline-none focus:border-primary sm:w-64"
              />
              <select
                value={prioFilter}
                onChange={(e) => setPrioFilter(e.target.value)}
                className="h-7 rounded-md border border-border bg-background px-2 outline-none"
              >
                <option value="">全部优先级</option>
                <option value="P0">P0 致命/冒烟</option>
                <option value="P1">P1 核心功能</option>
                <option value="P2">P2 一般边界</option>
                <option value="P3">P3 低频体验</option>
              </select>
              <select
                value={statusFilter}
                onChange={(e) => setStatusFilter(e.target.value)}
                className="h-7 rounded-md border border-border bg-background px-2 outline-none"
              >
                <option value="">全部状态</option>
                <option value="untested">未测</option>
                <option value="passed">通过</option>
                <option value="failed">失败</option>
                <option value="blocked">阻塞</option>
              </select>
              <select
                value={autoFilter}
                onChange={(e) => setAutoFilter(e.target.value)}
                className="h-7 rounded-md border border-border bg-background px-2 outline-none"
              >
                <option value="">全部执行方式</option>
                <option value="manual">手工验收</option>
                <option value="agent">智能体代跑</option>
                <option value="command">脚本命令</option>
              </select>
              {(keyword || prioFilter || statusFilter || autoFilter) && (
                <button
                  type="button"
                  onClick={() => {
                    setKeyword('')
                    setPrioFilter('')
                    setStatusFilter('')
                    setAutoFilter('')
                  }}
                  className="text-primary hover:underline"
                >
                  清空筛选
                </button>
              )}
            </div>

            {/* Case Cards / Rows */}
            <div className="flex-1 space-y-2 overflow-y-auto p-4">
              {filteredCases.length === 0 ? (
                <div className="flex h-60 flex-col items-center justify-center gap-3 rounded-xl border border-dashed border-border bg-card/30 p-6 text-center">
                  <FlaskConical size={28} className="text-muted-foreground/60" />
                  <div className="space-y-1">
                    <p className="text-sm font-medium text-foreground">暂无测试用例</p>
                    <p className="max-w-md text-xs text-muted-foreground">
                      你可以手动新建核心验收用例，或点击右上角「AI 生成用例」让项目负责人根据代码仓库与看板需求自动起草回归基线。
                    </p>
                  </div>
                  <div className="flex flex-wrap justify-center gap-2">
                    <button
                      type="button"
                      onClick={openCreateCase}
                      className="inline-flex h-8 items-center gap-1 rounded-lg bg-primary px-3 text-xs font-medium text-primary-foreground"
                    >
                      <Plus size={13} />
                      <span>新建第一条用例</span>
                    </button>
                    {project.owner_agent_id && (
                      <button
                        type="button"
                        onClick={() => setAiModalOpen(true)}
                        className="inline-flex h-8 items-center gap-1 rounded-lg border border-violet-500/40 bg-violet-500/15 px-3 text-xs font-medium text-violet-300"
                      >
                        <Sparkles size={13} />
                        <span>AI 自动生成用例</span>
                      </button>
                    )}
                  </div>
                </div>
              ) : (
                filteredCases.map((tc) => {
                  const st = STATUS_META[tc.last_status] ?? STATUS_META.untested
                  const StIcon = st.icon
                  const linkedTask = tc.linked_task_id ? taskMap.get(tc.linked_task_id) : undefined
                  return (
                    <div
                      key={tc.id}
                      className="group rounded-xl border border-border bg-card/70 p-3 transition-colors hover:border-border-accent"
                    >
                      <div className="flex flex-wrap items-start justify-between gap-2">
                        <div
                          className="min-w-0 flex-1 cursor-pointer space-y-1"
                          onClick={() => openEditCase(tc)}
                        >
                          <div className="flex flex-wrap items-center gap-1.5 text-xs">
                            <span className="font-mono text-[11px] font-semibold text-muted-foreground">
                              {tc.code}
                            </span>
                            <span
                              className={`rounded border px-1.5 py-0.5 text-[10.5px] font-semibold ${PRIO_BADGE[tc.priority]}`}
                            >
                              {tc.priority}
                            </span>
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                              {tc.module}
                            </span>
                            <span className="rounded border border-border px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                              {CASE_TYPE_LABEL[tc.case_type]} · {AUTO_LABEL[tc.automation]}
                            </span>
                            <span className="font-medium text-foreground">{tc.title}</span>
                          </div>
                          {(tc.preconditions || tc.steps.length > 0 || tc.automation_cmd) && (
                            <div className="flex flex-wrap items-center gap-3 text-[11px] text-muted-foreground">
                              {tc.preconditions && (
                                <span className="truncate">前置：{tc.preconditions}</span>
                              )}
                              {tc.steps.length > 0 && <span>共 {tc.steps.length} 步验证</span>}
                              {tc.automation_cmd && (
                                <span className="inline-flex items-center gap-1 font-mono text-[10.5px] text-cyan-300">
                                  <Terminal size={11} />
                                  <span className="max-w-[260px] truncate">{tc.automation_cmd}</span>
                                </span>
                              )}
                            </div>
                          )}
                        </div>

                        {/* Quick Status & Row Actions */}
                        <div className="flex shrink-0 items-center gap-1.5">
                          {linkedTask && (
                            <button
                              type="button"
                              onClick={() => onOpenTask(linkedTask.id)}
                              title={`查看关联需求任务：${linkedTask.title}`}
                              className="inline-flex h-6 max-w-[140px] items-center gap-1 truncate rounded border border-border bg-background px-2 text-[11px] text-muted-foreground hover:text-foreground"
                            >
                              <span className="truncate">需求：{linkedTask.title}</span>
                            </button>
                          )}

                          <select
                            aria-label="最近测试状态"
                            value={tc.last_status}
                            onChange={async (e) => {
                              await updateProjectTestCaseApi(project.id, tc.id, {
                                last_status: e.target.value,
                              })
                              invalidateTests()
                            }}
                            className={`h-6 rounded border px-1.5 text-[11px] font-medium outline-none ${st.cls}`}
                          >
                            <option value="untested">未测</option>
                            <option value="passed">✓ 通过</option>
                            <option value="failed">✗ 失败</option>
                            <option value="blocked">! 阻塞</option>
                            <option value="skipped">- 跳过</option>
                          </select>

                          {onDiscussCase && (
                            <button
                              type="button"
                              title="发送到项目群 @ 员工讨论该用例"
                              onClick={() =>
                                onDiscussCase({ id: tc.id, code: tc.code, title: tc.title })
                              }
                              className="inline-flex size-6 items-center justify-center rounded border border-border text-muted-foreground hover:border-primary/40 hover:bg-primary/12 hover:text-primary"
                            >
                              <MessageSquare size={12} />
                            </button>
                          )}
                          <button
                            type="button"
                            title="一键在看板生成缺陷卡片"
                            onClick={() => void handleCreateBug(tc.id)}
                            className="inline-flex size-6 items-center justify-center rounded border border-border text-muted-foreground hover:border-rose-500/40 hover:bg-rose-500/15 hover:text-rose-300"
                          >
                            <Bug size={12.5} />
                          </button>
                          <button
                            type="button"
                            title="编辑用例与步骤"
                            onClick={() => openEditCase(tc)}
                            className="inline-flex size-6 items-center justify-center rounded border border-border text-muted-foreground hover:bg-accent hover:text-foreground"
                          >
                            <Edit3 size={12.5} />
                          </button>
                          <button
                            type="button"
                            title="归档用例"
                            onClick={async () => {
                              if (!window.confirm(`确定归档测试用例 ${tc.code}「${tc.title}」？`)) {
                                return
                              }
                              await deleteProjectTestCaseApi(project.id, tc.id, false)
                              invalidateTests()
                            }}
                            className="inline-flex size-6 items-center justify-center rounded border border-border text-muted-foreground hover:border-destructive/40 hover:bg-destructive/15 hover:text-destructive"
                          >
                            <Trash2 size={12.5} />
                          </button>
                          <StIcon size={13} className="hidden" />
                        </div>
                      </div>
                    </div>
                  )
                })
              )}
            </div>
          </div>
        </div>
      ) : (
        /* Sub-Tab 2: Test Runs */
        <div className="flex min-h-0 flex-1 flex-col md:flex-row">
          {/* Runs Sidebar */}
          <aside className="flex max-h-52 shrink-0 flex-col gap-1.5 overflow-y-auto border-b border-border bg-panel/50 p-3 md:max-h-none md:w-72 md:border-b-0 md:border-e">
            <div className="flex items-center justify-between pb-1">
              <span className="text-[11px] font-semibold uppercase tracking-wider text-muted-foreground">
                回归测试轮次
              </span>
              <button
                type="button"
                onClick={() => {
                  setRunErr('')
                  setRunName(`回归测试 · ${new Date().toISOString().slice(0, 10)}`)
                  setNewRunOpen(true)
                }}
                className="text-[11px] text-primary hover:underline"
              >
                + 新建轮次
              </button>
            </div>
            {(overview?.runs ?? []).length === 0 ? (
              <p className="py-6 text-center text-xs text-muted-foreground">
                尚未发起测试轮次，点击右上角「发起测试轮次」拉起回归清单。
              </p>
            ) : (
              (overview?.runs ?? []).map((r) => {
                const active = r.id === activeRunId
                const donePct =
                  r.total > 0
                    ? Math.round(((r.total - r.pending) * 100) / r.total)
                    : 0
                return (
                  <button
                    key={r.id}
                    type="button"
                    onClick={() => setSelectedRunId(r.id)}
                    className={`flex flex-col gap-1.5 rounded-xl border p-2.5 text-left transition-colors ${
                      active
                        ? 'border-primary/60 bg-accent/80 text-foreground'
                        : 'border-border bg-card/50 text-muted-foreground hover:bg-muted/50 hover:text-foreground'
                    }`}
                  >
                    <div className="flex items-center justify-between gap-1.5">
                      <span className="truncate text-xs font-semibold text-foreground">
                        {r.name}
                      </span>
                      <span
                        className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] ${
                          r.status === 'completed'
                            ? 'bg-emerald-500/20 text-emerald-300'
                            : 'bg-sky-500/20 text-sky-300'
                        }`}
                      >
                        {r.status === 'completed' ? '已收口' : '进行中'}
                      </span>
                    </div>
                    <div className="flex items-center justify-between text-[11px]">
                      <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px]">
                        {r.environment}
                      </span>
                      <span>
                        通过 {r.passed}/{r.total} · 失败 {r.failed} · 待测 {r.pending}
                      </span>
                    </div>
                    <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                      <div
                        className={`h-full transition-all ${
                          r.failed > 0 ? 'bg-amber-500' : 'bg-emerald-500'
                        }`}
                        style={{ width: `${donePct}%` }}
                      />
                    </div>
                  </button>
                )
              })
            )}
          </aside>

          {/* Active Test Run Execution Pane */}
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
            {!activeRunId ? (
              <div className="flex flex-1 items-center justify-center p-6 text-xs text-muted-foreground">
                请先在左侧选择或新建一个测试轮次。
              </div>
            ) : runDetailQuery.isLoading || !runDetail ? (
              <div className="p-6 text-xs text-muted-foreground">正在加载轮次执行明细…</div>
            ) : (
              <>
                {/* Run Header */}
                <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border bg-background/60 px-4 py-2.5 text-xs">
                  <div className="flex flex-wrap items-center gap-2">
                    <h3 className="text-sm font-semibold text-foreground">{runDetail.run.name}</h3>
                    <span className="rounded border border-border px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
                      环境：{runDetail.run.environment}
                    </span>
                    <span className="text-muted-foreground">
                      通过率 <strong className="text-emerald-300">{runDetail.run.pass_rate}%</strong>（
                      {runDetail.run.passed} 通过 / {runDetail.run.failed} 失败 /{' '}
                      {runDetail.run.blocked} 阻塞 / {runDetail.run.pending} 待测）
                    </span>
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    {project.owner_agent_id && (
                      <button
                        type="button"
                        onClick={() => void handleDispatchRun()}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-violet-500/40 bg-violet-500/15 px-2.5 text-[11.5px] font-medium text-violet-300 hover:bg-violet-500/25"
                      >
                        <Bot size={12.5} />
                        <span>派给负责人代跑</span>
                      </button>
                    )}
                    {runDetail.run.linked_session_id && project.owner_agent_id && (
                      <button
                        type="button"
                        onClick={() =>
                          void navigate({
                            to: '/',
                            search: {
                              agent: project.owner_agent_id,
                              window: runDetail.run.linked_session_id,
                            },
                          })
                        }
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
                      >
                        <ExternalLink size={11.5} />
                        <span>测试会话</span>
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={async () => {
                        const next = runDetail.run.status === 'completed' ? 'open' : 'completed'
                        await updateProjectTestRunApi(project.id, runDetail.run.id, { status: next })
                        invalidateTests()
                      }}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-[11.5px] hover:bg-accent"
                    >
                      <CheckCircle2 size={12.5} />
                      <span>
                        {runDetail.run.status === 'completed' ? '重新开启轮次' : '标记本轮收口'}
                      </span>
                    </button>
                    <button
                      type="button"
                      onClick={async () => {
                        if (!window.confirm(`确定删除测试轮次「${runDetail.run.name}」？`)) return
                        await deleteProjectTestRunApi(project.id, runDetail.run.id)
                        setSelectedRunId('')
                        invalidateTests()
                      }}
                      className="inline-flex size-7 items-center justify-center rounded-md border border-border text-muted-foreground hover:border-destructive/40 hover:bg-destructive/15 hover:text-destructive"
                      title="删除本轮次"
                    >
                      <Trash2 size={12.5} />
                    </button>
                  </div>
                </div>

                {/* Filter pills inside Run */}
                <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-border bg-card/25 px-4 py-1.5 text-[11.5px]">
                  {(
                    [
                      ['all', `全部 (${runDetail.run.total})`],
                      ['pending', `待测 (${runDetail.run.pending})`],
                      ['failed', `失败 (${runDetail.run.failed})`],
                      ['blocked', `阻塞 (${runDetail.run.blocked})`],
                      ['passed', `已通过 (${runDetail.run.passed})`],
                    ] as const
                  ).map(([id, lbl]) => (
                    <button
                      key={id}
                      type="button"
                      onClick={() => setRunResultFilter(id)}
                      className={`rounded-md border px-2 py-0.5 ${
                        runResultFilter === id
                          ? 'border-primary bg-primary/15 font-medium text-primary'
                          : 'border-border text-muted-foreground hover:bg-accent'
                      }`}
                    >
                      {lbl}
                    </button>
                  ))}
                </div>

                {/* Run Items List */}
                <div className="flex-1 space-y-2 overflow-y-auto p-4">
                  {filteredRunItems.map((it) => {
                    const expanded = expandedRunCaseId === it.case_id
                    const st = STATUS_META[it.result] ?? STATUS_META.pending
                    const draft = itemDrafts[it.case_id] ?? {
                      actual_result: it.actual_result,
                      evidence: it.evidence,
                    }
                    return (
                      <div
                        key={it.id}
                        className="rounded-xl border border-border bg-card/70 p-3 text-xs"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <button
                            type="button"
                            onClick={() =>
                              setExpandedRunCaseId(expanded ? '' : it.case_id)
                            }
                            className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                          >
                            {expanded ? (
                              <ChevronDown size={14} className="shrink-0 text-muted-foreground" />
                            ) : (
                              <ChevronRight size={14} className="shrink-0 text-muted-foreground" />
                            )}
                            <span className="font-mono text-[11px] font-semibold text-muted-foreground">
                              {it.code}
                            </span>
                            <span
                              className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold ${PRIO_BADGE[it.priority]}`}
                            >
                              {it.priority}
                            </span>
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                              {it.module}
                            </span>
                            <span className="truncate font-medium text-foreground">{it.title}</span>
                          </button>

                          {/* Quick Pass/Fail/Block/Skip buttons + Bug badge */}
                          <div className="flex flex-wrap items-center gap-1">
                            {it.bug_task_id ? (
                              <button
                                type="button"
                                onClick={() => onOpenTask(it.bug_task_id)}
                                className={`inline-flex h-6 items-center gap-1 rounded border px-2 text-[11px] font-medium ${
                                  it.bug_task_completed
                                    ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300'
                                    : 'border-rose-500/40 bg-rose-500/15 text-rose-300'
                                }`}
                                title={it.bug_task_title || '查看关联缺陷任务'}
                              >
                                <Bug size={11.5} />
                                <span>
                                  {it.bug_task_seq ? `#${it.bug_task_seq} · ` : ''}
                                  {it.bug_task_completed ? '缺陷已修·可复测' : '查看缺陷卡'}
                                </span>
                              </button>
                            ) : (
                              it.result === 'failed' && (
                                <button
                                  type="button"
                                  onClick={() =>
                                    void handleCreateBug(
                                      it.case_id,
                                      it.run_id,
                                      it.actual_result,
                                    )
                                  }
                                  className="inline-flex h-6 items-center gap-1 rounded border border-rose-500/40 bg-rose-500/15 px-2 text-[11px] font-medium text-rose-300 hover:bg-rose-500/25"
                                >
                                  <Bug size={11.5} />
                                  <span>一键转缺陷</span>
                                </button>
                              )
                            )}

                            {onDiscussCase && (
                              <button
                                type="button"
                                title="发送到项目群 @ 员工讨论"
                                onClick={() =>
                                  onDiscussCase({
                                    id: it.case_id,
                                    code: it.code,
                                    title: it.title,
                                  })
                                }
                                className="inline-flex size-6 items-center justify-center rounded border border-border bg-background text-muted-foreground hover:border-primary/40 hover:text-primary"
                              >
                                <MessageSquare size={11.5} />
                              </button>
                            )}

                            {(
                              [
                                ['passed', '通过', 'hover:border-emerald-500/50 hover:text-emerald-300'],
                                ['failed', '失败', 'hover:border-rose-500/50 hover:text-rose-300'],
                                ['blocked', '阻塞', 'hover:border-amber-500/50 hover:text-amber-300'],
                                ['skipped', '跳过', 'hover:border-zinc-400/50 hover:text-zinc-200'],
                              ] as const
                            ).map(([resKey, lbl, hoverCls]) => (
                              <button
                                key={resKey}
                                type="button"
                                onClick={() => void handleRecordRunItem(it, resKey)}
                                className={`h-6 rounded border px-2 text-[11px] transition-colors ${
                                  it.result === resKey
                                    ? STATUS_META[resKey].cls + ' font-semibold'
                                    : `border-border bg-background text-muted-foreground ${hoverCls}`
                                }`}
                              >
                                {lbl}
                              </button>
                            ))}
                          </div>
                        </div>

                        {!expanded && it.actual_result && (
                          <div className="mt-1.5 ps-5 text-[11px] text-muted-foreground">
                            实际结果：{it.actual_result}
                            {it.executed_by ? `（执行人：${it.executed_by}）` : ''}
                          </div>
                        )}

                        {expanded && (
                          <div className="mt-3 space-y-2.5 border-t border-border pt-2.5 ps-5">
                            {it.preconditions && (
                              <div>
                                <span className="font-medium text-muted-foreground">前置条件：</span>
                                <span className="text-foreground">{it.preconditions}</span>
                              </div>
                            )}
                            {it.automation_cmd && (
                              <div className="flex items-center gap-1.5 font-mono text-[11px] text-cyan-300">
                                <Terminal size={12} />
                                <span>{it.automation_cmd}</span>
                              </div>
                            )}
                            {it.steps.length > 0 && (
                              <div className="space-y-1">
                                <div className="font-medium text-muted-foreground">
                                  测试步骤与预期结果：
                                </div>
                                <ol className="list-decimal space-y-1 ps-4">
                                  {it.steps.map((s, idx) => (
                                    <li key={idx} className="text-foreground">
                                      <span>{s.step}</span>
                                      {s.expected && (
                                        <span className="ms-2 text-emerald-300">
                                          → 预期：{s.expected}
                                        </span>
                                      )}
                                    </li>
                                  ))}
                                </ol>
                              </div>
                            )}

                            <div className="grid grid-cols-1 gap-2 pt-1 sm:grid-cols-2">
                              <div>
                                <label className="mb-1 block text-[11px] text-muted-foreground">
                                  实际现象 / 备注
                                </label>
                                <input
                                  value={draft.actual_result}
                                  onChange={(e) =>
                                    setItemDrafts((prev) => ({
                                      ...prev,
                                      [it.case_id]: {
                                        ...draft,
                                        actual_result: e.target.value,
                                      },
                                    }))
                                  }
                                  placeholder="填写实际验证现象或报错摘要…"
                                  className="h-7 w-full rounded border border-border bg-background px-2 text-xs outline-none focus:border-primary"
                                />
                              </div>
                              <div>
                                <label className="mb-1 block text-[11px] text-muted-foreground">
                                  日志片段 / 证据路径
                                </label>
                                <input
                                  value={draft.evidence}
                                  onChange={(e) =>
                                    setItemDrafts((prev) => ({
                                      ...prev,
                                      [it.case_id]: {
                                        ...draft,
                                        evidence: e.target.value,
                                      },
                                    }))
                                  }
                                  placeholder="可选：命令输出、接口响应或截图路径…"
                                  className="h-7 w-full rounded border border-border bg-background px-2 text-xs outline-none focus:border-primary"
                                />
                              </div>
                            </div>

                            <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                              <span className={`rounded border px-2 py-0.5 text-[11px] ${st.cls}`}>
                                当前结果：{st.label}
                                {it.executed_by ? ` · ${it.executed_by}` : ''}
                              </span>
                              <div className="flex items-center gap-2">
                                <button
                                  type="button"
                                  onClick={() => void handleRecordRunItem(it, it.result)}
                                  className="h-7 rounded-md border border-border px-2.5 text-xs hover:bg-accent"
                                >
                                  保存备注
                                </button>
                                {!it.bug_task_id && (
                                  <button
                                    type="button"
                                    onClick={() =>
                                      void handleCreateBug(
                                        it.case_id,
                                        it.run_id,
                                        draft.actual_result,
                                      )
                                    }
                                    className="inline-flex h-7 items-center gap-1 rounded-md border border-rose-500/40 bg-rose-500/15 px-2.5 text-xs font-medium text-rose-300 hover:bg-rose-500/25"
                                  >
                                    <Bug size={12} />
                                    <span>转看板缺陷卡</span>
                                  </button>
                                )}
                              </div>
                            </div>
                          </div>
                        )}
                      </div>
                    )
                  })}
                </div>
              </>
            )}
          </div>
        </div>
      )}

      {/* Create / Edit Test Case Modal */}
      {editor && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
          onClick={() => !editorBusy && setEditor(null)}
        >
          <div
            role="dialog"
            aria-modal="true"
            onClick={(e) => e.stopPropagation()}
            className="flex max-h-[88vh] w-full max-w-2xl flex-col overflow-hidden rounded-2xl border border-border-accent bg-popover text-xs shadow-2xl"
          >
            <div className="flex items-center justify-between border-b border-border px-4 py-3">
              <h3 className="text-sm font-semibold text-foreground">
                {editor.mode === 'create' ? '新建测试用例' : '编辑测试用例'}
              </h3>
              <button
                type="button"
                onClick={() => setEditor(null)}
                className="rounded p-1 text-muted-foreground hover:bg-accent"
              >
                <X size={15} />
              </button>
            </div>

            <div className="flex-1 space-y-3 overflow-y-auto p-4">
              {editorErr && (
                <div className="rounded-lg border border-destructive/40 bg-destructive/15 px-3 py-2 text-destructive">
                  {editorErr}
                </div>
              )}

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <div>
                  <label className="mb-1 block font-medium text-muted-foreground">
                    所属模块（支持 `/` 分级）
                  </label>
                  <input
                    list="tc-module-suggestions"
                    value={editor.module}
                    onChange={(e) => setEditor({ ...editor, module: e.target.value })}
                    placeholder="如：交易结算/退费"
                    className="h-8 w-full rounded-lg border border-border bg-background px-2.5 outline-none focus:border-primary"
                  />
                  <datalist id="tc-module-suggestions">
                    {(overview?.modules ?? []).map((m) => (
                      <option key={m.name} value={m.name} />
                    ))}
                  </datalist>
                </div>
                <div>
                  <label className="mb-1 block font-medium text-muted-foreground">优先级</label>
                  <select
                    value={editor.priority}
                    onChange={(e) =>
                      setEditor({ ...editor, priority: e.target.value as TestCasePriority })
                    }
                    className="h-8 w-full rounded-lg border border-border bg-background px-2 outline-none"
                  >
                    <option value="P0">P0 · 冒烟/致命阻断</option>
                    <option value="P1">P1 · 核心主流程</option>
                    <option value="P2">P2 · 边界与异常</option>
                    <option value="P3">P3 · 低频与易用性</option>
                  </select>
                </div>
                <div>
                  <label className="mb-1 block font-medium text-muted-foreground">用例类型</label>
                  <select
                    value={editor.case_type}
                    onChange={(e) =>
                      setEditor({ ...editor, case_type: e.target.value as TestCaseType })
                    }
                    className="h-8 w-full rounded-lg border border-border bg-background px-2 outline-none"
                  >
                    <option value="functional">功能测试</option>
                    <option value="api">接口契约</option>
                    <option value="e2e">端到端 / UI</option>
                    <option value="unit">单元测试</option>
                    <option value="security">安全 / 权限边界</option>
                    <option value="performance">性能压测</option>
                  </select>
                </div>
              </div>

              <div>
                <label className="mb-1 block font-medium text-muted-foreground">用例标题 *</label>
                <input
                  value={editor.title}
                  onChange={(e) => setEditor({ ...editor, title: e.target.value })}
                  placeholder="一句话描述验证点，例如：储值本金消费不重复计入外部渠道流水"
                  className="h-8 w-full rounded-lg border border-border bg-background px-2.5 outline-none focus:border-primary"
                />
              </div>

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1 block font-medium text-muted-foreground">执行方式</label>
                  <select
                    value={editor.automation}
                    onChange={(e) =>
                      setEditor({ ...editor, automation: e.target.value as TestAutomationMode })
                    }
                    className="h-8 w-full rounded-lg border border-border bg-background px-2 outline-none"
                  >
                    <option value="manual">手工验收</option>
                    <option value="agent">智能体自动代跑（浏览器/真机/API）</option>
                    <option value="command">自动化命令 / 单测脚本</option>
                  </select>
                </div>
                <div>
                  <label className="mb-1 block font-medium text-muted-foreground">
                    关联看板需求任务（可选）
                  </label>
                  <select
                    value={editor.linked_task_id}
                    onChange={(e) => setEditor({ ...editor, linked_task_id: e.target.value })}
                    className="h-8 w-full rounded-lg border border-border bg-background px-2 outline-none"
                  >
                    <option value="">不绑定任务</option>
                    {tasks
                      .filter((t) => !t.parent_id)
                      .map((t) => (
                        <option key={t.id} value={t.id}>
                          {t.title}
                        </option>
                      ))}
                  </select>
                </div>
              </div>

              {editor.automation !== 'manual' && (
                <div>
                  <label className="mb-1 block font-medium text-muted-foreground">
                    自动化命令 / 脚本入口（可选，供智能体直接执行）
                  </label>
                  <input
                    value={editor.automation_cmd}
                    onChange={(e) => setEditor({ ...editor, automation_cmd: e.target.value })}
                    placeholder="例如：pnpm test e2e/booking.spec.ts 或 cargo test -p astmora-server"
                    className="h-8 w-full rounded-lg border border-border bg-background px-2.5 font-mono text-[11.5px] outline-none focus:border-primary"
                  />
                </div>
              )}

              <div>
                <label className="mb-1 block font-medium text-muted-foreground">前置条件</label>
                <input
                  value={editor.preconditions}
                  onChange={(e) => setEditor({ ...editor, preconditions: e.target.value })}
                  placeholder="例如：已登录测试门店账号，测试会员储值余额 >= 500 元"
                  className="h-8 w-full rounded-lg border border-border bg-background px-2.5 outline-none focus:border-primary"
                />
              </div>

              <div className="space-y-2">
                <div className="flex items-center justify-between">
                  <label className="font-medium text-muted-foreground">操作步骤与预期结果</label>
                  <button
                    type="button"
                    onClick={() =>
                      setEditor({
                        ...editor,
                        steps: [...editor.steps, { step: '', expected: '' }],
                      })
                    }
                    className="text-primary hover:underline"
                  >
                    + 添加步骤
                  </button>
                </div>
                {editor.steps.map((st, idx) => (
                  <div key={idx} className="flex items-start gap-2">
                    <span className="mt-2 w-5 shrink-0 text-center font-mono text-muted-foreground">
                      {idx + 1}.
                    </span>
                    <input
                      value={st.step}
                      onChange={(e) => {
                        const copy = [...editor.steps]
                        copy[idx] = { ...copy[idx], step: e.target.value }
                        setEditor({ ...editor, steps: copy })
                      }}
                      placeholder="操作步骤…"
                      className="h-8 flex-1 rounded-lg border border-border bg-background px-2.5 outline-none focus:border-primary"
                    />
                    <input
                      value={st.expected}
                      onChange={(e) => {
                        const copy = [...editor.steps]
                        copy[idx] = { ...copy[idx], expected: e.target.value }
                        setEditor({ ...editor, steps: copy })
                      }}
                      placeholder="预期结果…"
                      className="h-8 flex-1 rounded-lg border border-border bg-background px-2.5 outline-none focus:border-primary"
                    />
                    {editor.steps.length > 1 && (
                      <button
                        type="button"
                        onClick={() =>
                          setEditor({
                            ...editor,
                            steps: editor.steps.filter((_, i) => i !== idx),
                          })
                        }
                        className="mt-1.5 rounded p-1 text-muted-foreground hover:text-destructive"
                      >
                        <X size={13} />
                      </button>
                    )}
                  </div>
                ))}
              </div>
            </div>

            <div className="flex items-center justify-end gap-2 border-t border-border px-4 py-3">
              <button
                type="button"
                onClick={() => setEditor(null)}
                className="h-8 rounded-lg border border-border px-3 hover:bg-accent"
              >
                取消
              </button>
              <button
                type="button"
                disabled={editorBusy}
                onClick={() => void submitCaseEditor()}
                className="h-8 rounded-lg bg-primary px-4 font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
              >
                {editorBusy ? '保存中…' : '保存用例'}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Create Test Run Modal */}
      {newRunOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
          onClick={() => !runBusy && setNewRunOpen(false)}
        >
          <div
            role="dialog"
            aria-modal="true"
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md space-y-3 rounded-2xl border border-border-accent bg-popover p-4 text-xs shadow-2xl"
          >
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-foreground">发起回归测试轮次</h3>
              <button
                type="button"
                onClick={() => setNewRunOpen(false)}
                className="rounded p-1 text-muted-foreground hover:bg-accent"
              >
                <X size={15} />
              </button>
            </div>

            {runErr && (
              <div className="rounded-lg border border-destructive/40 bg-destructive/15 px-3 py-2 text-destructive">
                {runErr}
              </div>
            )}

            <div>
              <label className="mb-1 block font-medium text-muted-foreground">轮次名称 *</label>
              <input
                value={runName}
                onChange={(e) => setRunName(e.target.value)}
                placeholder="例如：v1.2 发版 P0 冒烟回归"
                className="h-8 w-full rounded-lg border border-border bg-background px-2.5 outline-none focus:border-primary"
              />
            </div>

            <div className="grid grid-cols-2 gap-3">
              <div>
                <label className="mb-1 block font-medium text-muted-foreground">目标环境</label>
                <select
                  value={runEnv}
                  onChange={(e) => setRunEnv(e.target.value)}
                  className="h-8 w-full rounded-lg border border-border bg-background px-2 outline-none"
                >
                  <option value="dev">Dev 开发环境</option>
                  <option value="staging">Test / 预发环境</option>
                  <option value="prod">Prod 生产验证</option>
                  <option value="android">Android 真机</option>
                  <option value="desktop">桌面客户端</option>
                </select>
              </div>
              <div>
                <label className="mb-1 block font-medium text-muted-foreground">圈选用例范围</label>
                <select
                  value={runScope}
                  onChange={(e) => setRunScope(e.target.value as typeof runScope)}
                  className="h-8 w-full rounded-lg border border-border bg-background px-2 outline-none"
                >
                  <option value="all">全部有效用例</option>
                  <option value="p0p1">仅 P0 + P1 核心用例</option>
                  <option value="failed">仅失败 / 阻塞 / 未测项</option>
                  <option value="module">按指定模块圈选</option>
                </select>
              </div>
            </div>

            {runScope === 'module' && (
              <div>
                <label className="mb-1 block font-medium text-muted-foreground">选择模块</label>
                <input
                  list="tc-module-suggestions"
                  value={runModule}
                  onChange={(e) => setRunModule(e.target.value)}
                  placeholder="输入模块名称…"
                  className="h-8 w-full rounded-lg border border-border bg-background px-2.5 outline-none focus:border-primary"
                />
              </div>
            )}

            <div>
              <label className="mb-1 block font-medium text-muted-foreground">轮次说明（可选）</label>
              <input
                value={runDesc}
                onChange={(e) => setRunDesc(e.target.value)}
                placeholder="例如：上线前财务实收与预约看板专项回归"
                className="h-8 w-full rounded-lg border border-border bg-background px-2.5 outline-none focus:border-primary"
              />
            </div>

            <div className="flex justify-end gap-2 pt-2">
              <button
                type="button"
                onClick={() => setNewRunOpen(false)}
                className="h-8 rounded-lg border border-border px-3 hover:bg-accent"
              >
                取消
              </button>
              <button
                type="button"
                disabled={runBusy}
                onClick={() => void handleCreateRun()}
                className="h-8 rounded-lg bg-primary px-4 font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
              >
                {runBusy ? '创建中…' : '创建并开始测试'}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* AI Generate Test Cases Modal */}
      {aiModalOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
          onClick={() => !aiBusy && setAiModalOpen(false)}
        >
          <div
            role="dialog"
            aria-modal="true"
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md space-y-3 rounded-2xl border border-border-accent bg-popover p-4 text-xs shadow-2xl"
          >
            <div className="flex items-center justify-between">
              <div className="flex items-center gap-1.5">
                <Sparkles size={14} className="text-violet-400" />
                <h3 className="text-sm font-semibold text-foreground">AI 自动生成测试用例</h3>
              </div>
              <button
                type="button"
                onClick={() => setAiModalOpen(false)}
                className="rounded p-1 text-muted-foreground hover:bg-accent"
              >
                <X size={15} />
              </button>
            </div>
            <p className="text-muted-foreground">
              项目负责人将结合本项目源码结构、接口逻辑与看板任务，自动设计正反例并直接写入当前项目的「测试」库。
            </p>
            <div>
              <label className="mb-1 block font-medium text-muted-foreground">
                聚焦模块（留空则覆盖全项目核心链路）
              </label>
              <input
                value={aiModule}
                onChange={(e) => setAiModule(e.target.value)}
                placeholder="例如：储值结算 / 渠道路由 / 候选词输入"
                className="h-8 w-full rounded-lg border border-border bg-background px-2.5 outline-none focus:border-primary"
              />
            </div>
            <div>
              <label className="mb-1 block font-medium text-muted-foreground">
                关联需求任务（可选）
              </label>
              <select
                value={aiTaskId}
                onChange={(e) => setAiTaskId(e.target.value)}
                className="h-8 w-full rounded-lg border border-border bg-background px-2 outline-none"
              >
                <option value="">不限定特定任务</option>
                {tasks
                  .filter((t) => !t.parent_id)
                  .map((t) => (
                    <option key={t.id} value={t.id}>
                      {t.title}
                    </option>
                  ))}
              </select>
            </div>
            <div>
              <label className="mb-1 block font-medium text-muted-foreground">
                补充重点说明（可选）
              </label>
              <textarea
                rows={3}
                value={aiPrompt}
                onChange={(e) => setAiPrompt(e.target.value)}
                placeholder="例如：重点覆盖并发幂等、跨门店权限越权、金额分转元精度…"
                className="w-full rounded-lg border border-border bg-background p-2.5 outline-none focus:border-primary"
              />
            </div>
            <div className="flex justify-end gap-2 pt-1">
              <button
                type="button"
                onClick={() => setAiModalOpen(false)}
                className="h-8 rounded-lg border border-border px-3 hover:bg-accent"
              >
                取消
              </button>
              <button
                type="button"
                disabled={aiBusy}
                onClick={() => void handleAiGenerate()}
                className="inline-flex h-8 items-center gap-1 rounded-lg bg-violet-600 px-4 font-medium text-white hover:bg-violet-500 disabled:opacity-50"
              >
                <Sparkles size={12.5} />
                <span>{aiBusy ? '派发中…' : '立即生成'}</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Import JSON Modal */}
      {importOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4"
          onClick={() => !importBusy && setImportOpen(false)}
        >
          <div
            role="dialog"
            aria-modal="true"
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-lg space-y-3 rounded-2xl border border-border-accent bg-popover p-4 text-xs shadow-2xl"
          >
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-semibold text-foreground">批量导入 JSON 测试用例</h3>
              <button
                type="button"
                onClick={() => setImportOpen(false)}
                className="rounded p-1 text-muted-foreground hover:bg-accent"
              >
                <X size={15} />
              </button>
            </div>
            {importErr && (
              <div className="rounded-lg border border-destructive/40 bg-destructive/15 px-3 py-2 text-destructive">
                {importErr}
              </div>
            )}
            <textarea
              rows={8}
              value={importText}
              onChange={(e) => setImportText(e.target.value)}
              placeholder={`[\n  {\n    "module": "核心模块",\n    "title": "示例用例标题",\n    "priority": "P0",\n    "steps": [{ "step": "操作步骤", "expected": "预期结果" }]\n  }\n]`}
              className="w-full rounded-lg border border-border bg-background p-2.5 font-mono text-[11px] outline-none focus:border-primary"
            />
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setImportOpen(false)}
                className="h-8 rounded-lg border border-border px-3 hover:bg-accent"
              >
                取消
              </button>
              <button
                type="button"
                disabled={importBusy}
                onClick={async () => {
                  setImportBusy(true)
                  setImportErr('')
                  try {
                    const res = await importProjectTestCasesApi(project.id, importText)
                    setImportOpen(false)
                    setImportText('')
                    invalidateTests()
                    setBanner({ text: `成功导入 ${res.imported} 条测试用例` })
                  } catch (e) {
                    setImportErr(e instanceof Error ? e.message : '导入失败')
                  } finally {
                    setImportBusy(false)
                  }
                }}
                className="h-8 rounded-lg bg-primary px-4 font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
              >
                {importBusy ? '导入中…' : '确认导入'}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
