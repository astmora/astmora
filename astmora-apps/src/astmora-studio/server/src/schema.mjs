export const DEFAULT_LOCAL_WS_ID = "ws-local-default";

export const SCHEMA_SQL = `
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = OFF;
PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS workspaces (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    mode TEXT NOT NULL DEFAULT 'local',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workspace_members (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'member',
    created_at TEXT NOT NULL,
    UNIQUE(workspace_id, user_id)
);

CREATE TABLE IF NOT EXISTS studio_members (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    handle TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    avatar_url TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL DEFAULT 'member',
    relation TEXT NOT NULL DEFAULT 'hubnet',
    last_device TEXT NOT NULL DEFAULT '',
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    UNIQUE(workspace_id, id)
);
CREATE INDEX IF NOT EXISTS idx_studio_members_ws ON studio_members(workspace_id, last_seen_at DESC);

CREATE TABLE IF NOT EXISTS api_tokens (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    name TEXT NOT NULL,
    scope TEXT NOT NULL DEFAULT 'read_write',
    prefix TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    last_used_at TEXT,
    expires_at TEXT,
    created_at TEXT NOT NULL,
    revoked_at TEXT
);

CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    name TEXT NOT NULL,
    tagline TEXT NOT NULL DEFAULT '',
    platform TEXT NOT NULL DEFAULT 'mobile-h5',
    status TEXT NOT NULL DEFAULT 'active',
    visibility TEXT NOT NULL DEFAULT 'workspace',
    astmora_project_id TEXT NOT NULL DEFAULT '',
    repo_path TEXT NOT NULL DEFAULT '',
    tokens_json TEXT NOT NULL,
    user_roles_json TEXT NOT NULL DEFAULT '[]',
    feature_flags_json TEXT NOT NULL DEFAULT '{}',
    webhook_secret TEXT NOT NULL DEFAULT '',
    deploy_webhook_url TEXT NOT NULL DEFAULT '',
    active_epic_id TEXT NOT NULL DEFAULT '',
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_projects_ws ON projects(workspace_id, deleted_at);
CREATE INDEX IF NOT EXISTS idx_projects_astmora ON projects(astmora_project_id);

CREATE TABLE IF NOT EXISTS project_members (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'member',
    created_at TEXT NOT NULL,
    UNIQUE(project_id, user_id)
);

CREATE TABLE IF NOT EXISTS epics (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    name TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'in_progress',
    goals_json TEXT NOT NULL DEFAULT '[]',
    non_goals_json TEXT NOT NULL DEFAULT '[]',
    state_machine_mermaid TEXT NOT NULL DEFAULT '',
    snapshots_json TEXT NOT NULL DEFAULT '[]',
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, id)
);

CREATE TABLE IF NOT EXISTS modules (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    lead TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active',
    start_date TEXT,
    target_date TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_modules_proj ON modules(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS cycles (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    epic_id TEXT,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active',
    start_date TEXT NOT NULL,
    end_date TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_cycles_proj ON cycles(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS cycle_snapshots (
    id TEXT PRIMARY KEY,
    cycle_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    snapshot_date TEXT NOT NULL,
    total_items INTEGER NOT NULL,
    remaining_items INTEGER NOT NULL,
    remaining_hours REAL NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(cycle_id, snapshot_date)
);

CREATE TABLE IF NOT EXISTS prd_blocks (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    content TEXT NOT NULL DEFAULT '',
    priority TEXT NOT NULL DEFAULT 'P0',
    screen_ids_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'draft',
    checked INTEGER NOT NULL DEFAULT 0,
    audit_note_json TEXT,
    review_note TEXT,
    approved_by TEXT,
    approved_at TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, epic_id, id)
);

CREATE TABLE IF NOT EXISTS prd_snapshots (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    label TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    prd_blocks_json TEXT NOT NULL,
    tokens_json TEXT NOT NULL,
    screen_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_prd_snapshots_epic ON prd_snapshots(project_id, epic_id);

CREATE TABLE IF NOT EXISTS screens (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    board_id TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL DEFAULT 0,
    title TEXT NOT NULL,
    route TEXT NOT NULL DEFAULT '',
    viewport TEXT NOT NULL DEFAULT 'mobile',
    template TEXT NOT NULL DEFAULT 'live-html',
    summary TEXT NOT NULL DEFAULT '',
    x REAL NOT NULL DEFAULT 0,
    y REAL NOT NULL DEFAULT 0,
    linked_block_ids_json TEXT NOT NULL DEFAULT '[]',
    stale INTEGER NOT NULL DEFAULT 0,
    stale_reason TEXT,
    html_blob_sha256 TEXT,
    image_blob_sha256 TEXT,
    states_json TEXT NOT NULL DEFAULT '{}',
    custom_sections_json TEXT,
    revisions_json TEXT NOT NULL DEFAULT '[]',
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, epic_id, id)
);

CREATE TABLE IF NOT EXISTS flow_edges (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    board_id TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL,
    target TEXT NOT NULL,
    label TEXT NOT NULL DEFAULT '',
    condition TEXT,
    PRIMARY KEY (project_id, epic_id, id)
);

CREATE TABLE IF NOT EXISTS canvas_boards (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    parent_id TEXT,
    node_type TEXT NOT NULL DEFAULT 'board',
    name TEXT NOT NULL DEFAULT '主画布',
    icon TEXT NOT NULL DEFAULT 'canvas',
    description TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, epic_id, id)
);
CREATE INDEX IF NOT EXISTS idx_canvas_boards_epic ON canvas_boards(project_id, epic_id, deleted_at);

CREATE TABLE IF NOT EXISTS canvas_blocks (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    board_id TEXT NOT NULL DEFAULT '',
    block_type TEXT NOT NULL DEFAULT 'doc',
    title TEXT NOT NULL DEFAULT '',
    x REAL NOT NULL DEFAULT 0,
    y REAL NOT NULL DEFAULT 0,
    width REAL NOT NULL DEFAULT 360,
    height REAL NOT NULL DEFAULT 260,
    z_index INTEGER NOT NULL DEFAULT 0,
    color TEXT NOT NULL DEFAULT '',
    content TEXT NOT NULL DEFAULT '',
    data_json TEXT NOT NULL DEFAULT '{}',
    blob_sha256 TEXT,
    linked_block_id TEXT,
    sort_order INTEGER NOT NULL DEFAULT 0,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, epic_id, id)
);
CREATE INDEX IF NOT EXISTS idx_canvas_blocks_epic ON canvas_blocks(project_id, epic_id, deleted_at);

CREATE TABLE IF NOT EXISTS annotation_pins (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    screen_id TEXT NOT NULL,
    x_percent REAL NOT NULL DEFAULT 50,
    y_percent REAL NOT NULL DEFAULT 50,
    author_role TEXT NOT NULL DEFAULT 'pm',
    author_name TEXT NOT NULL DEFAULT '产品经理',
    selector TEXT,
    content TEXT NOT NULL,
    resolved INTEGER NOT NULL DEFAULT 0,
    linked_bug_id TEXT,
    ai_applied_note TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (project_id, epic_id, id)
);

CREATE TABLE IF NOT EXISTS work_items (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT,
    cycle_id TEXT,
    module_id TEXT,
    parent_id TEXT,
    sort_order REAL NOT NULL DEFAULT 0,
    item_type TEXT NOT NULL DEFAULT 'story',
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL DEFAULT 'fullstack',
    priority TEXT NOT NULL DEFAULT 'P0',
    severity TEXT,
    status TEXT NOT NULL DEFAULT 'todo',
    assignee TEXT NOT NULL DEFAULT '待认领',
    reporter TEXT NOT NULL DEFAULT '',
    estimate_hours REAL NOT NULL DEFAULT 4,
    branch_name TEXT,
    pr_url TEXT,
    start_date TEXT,
    due_date TEXT,
    labels_json TEXT NOT NULL DEFAULT '[]',
    linked_block_ids_json TEXT NOT NULL DEFAULT '[]',
    linked_screen_ids_json TEXT NOT NULL DEFAULT '[]',
    linked_story_id TEXT,
    linked_pin_id TEXT,
    stale INTEGER NOT NULL DEFAULT 0,
    stale_reason TEXT,
    checklist_json TEXT NOT NULL DEFAULT '[]',
    repro_steps TEXT NOT NULL DEFAULT '',
    resolution_note TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, id)
);
CREATE INDEX IF NOT EXISTS idx_work_items_proj ON work_items(project_id, item_type, deleted_at);
CREATE INDEX IF NOT EXISTS idx_work_items_epic ON work_items(project_id, epic_id);
CREATE INDEX IF NOT EXISTS idx_work_items_cycle ON work_items(project_id, cycle_id);
CREATE INDEX IF NOT EXISTS idx_work_items_module ON work_items(project_id, module_id);

CREATE TABLE IF NOT EXISTS work_item_relations (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    source_id TEXT NOT NULL,
    target_id TEXT NOT NULL,
    relation_type TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(project_id, source_id, target_id, relation_type)
);

CREATE TABLE IF NOT EXISTS intake_items (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT 'human',
    status TEXT NOT NULL DEFAULT 'pending',
    priority TEXT NOT NULL DEFAULT 'P1',
    linked_work_item_id TEXT,
    linked_screen_id TEXT,
    reporter TEXT NOT NULL DEFAULT '',
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_intake_proj ON intake_items(project_id, status, deleted_at);

CREATE TABLE IF NOT EXISTS saved_views (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    layout TEXT NOT NULL DEFAULT 'kanban',
    filters_json TEXT NOT NULL DEFAULT '{}',
    group_by TEXT NOT NULL DEFAULT 'status',
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_saved_views_proj ON saved_views(project_id);

CREATE TABLE IF NOT EXISTS api_specs (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    method TEXT NOT NULL,
    path TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    idempotent INTEGER NOT NULL DEFAULT 0,
    auth_required INTEGER NOT NULL DEFAULT 1,
    request_example TEXT NOT NULL DEFAULT '',
    response_example TEXT NOT NULL DEFAULT '{}',
    deleted_at TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, epic_id, id)
);

CREATE TABLE IF NOT EXISTS test_suites (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    parent_id TEXT,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_test_suites_proj ON test_suites(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS test_cases (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    suite_id TEXT,
    title TEXT NOT NULL,
    priority TEXT NOT NULL DEFAULT 'P0',
    case_type TEXT NOT NULL DEFAULT 'functional',
    review_status TEXT NOT NULL DEFAULT 'approved',
    linked_block_id TEXT,
    linked_screen_id TEXT,
    precondition TEXT NOT NULL DEFAULT '',
    steps_json TEXT NOT NULL DEFAULT '[]',
    expected TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'untested',
    last_runner TEXT,
    last_run_at TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, id)
);
CREATE INDEX IF NOT EXISTS idx_test_cases_epic ON test_cases(project_id, epic_id, deleted_at);

CREATE TABLE IF NOT EXISTS test_plans (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    test_case_ids_json TEXT NOT NULL DEFAULT '[]',
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_test_plans_proj ON test_plans(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS test_runs (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    epic_id TEXT,
    test_plan_id TEXT,
    name TEXT NOT NULL,
    environment TEXT NOT NULL DEFAULT 'staging',
    status TEXT NOT NULL DEFAULT 'active',
    due_date TEXT,
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_test_runs_proj ON test_runs(project_id);

CREATE TABLE IF NOT EXISTS test_run_results (
    id TEXT PRIMARY KEY,
    test_run_id TEXT NOT NULL,
    test_case_id TEXT NOT NULL,
    test_case_title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'untested',
    notes TEXT NOT NULL DEFAULT '',
    runner TEXT NOT NULL DEFAULT '',
    linked_bug_id TEXT,
    updated_at TEXT NOT NULL,
    UNIQUE(test_run_id, test_case_id)
);

CREATE TABLE IF NOT EXISTS releases (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    version_tag TEXT NOT NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'testing',
    notes TEXT NOT NULL DEFAULT '',
    gate_metrics_json TEXT NOT NULL,
    deploy_status TEXT NOT NULL DEFAULT '',
    deploy_response TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    PRIMARY KEY (project_id, id)
);

CREATE TABLE IF NOT EXISTS drive_nodes (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    parent_id TEXT,
    ancestor_path_json TEXT NOT NULL DEFAULT '[]',
    node_type TEXT NOT NULL,
    name TEXT NOT NULL,
    mount_local_path TEXT,
    current_version_id TEXT,
    current_blob_sha256 TEXT,
    version_count INTEGER NOT NULL DEFAULT 0,
    mime_type TEXT NOT NULL DEFAULT 'application/octet-stream',
    size_bytes INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL DEFAULT '',
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_drive_nodes_proj ON drive_nodes(project_id, parent_id, deleted_at);

CREATE TABLE IF NOT EXISTS drive_file_versions (
    id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    version_no INTEGER NOT NULL,
    blob_sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    mime_type TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_drive_versions_node ON drive_file_versions(node_id, version_no DESC);

CREATE TABLE IF NOT EXISTS drive_share_links (
    id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    token TEXT NOT NULL UNIQUE,
    passcode_hash TEXT,
    expires_at TEXT,
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS entity_attachments (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    drive_node_id TEXT NOT NULL,
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    UNIQUE(project_id, entity_type, entity_id, drive_node_id)
);
CREATE INDEX IF NOT EXISTS idx_attachments_entity ON entity_attachments(project_id, entity_type, entity_id);
CREATE INDEX IF NOT EXISTS idx_attachments_node ON entity_attachments(drive_node_id);

CREATE TABLE IF NOT EXISTS meeting_rooms (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    room_type TEXT NOT NULL DEFAULT 'video',
    access TEXT NOT NULL DEFAULT 'open',
    provider TEXT NOT NULL DEFAULT 'mesh',
    auto_record INTEGER NOT NULL DEFAULT 0,
    auto_transcribe INTEGER NOT NULL DEFAULT 0,
    active_screen_id TEXT,
    created_by TEXT NOT NULL DEFAULT '',
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_meeting_rooms_proj ON meeting_rooms(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS meeting_notes (
    id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    title TEXT NOT NULL,
    transcript TEXT NOT NULL DEFAULT '',
    summary TEXT NOT NULL DEFAULT '',
    action_items_json TEXT NOT NULL DEFAULT '[]',
    recording_node_id TEXT,
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS activity_events (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    action TEXT NOT NULL,
    summary TEXT NOT NULL,
    actor_type TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    actor_name TEXT NOT NULL,
    agent_run_id TEXT,
    diff_before_json TEXT,
    diff_after_json TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_activity_proj ON activity_events(project_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_activity_run ON activity_events(agent_run_id);

CREATE TABLE IF NOT EXISTS notifications (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    project_id TEXT,
    recipient_id TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    entity_type TEXT,
    entity_id TEXT,
    read_at TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_notifications_rcpt ON notifications(workspace_id, recipient_id, created_at DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS search_index USING fts5(
    entity_type UNINDEXED,
    entity_id UNINDEXED,
    project_id UNINDEXED,
    title,
    body,
    updated_at UNINDEXED
);

CREATE TABLE IF NOT EXISTS entity_comments (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    author_id TEXT NOT NULL,
    author_name TEXT NOT NULL,
    author_type TEXT NOT NULL DEFAULT 'human',
    body TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_entity_comments_lookup
    ON entity_comments (project_id, entity_type, entity_id, created_at);

CREATE TABLE IF NOT EXISTS chat_channels (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    topic TEXT NOT NULL DEFAULT '',
    channel_type TEXT NOT NULL DEFAULT 'public',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chat_channels_proj
    ON chat_channels (project_id, created_at);

CREATE TABLE IF NOT EXISTS chat_messages (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    channel_id TEXT NOT NULL,
    author_id TEXT NOT NULL,
    author_name TEXT NOT NULL,
    author_type TEXT NOT NULL DEFAULT 'human',
    body TEXT NOT NULL,
    linked_entity_type TEXT,
    linked_entity_id TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chat_messages_chan
    ON chat_messages (channel_id, created_at);

CREATE TABLE IF NOT EXISTS api_environments (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    base_url TEXT NOT NULL DEFAULT '',
    variables_json TEXT NOT NULL DEFAULT '{}',
    is_default INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_api_envs_proj ON api_environments(project_id);

CREATE TABLE IF NOT EXISTS api_collections (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    parent_id TEXT,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL DEFAULT 0,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_api_collections_proj ON api_collections(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS api_requests (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    collection_id TEXT,
    name TEXT NOT NULL,
    method TEXT NOT NULL DEFAULT 'GET',
    url TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'developing',
    headers_json TEXT NOT NULL DEFAULT '[]',
    query_params_json TEXT NOT NULL DEFAULT '[]',
    body_type TEXT NOT NULL DEFAULT 'none',
    body_content TEXT NOT NULL DEFAULT '',
    assertions_json TEXT NOT NULL DEFAULT '[]',
    extractors_json TEXT NOT NULL DEFAULT '[]',
    mock_enabled INTEGER NOT NULL DEFAULT 0,
    mock_status INTEGER NOT NULL DEFAULT 200,
    mock_body TEXT NOT NULL DEFAULT '{}',
    description TEXT NOT NULL DEFAULT '',
    linked_block_id TEXT,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_api_requests_proj ON api_requests(project_id, deleted_at);
CREATE INDEX IF NOT EXISTS idx_api_requests_coll ON api_requests(collection_id);

CREATE TABLE IF NOT EXISTS test_scenarios (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    environment_id TEXT,
    steps_json TEXT NOT NULL DEFAULT '[]',
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_test_scenarios_proj ON test_scenarios(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS automation_runs (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    target_type TEXT NOT NULL,
    target_id TEXT NOT NULL,
    target_name TEXT NOT NULL,
    environment_id TEXT,
    environment_name TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'passed',
    total_count INTEGER NOT NULL DEFAULT 0,
    passed_count INTEGER NOT NULL DEFAULT 0,
    failed_count INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    results_json TEXT NOT NULL DEFAULT '[]',
    triggered_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_automation_runs_proj ON automation_runs(project_id, created_at);

CREATE TABLE IF NOT EXISTS test_case_api_links (
    project_id TEXT NOT NULL,
    test_case_id TEXT NOT NULL,
    api_request_id TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, test_case_id)
);

CREATE TABLE IF NOT EXISTS git_links (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    work_item_id TEXT NOT NULL,
    link_type TEXT NOT NULL DEFAULT 'commit',
    ref_id TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    url TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT '',
    branch TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pushed',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_git_links_wi ON git_links(project_id, work_item_id, created_at);

CREATE TABLE IF NOT EXISTS ci_reports (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    epic_id TEXT,
    suite_name TEXT NOT NULL DEFAULT 'CI Pipeline',
    branch TEXT NOT NULL DEFAULT '',
    commit_sha TEXT NOT NULL DEFAULT '',
    pipeline_url TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'passed',
    total_count INTEGER NOT NULL DEFAULT 0,
    passed_count INTEGER NOT NULL DEFAULT 0,
    failed_count INTEGER NOT NULL DEFAULT 0,
    skipped_count INTEGER NOT NULL DEFAULT 0,
    coverage_pct REAL,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    failed_tests_json TEXT NOT NULL DEFAULT '[]',
    triggered_by TEXT NOT NULL DEFAULT 'ci',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ci_reports_proj ON ci_reports(project_id, created_at);

CREATE TABLE IF NOT EXISTS cycle_retros (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    cycle_id TEXT NOT NULL,
    went_well_json TEXT NOT NULL DEFAULT '[]',
    to_improve_json TEXT NOT NULL DEFAULT '[]',
    action_items_json TEXT NOT NULL DEFAULT '[]',
    summary TEXT NOT NULL DEFAULT '',
    updated_by TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    UNIQUE(project_id, cycle_id)
);

CREATE TABLE IF NOT EXISTS api_request_history (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    api_request_id TEXT,
    name TEXT NOT NULL DEFAULT '',
    method TEXT NOT NULL DEFAULT 'GET',
    url TEXT NOT NULL DEFAULT '',
    status_code INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    passed INTEGER NOT NULL DEFAULT 0,
    request_json TEXT NOT NULL DEFAULT '{}',
    response_json TEXT NOT NULL DEFAULT '{}',
    executed_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_api_history_proj ON api_request_history(project_id, created_at DESC);
`;
