from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
KT = ROOT / "app/src/main/kotlin/ai/astmora/workbench"

API = (KT / "WorkbenchApi.kt").read_text(encoding="utf-8")
BROWSER_CLIENT = (KT / "WorkbenchBrowserClient.kt").read_text(encoding="utf-8")
BROWSER_SHEET = (KT / "WorkbenchBrowserSheet.kt").read_text(encoding="utf-8")
BOARD = (KT / "ChatBoardSheet.kt").read_text(encoding="utf-8")
ROOT_UI = (KT / "WorkbenchRoot.kt").read_text(encoding="utf-8")
WORKSPACE = (KT / "WorkbenchWorkspace.kt").read_text(encoding="utf-8")
CONTACTS = (KT / "WorkbenchContacts.kt").read_text(encoding="utf-8")
CAPS = (KT / "WorkbenchCapabilitiesAndNotices.kt").read_text(encoding="utf-8")


def test_context_watermark_and_sse_done_and_file_preview_bugs_are_fixed() -> None:
    assert 'budget.long("total_tokens")' in API
    assert 'budget.long("context_tokens", 128_000L)' in API
    assert 'budget.long("hot_memory_tokens", 0L)' in API
    assert 'budget.long("pruned_saved_tokens", 0L)' in API
    assert '"done", "turn_done" -> ChatStreamEvent(' in API
    assert '"browser_open" -> ChatStreamEvent(' in API
    assert "fun parseWorkspaceFilePreviewJson(" in API
    assert "fun isPreviewableImagePath(" in API
    assert 'row.containsKey("content")' in API


def test_native_cdp_workbench_browser_is_wired_without_embedded_engine() -> None:
    assert "/api/browser/state" in BROWSER_CLIENT
    assert "/api/browser/open" in BROWSER_CLIENT
    assert "/api/browser/inspect" in BROWSER_CLIENT
    assert "/api/browser/logs" in BROWSER_CLIENT
    assert "/api/browser/control" in BROWSER_CLIENT
    assert "/api/browser/policy" in BROWSER_CLIENT
    assert "/api/browser/stream" in BROWSER_CLIENT
    assert "fun WorkbenchBrowserSheet(" in BROWSER_SHEET
    assert "formatInspectedElementContext(" in BROWSER_SHEET
    assert "formatBrowserLogsForAgent(" in BROWSER_SHEET
    assert "WorkbenchBrowserSheet(" in ROOT_UI
    assert "onBrowserOpen =" in ROOT_UI


def test_window_board_and_global_board_parity() -> None:
    assert "fun BoardContextWatermarkCard(" in BOARD
    assert "fun GlobalBoardDialog(" in BOARD
    assert "formatLocalShortDateTime(" in BOARD
    assert "formatScheduleCountdown(" in BOARD
    assert "GlobalBoardDialog(" in ROOT_UI
    assert "searchServerHistory(" in ROOT_UI
    assert "normalizeSessionId(frame.agentId, frame.session)" in ROOT_UI


def test_workspace_files_issues_contacts_and_mcp_parity() -> None:
    assert "saveWorkspaceTextFile(" in WORKSPACE
    assert "trashWorkspaceFile(" in WORKSPACE
    assert "uploadWorkspaceFile(" in WORKSPACE
    assert "fun EditWorkIssueDialog(" in WORKSPACE
    assert "relateWorkIssue(" in WORKSPACE
    assert "fun CreateAgentDialog(" in CONTACTS
    assert "fun AgentEmpowerEditorCard(" in CONTACTS
    assert "retireAgent(" in CONTACTS
    assert "saveHotMemory(" in CONTACTS
    assert "CapabilityCenterTab.Mcp" in CAPS
    assert "listMcpServers()" in CAPS
    assert "probeMcpServer(" in CAPS
