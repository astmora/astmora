import React, { useMemo, useRef, useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  CopyPlus,
  Cpu,
  Download,
  FileCode2,
  FilePlus2,
  FileText,
  Folder,
  FolderOpen,
  FolderPlus,
  Frame as FrameIcon,
  Layers,
  MessageSquare,
  MoreHorizontal,
  PanelLeftClose,
  Pencil,
  Smartphone,
  Sparkles,
  Trash2,
  Upload,
} from "lucide-react";
import { ModalShell } from "@/components/ui";
import type { CanvasBlock, CanvasBoard, CanvasBoardIcon, ScreenNodeData } from "@/types";

export type BoardStarterTemplate = "blank" | "prd" | "ui" | "arch" | "meeting";

export const BOARD_TEMPLATES: {
  id: BoardStarterTemplate;
  name: string;
  desc: string;
  icon: CanvasBoardIcon;
}[] = [
  { id: "blank", name: "空白画布", desc: "纯白无限空间，自由粘贴图文表码与原型", icon: "canvas" },
  { id: "prd", name: "需求分析画布", desc: "含「背景目标」「业务流程图」「核心字段表」3 个标准分区", icon: "prd" },
  { id: "ui", name: "UI 交互流画布", desc: "预置可交互原型屏起步区 + 评审便签区", icon: "ui" },
  { id: "arch", name: "技术架构与数据画布", desc: "含架构 Mermaid 图 + SQL/API 代码卡 + 字段字典表", icon: "arch" },
  { id: "meeting", name: "评审与脑暴白板", desc: "含议题文档卡 + 多色便签墙 + 行动项清单", icon: "meeting" },
];

function renderBoardIcon(icon: CanvasBoardIcon, className = "w-3.5 h-3.5 shrink-0") {
  if (icon === "prd") return <FileText className={`${className} text-[var(--accent)]`} />;
  if (icon === "ui") return <Smartphone className={`${className} text-sky-500`} />;
  if (icon === "arch") return <Cpu className={`${className} text-indigo-500`} />;
  if (icon === "meeting") return <MessageSquare className={`${className} text-amber-500`} />;
  return <Layers className={`${className} text-[var(--accent)]`} />;
}

interface BoardTreeSidebarProps {
  boards: CanvasBoard[];
  activeBoardId: string;
  allScreens: ScreenNodeData[];
  allBlocks: CanvasBlock[];
  canWrite: boolean;
  onSelectBoard: (boardId: string) => void;
  onCreateBoard: (opts: {
    name: string;
    parentId?: string | null;
    template: BoardStarterTemplate;
    icon: CanvasBoardIcon;
    aiPrompt?: string;
  }) => Promise<void>;
  onCreateFolder: (name: string) => Promise<void>;
  onRenameBoard: (board: CanvasBoard, nextName: string) => Promise<void>;
  onDuplicateBoard?: (board: CanvasBoard) => Promise<void>;
  onMoveBoardToFolder: (board: CanvasBoard, folderId: string | null) => Promise<void>;
  onDeleteBoard: (board: CanvasBoard) => Promise<void>;
  onExportBoardJsonCanvas: (board: CanvasBoard) => void;
  onExportBoardMarkdown: (board: CanvasBoard) => void;
  onImportJsonCanvasFile: (file: File, targetBoardId?: string) => Promise<void>;
  onFocusFrame: (frameId: string) => void;
  onCollapse: () => void;
}

export function BoardTreeSidebar({
  boards,
  activeBoardId,
  allScreens,
  allBlocks,
  canWrite,
  onSelectBoard,
  onCreateBoard,
  onCreateFolder,
  onRenameBoard,
  onDuplicateBoard,
  onMoveBoardToFolder,
  onDeleteBoard,
  onExportBoardJsonCanvas,
  onExportBoardMarkdown,
  onImportJsonCanvasFile,
  onFocusFrame,
  onCollapse,
}: BoardTreeSidebarProps) {
  const importInputRef = useRef<HTMLInputElement>(null);
  const [collapsedFolders, setCollapsedFolders] = useState<Set<string>>(new Set());
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editingName, setEditingName] = useState("");
  const [menuBoardId, setMenuBoardId] = useState<string | null>(null);

  const [newBoardModal, setNewBoardModal] = useState<{ open: boolean; parentId: string | null }>({
    open: false,
    parentId: null,
  });
  const [newBoardName, setNewBoardName] = useState("");
  const [newBoardTpl, setNewBoardTpl] = useState<BoardStarterTemplate>("prd");
  const [newBoardAiPrompt, setNewBoardAiPrompt] = useState("");
  const [creating, setCreating] = useState(false);

  const [creatingFolder, setCreatingFolder] = useState(false);
  const [folderNameDraft, setFolderNameDraft] = useState("");
  const [dragBoardId, setDragBoardId] = useState<string | null>(null);
  const [dropTargetId, setDropTargetId] = useState<string | "__root__" | null>(null);

  const folders = useMemo(
    () => boards.filter((b) => b.nodeType === "folder"),
    [boards]
  );
  const boardFiles = useMemo(
    () => boards.filter((b) => b.nodeType !== "folder"),
    [boards]
  );

  const countByBoard = useMemo(() => {
    const map = new Map<string, number>();
    for (const s of allScreens) {
      const bid = s.boardId || "board-main";
      map.set(bid, (map.get(bid) ?? 0) + 1);
    }
    for (const b of allBlocks) {
      if (b.blockType === "frame") continue;
      const bid = b.boardId || "board-main";
      map.set(bid, (map.get(bid) ?? 0) + 1);
    }
    return map;
  }, [allScreens, allBlocks]);

  const activeBoardFrames = useMemo(
    () =>
      allBlocks
        .filter(
          (b) =>
            b.blockType === "frame" &&
            (b.boardId || "board-main") === activeBoardId
        )
        .sort((a, b) => (Math.abs(a.y - b.y) > 160 ? a.y - b.y : a.x - b.x)),
    [allBlocks, activeBoardId]
  );

  const folderIdSet = useMemo(() => new Set(folders.map((f) => f.id)), [folders]);
  const rootBoards = useMemo(
    () => boardFiles.filter((b) => !b.parentId || !folderIdSet.has(b.parentId)),
    [boardFiles, folderIdSet]
  );

  const toggleFolder = (fid: string) => {
    setCollapsedFolders((prev) => {
      const next = new Set(prev);
      if (next.has(fid)) next.delete(fid);
      else next.add(fid);
      return next;
    });
  };

  const startRename = (b: CanvasBoard) => {
    setMenuBoardId(null);
    setEditingId(b.id);
    setEditingName(b.name);
  };

  const commitRename = async (b: CanvasBoard) => {
    const clean = editingName.trim();
    setEditingId(null);
    if (clean && clean !== b.name) {
      await onRenameBoard(b, clean);
    }
  };

  const submitNewBoard = async (e: React.FormEvent) => {
    e.preventDefault();
    if (creating) return;
    setCreating(true);
    try {
      const tplMeta = BOARD_TEMPLATES.find((t) => t.id === newBoardTpl) ?? BOARD_TEMPLATES[0];
      const name = newBoardName.trim() || tplMeta.name;
      await onCreateBoard({
        name,
        parentId: newBoardModal.parentId,
        template: newBoardTpl,
        icon: tplMeta.icon,
        aiPrompt: newBoardAiPrompt.trim() || undefined,
      });
      setNewBoardModal({ open: false, parentId: null });
      setNewBoardName("");
      setNewBoardAiPrompt("");
    } finally {
      setCreating(false);
    }
  };

  const submitNewFolder = async (e: React.FormEvent) => {
    e.preventDefault();
    const clean = folderNameDraft.trim();
    if (!clean) return;
    await onCreateFolder(clean);
    setFolderNameDraft("");
    setCreatingFolder(false);
  };

  const renderBoardRow = (b: CanvasBoard, indented = false) => {
    const active = b.id === activeBoardId;
    const itemCount = countByBoard.get(b.id) ?? 0;
    const isMenuOpen = menuBoardId === b.id;

    return (
      <div key={b.id} className="space-y-0.5">
        <div
          draggable={Boolean(canWrite && editingId !== b.id)}
          onDragStart={(e) => {
            if (!canWrite) return;
            setDragBoardId(b.id);
            e.dataTransfer.setData("text/x-astmora-board", b.id);
            e.dataTransfer.effectAllowed = "move";
          }}
          onDragEnd={() => {
            setDragBoardId(null);
            setDropTargetId(null);
          }}
          className={`group relative flex items-center gap-1.5 rounded-lg px-2 py-1.5 text-[12.5px] cursor-pointer transition ${
            indented ? "ml-4" : ""
          } ${dragBoardId === b.id ? "opacity-45" : ""} ${
            active
              ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
              : "text-[var(--text)]/85 hover:bg-[var(--surface-subtle)]"
          }`}
          onClick={() => onSelectBoard(b.id)}
          onDoubleClick={() => canWrite && startRename(b)}
        >
          {renderBoardIcon(b.icon)}
          {editingId === b.id ? (
            <input
              autoFocus
              value={editingName}
              onClick={(e) => e.stopPropagation()}
              onChange={(e) => setEditingName(e.target.value)}
              onBlur={() => void commitRename(b)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void commitRename(b);
                if (e.key === "Escape") setEditingId(null);
              }}
              className="flex-1 min-w-0 bg-[var(--panel)] border border-[var(--accent)] rounded px-1.5 py-0.5 text-[12px] text-[var(--text)] focus:outline-none"
            />
          ) : (
            <span className="flex-1 min-w-0 truncate">{b.name}</span>
          )}

          {itemCount > 0 && editingId !== b.id && (
            <span className="text-[10.5px] text-[var(--muted)] tabular-nums group-hover:hidden">
              {itemCount}
            </span>
          )}

          {editingId !== b.id && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                setMenuBoardId((cur) => (cur === b.id ? null : b.id));
              }}
              className="hidden group-hover:flex p-0.5 rounded hover:bg-black/10 dark:hover:bg-white/10 text-[var(--muted)] shrink-0"
              title="画布操作"
            >
              <MoreHorizontal className="w-3.5 h-3.5" />
            </button>
          )}

          {isMenuOpen && (
            <div
              onClick={(e) => e.stopPropagation()}
              className="absolute right-1 top-8 z-40 w-44 rounded-xl border border-[var(--line-strong)] bg-[var(--card)]/98 backdrop-blur-md shadow-2xl p-1 text-[12px] text-[var(--text)] space-y-0.5"
            >
              {canWrite && (
                <button
                  type="button"
                  onClick={() => startRename(b)}
                  className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--surface-subtle)]"
                >
                  <Pencil className="w-3.5 h-3.5 text-[var(--muted)]" />
                  <span>重命名</span>
                </button>
              )}
              {canWrite && onDuplicateBoard && (
                <button
                  type="button"
                  onClick={() => {
                    setMenuBoardId(null);
                    void onDuplicateBoard(b);
                  }}
                  className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--surface-subtle)]"
                >
                  <CopyPlus className="w-3.5 h-3.5 text-[var(--muted)]" />
                  <span>复制画布副本</span>
                </button>
              )}
              {canWrite && folders.length > 0 && (
                <div className="px-2 py-1">
                  <div className="text-[10.5px] text-[var(--muted)] mb-1">归类到文件夹</div>
                  <select
                    value={b.parentId || ""}
                    onChange={(e) => {
                      const val = e.target.value || null;
                      setMenuBoardId(null);
                      void onMoveBoardToFolder(b, val);
                    }}
                    className="w-full h-7 rounded-md border border-[var(--line)] bg-[var(--panel)] px-1.5 text-[11.5px]"
                  >
                    <option value="">（根目录）</option>
                    {folders.map((f) => (
                      <option key={f.id} value={f.id}>
                        {f.name}
                      </option>
                    ))}
                  </select>
                </div>
              )}
              <button
                type="button"
                onClick={() => {
                  setMenuBoardId(null);
                  onExportBoardJsonCanvas(b);
                }}
                className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--surface-subtle)]"
              >
                <FileCode2 className="w-3.5 h-3.5 text-[var(--accent)]" />
                <span>导出 .canvas</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuBoardId(null);
                  onExportBoardMarkdown(b);
                }}
                className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--surface-subtle)]"
              >
                <Download className="w-3.5 h-3.5 text-[var(--muted)]" />
                <span>导出 .md</span>
              </button>
              {canWrite && boardFiles.length > 1 && (
                <>
                  <div className="my-0.5 h-px bg-[var(--line)]" />
                  <button
                    type="button"
                    onClick={() => {
                      setMenuBoardId(null);
                      void onDeleteBoard(b);
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-rose-500 hover:bg-rose-500/10"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                    <span>移入回收站</span>
                  </button>
                </>
              )}
            </div>
          )}
        </div>

        {/* Active Board Embedded Frame Outline (BoardMix / Figma Page Sections) */}
        {active && activeBoardFrames.length > 0 && (
          <div className={`space-y-0.5 pb-1 ${indented ? "ml-8" : "ml-5"}`}>
            {activeBoardFrames.map((frm) => (
              <button
                key={frm.id}
                type="button"
                onClick={() => onFocusFrame(frm.id)}
                className="w-full flex items-center gap-1.5 px-2 py-1 rounded-md text-[11.5px] text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition truncate"
              >
                <FrameIcon className="w-3 h-3 shrink-0 opacity-70" />
                <span className="truncate">{frm.title || "分区"}</span>
              </button>
            ))}
          </div>
        )}
      </div>
    );
  };

  return (
    <aside
      onClick={() => menuBoardId && setMenuBoardId(null)}
      className="w-[228px] shrink-0 border-r border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-col select-none z-20"
    >
      {/* Header */}
      <div className="h-11 px-3 border-b border-[var(--line)] flex items-center justify-between gap-1 shrink-0">
        <span className="text-[12.5px] font-semibold text-[var(--text)] truncate">
          画布文件 ({boardFiles.length})
        </span>
        <div className="flex items-center gap-0.5 shrink-0">
          {canWrite && (
            <>
              <button
                type="button"
                onClick={() => {
                  setNewBoardModal({ open: true, parentId: null });
                  setNewBoardName("");
                  setNewBoardTpl("prd");
                }}
                title="新建画布文件"
                className="p-1.5 rounded-lg text-[var(--accent)] hover:bg-[var(--accent-soft)] transition"
              >
                <FilePlus2 className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                onClick={() => setCreatingFolder((v) => !v)}
                title="新建文件夹"
                className="p-1.5 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition"
              >
                <FolderPlus className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                onClick={() => importInputRef.current?.click()}
                title="导入标准 JSON Canvas 1.0 (.canvas) 文件"
                className="p-1.5 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition"
              >
                <Upload className="w-3.5 h-3.5" />
              </button>
              <input
                ref={importInputRef}
                type="file"
                accept=".canvas,.json,application/json"
                onChange={(e) => {
                  const f = e.target.files?.[0];
                  if (f) void onImportJsonCanvasFile(f);
                  e.target.value = "";
                }}
                className="hidden"
              />
            </>
          )}
          <button
            type="button"
            onClick={onCollapse}
            title="收起文件目录（专注全屏画布）"
            className="p-1.5 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition"
          >
            <PanelLeftClose className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>

      {/* Inline new folder input */}
      {creatingFolder && (
        <form onSubmit={submitNewFolder} className="p-2 border-b border-[var(--line)] flex gap-1.5">
          <input
            autoFocus
            value={folderNameDraft}
            onChange={(e) => setFolderNameDraft(e.target.value)}
            placeholder="例如：01 产品与需求"
            className="flex-1 min-w-0 h-7 px-2 rounded-lg border border-[var(--accent)] bg-[var(--panel)] text-[12px] focus:outline-none"
          />
          <button
            type="submit"
            className="h-7 px-2 rounded-lg bg-[var(--accent)] text-white text-[11.5px] font-medium shrink-0"
          >
            建
          </button>
        </form>
      )}

      {/* File & Folder Tree (supports Drag-and-Drop boards into folders or root) */}
      <div
        onDragOver={(e) => {
          const isBoardDrag =
            Boolean(dragBoardId) || Array.from(e.dataTransfer?.types || []).includes("text/x-astmora-board");
          if (!isBoardDrag) return;
          e.preventDefault();
          e.dataTransfer.dropEffect = "move";
          if (e.target === e.currentTarget) setDropTargetId("__root__");
        }}
        onDragLeave={(e) => {
          if (e.currentTarget.contains(e.relatedTarget as globalThis.Node | null)) return;
          setDropTargetId(null);
        }}
        onDrop={(e) => {
          const bid = dragBoardId || e.dataTransfer?.getData("text/x-astmora-board");
          if (!bid) return;
          e.preventDefault();
          const moving = boardFiles.find((b) => b.id === bid);
          setDragBoardId(null);
          setDropTargetId(null);
          if (moving && moving.parentId) {
            void onMoveBoardToFolder(moving, null);
          }
        }}
        className={`flex-1 overflow-y-auto p-2 space-y-1 transition-colors ${
          dropTargetId === "__root__" ? "bg-[var(--accent-soft)]/35 ring-1 ring-inset ring-[var(--accent)]/40" : ""
        }`}
      >
        {folders.map((folder) => {
          const isCollapsed = collapsedFolders.has(folder.id);
          const children = boardFiles.filter((b) => b.parentId === folder.id);
          const isDropHere = dropTargetId === folder.id;
          return (
            <div
              key={folder.id}
              data-folder-id={folder.id}
              onDragOver={(e) => {
                const isBoardDrag =
                  Boolean(dragBoardId) || Array.from(e.dataTransfer?.types || []).includes("text/x-astmora-board");
                if (!isBoardDrag) return;
                e.preventDefault();
                e.stopPropagation();
                e.dataTransfer.dropEffect = "move";
                if (dropTargetId !== folder.id) setDropTargetId(folder.id);
              }}
              onDrop={(e) => {
                const bid = dragBoardId || e.dataTransfer?.getData("text/x-astmora-board");
                if (!bid) return;
                e.preventDefault();
                e.stopPropagation();
                const moving = boardFiles.find((b) => b.id === bid);
                setDragBoardId(null);
                setDropTargetId(null);
                if (moving && moving.parentId !== folder.id) {
                  setCollapsedFolders((prev) => {
                    const next = new Set(prev);
                    next.delete(folder.id);
                    return next;
                  });
                  void onMoveBoardToFolder(moving, folder.id);
                }
              }}
              className={`space-y-0.5 rounded-xl transition ${
                isDropHere ? "bg-[var(--accent-soft)]/60 ring-1 ring-[var(--accent)]" : ""
              }`}
            >
              <div
                className="group flex items-center gap-1 rounded-lg px-1.5 py-1.5 text-[12px] font-semibold text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] cursor-pointer transition"
                onClick={() => toggleFolder(folder.id)}
                onDoubleClick={() => canWrite && startRename(folder)}
              >
                {isCollapsed ? (
                  <ChevronRight className="w-3.5 h-3.5 shrink-0" />
                ) : (
                  <ChevronDown className="w-3.5 h-3.5 shrink-0" />
                )}
                {isCollapsed ? (
                  <Folder className="w-3.5 h-3.5 text-amber-500 shrink-0" />
                ) : (
                  <FolderOpen className="w-3.5 h-3.5 text-amber-500 shrink-0" />
                )}
                {editingId === folder.id ? (
                  <input
                    autoFocus
                    value={editingName}
                    onClick={(e) => e.stopPropagation()}
                    onChange={(e) => setEditingName(e.target.value)}
                    onBlur={() => void commitRename(folder)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") void commitRename(folder);
                      if (e.key === "Escape") setEditingId(null);
                    }}
                    className="flex-1 min-w-0 bg-[var(--panel)] border border-[var(--accent)] rounded px-1 py-0.5 text-[12px] text-[var(--text)] focus:outline-none"
                  />
                ) : (
                  <span className="flex-1 min-w-0 truncate">{folder.name}</span>
                )}
                {canWrite && editingId !== folder.id && (
                  <div className="hidden group-hover:flex items-center gap-0.5 shrink-0">
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        setNewBoardModal({ open: true, parentId: folder.id });
                        setNewBoardName("");
                        setNewBoardTpl("prd");
                      }}
                      title="在此文件夹下新建画布"
                      className="p-0.5 rounded hover:bg-black/10 dark:hover:bg-white/10 text-[var(--accent)]"
                    >
                      <FilePlus2 className="w-3 h-3" />
                    </button>
                    <button
                      type="button"
                      onClick={(e) => {
                        e.stopPropagation();
                        void onDeleteBoard(folder);
                      }}
                      title="删除文件夹（内部画布自动保留到根目录）"
                      className="p-0.5 rounded hover:bg-rose-500/10 text-[var(--muted)] hover:text-rose-500"
                    >
                      <Trash2 className="w-3 h-3" />
                    </button>
                  </div>
                )}
              </div>

              {!isCollapsed && (
                <div className="space-y-0.5">
                  {children.length === 0 ? (
                    <div className="ml-6 px-2 py-1 text-[11px] text-[var(--muted)]/70 italic">
                      空文件夹
                    </div>
                  ) : (
                    children.map((b) => renderBoardRow(b, true))
                  )}
                </div>
              )}
            </div>
          );
        })}

        {rootBoards.map((b) => renderBoardRow(b, false))}
      </div>

      {/* Quick New Board Action + Footer Hint */}
      {canWrite && (
        <div className="px-2.5 pt-2 pb-1.5 border-t border-[var(--line)] shrink-0">
          <button
            type="button"
            onClick={() => {
              setNewBoardModal({ open: true, parentId: null });
              setNewBoardName("");
              setNewBoardTpl("prd");
            }}
            className="w-full h-8 rounded-xl border border-dashed border-[var(--line-strong)] hover:border-[var(--accent)] hover:bg-[var(--accent-soft)]/50 text-[12px] font-medium text-[var(--muted)] hover:text-[var(--accent)] flex items-center justify-center gap-1.5 transition"
          >
            <FilePlus2 className="w-3.5 h-3.5" />
            <span>新建画布 (.canvas)</span>
          </button>
        </div>
      )}
      <div
        title="快捷键：V 框选 · 空格拖拽平移 · Delete 删除 · Ctrl+Z/Shift+Z 撤销重做 · Ctrl+D 复制 · Ctrl+C/V 跨画布粘贴 · Enter 编辑卡片 · 0 适应视图"
        className="px-3 py-1.5 flex items-center justify-between text-[10.5px] text-[var(--muted)]/85 shrink-0 cursor-help"
      >
        <span>支持拖拽归类 · JSON Canvas 1.0</span>
        <span className="font-mono text-[10px] opacity-80">.canvas</span>
      </div>

      {/* New Board Creation Modal (with Starter Templates & AI 1-Sentence Board Gen) */}
      <ModalShell
        open={newBoardModal.open}
        onClose={() => setNewBoardModal({ open: false, parentId: null })}
        title="新建画布文件 (.canvas)"
        icon={<FilePlus2 className="w-4 h-4" />}
        maxWidth="max-w-xl"
      >
        <form onSubmit={submitNewBoard} className="space-y-4">
          <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
            {BOARD_TEMPLATES.map((tpl) => {
              const selected = newBoardTpl === tpl.id;
              return (
                <button
                  key={tpl.id}
                  type="button"
                  onClick={() => {
                    setNewBoardTpl(tpl.id);
                    if (!newBoardName.trim()) setNewBoardName(tpl.name === "空白画布" ? "" : tpl.name);
                  }}
                  className={`text-left p-3 rounded-xl border transition space-y-1 ${
                    selected
                      ? "border-[var(--accent)] bg-[var(--accent-soft)] ring-1 ring-[var(--accent)]"
                      : "border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--line-strong)]"
                  }`}
                >
                  <div className="flex items-center gap-1.5 text-[13px] font-semibold">
                    {renderBoardIcon(tpl.icon)}
                    <span>{tpl.name}</span>
                  </div>
                  <div className="text-[11.5px] text-[var(--muted)] leading-snug">{tpl.desc}</div>
                </button>
              );
            })}
          </div>

          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              画布名称 *
            </label>
            <input
              required
              autoFocus
              value={newBoardName}
              onChange={(e) => setNewBoardName(e.target.value)}
              placeholder="例如：支付异常处理流程、商城首页 UI 原型、订单数据模型"
              className="studio-input w-full"
            />
          </div>

          <div className="p-3 rounded-xl border border-[var(--accent)]/25 bg-[var(--accent-soft)]/35 space-y-1.5">
            <label className="flex items-center gap-1.5 text-[12px] font-semibold text-[var(--accent)]">
              <Sparkles className="w-3.5 h-3.5" />
              可选：让 AI 一句话直接帮你画满这张画布
            </label>
            <textarea
              rows={2}
              value={newBoardAiPrompt}
              onChange={(e) => setNewBoardAiPrompt(e.target.value)}
              placeholder="留空则按所选模板立即创建；填入想法（如：画出会员订阅续费的状态机流程图、套餐价格表和收银台原型），创建后自动派发给 AI 生成…"
              className="w-full rounded-lg border border-[var(--line)] bg-[var(--panel)] p-2 text-[12px] text-[var(--text)] focus:outline-none focus:border-[var(--accent)] resize-none"
            />
          </div>

          <div className="flex justify-end gap-2 pt-2 border-t border-[var(--line)]">
            <button
              type="button"
              onClick={() => setNewBoardModal({ open: false, parentId: null })}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="submit" disabled={creating} className="studio-btn-primary">
              {creating ? "创建中..." : newBoardAiPrompt.trim() ? "创建并让 AI 生成" : "创建画布"}
            </button>
          </div>
        </form>
      </ModalShell>
    </aside>
  );
}
