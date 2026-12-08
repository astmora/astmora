use std::{io::Write as _, path::PathBuf, sync::Arc};

use axum::{
    body::Body,
    http::{header, Method, Request, StatusCode},
};
use base64::Engine as _;
use flate2::{write::GzEncoder, Compression};
use serde_json::{json, Value};
use tempfile::tempdir;
use tower::util::ServiceExt;

use astmora_server::{
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        HUB_AGENT_ID,
    },
    http::{router, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore,
    },
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime},
};
use async_trait::async_trait;
use tokio::sync::watch;

struct DummyLlm;

#[async_trait]
impl LlmClient for DummyLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        Ok(CompletionResponse {
            id: "dummy".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "ok".into(),
            ..Default::default()
        })
    }
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn build_test_app(dir: &std::path::Path) -> axum::Router {
    let paths = DataPaths::from_data_dir(dir.join(".data"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared_db, None).unwrap();
    let caps = CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));

    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        Arc::new(DummyLlm),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir,
    );
    router(AppState {
        llm,
        runtime,
        workspace_root: dir.to_path_buf(),
        bus,
        devices,
        projects,
        config: ConfigStore::in_memory().unwrap(),
    })
}

fn make_zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    struct CdRec {
        name: Vec<u8>,
        offset: u32,
        crc: u32,
        size: u32,
    }
    let mut recs = Vec::new();
    for (name, data) in files {
        let offset = out.len() as u32;
        let name_bytes = name.as_bytes().to_vec();
        let size = data.len() as u32;
        let crc = crc32_simple(data);

        // Local file header (30 bytes)
        out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method = store
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&name_bytes);
        out.extend_from_slice(data);

        recs.push(CdRec {
            name: name_bytes,
            offset,
            crc,
            size,
        });
    }

    let cd_offset = out.len() as u32;
    for rec in &recs {
        out.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&rec.crc.to_le_bytes());
        out.extend_from_slice(&rec.size.to_le_bytes());
        out.extend_from_slice(&rec.size.to_le_bytes());
        out.extend_from_slice(&(rec.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&rec.offset.to_le_bytes());
        out.extend_from_slice(&rec.name);
    }
    let cd_size = (out.len() as u32) - cd_offset;
    let count = recs.len() as u16;

    // EOCD
    out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn crc32_simple(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn make_tar_gz_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = Vec::new();
    for (name, data) in files {
        let mut hdr = [0u8; 512];
        let nb = name.as_bytes();
        hdr[..nb.len().min(100)].copy_from_slice(&nb[..nb.len().min(100)]);
        hdr[100..108].copy_from_slice(b"0000644\0");
        hdr[108..116].copy_from_slice(b"0000000\0");
        hdr[116..124].copy_from_slice(b"0000000\0");
        let sz_oct = format!("{:011o}\0", data.len());
        hdr[124..136].copy_from_slice(sz_oct.as_bytes());
        hdr[136..148].copy_from_slice(b"00000000000\0");
        hdr[148..156].copy_from_slice(b"        ");
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let sum: u32 = hdr.iter().map(|&b| b as u32).sum();
        let chk = format!("{:06o}\0 ", sum);
        hdr[148..156].copy_from_slice(chk.as_bytes());
        tar.extend_from_slice(&hdr);
        tar.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            tar.resize(tar.len() + (512 - rem), 0);
        }
    }
    tar.resize(tar.len() + 1024, 0);
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&tar).unwrap();
    enc.finish().unwrap()
}

#[tokio::test]
async fn files_workbench_metadata_locks_versions_trash_search_and_batch() {
    let dir = tempdir().unwrap();
    let app = build_test_app(dir.path());
    let _ = HUB_AGENT_ID;

    // 1. Create files & test sorting + metadata badges
    for (p, content) in [
        (
            "docs/alpha.md",
            "# Alpha\nAstmora file workbench keyword: WorkbenchSearchHit\n",
        ),
        ("docs/zeta.txt", "small"),
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::post("/api/files/create")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "path": p, "content": content }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }

    // Update metadata (tags, note, starred)
    let meta_upd = app
        .clone()
        .oneshot(
            Request::put("/api/files/meta")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": "docs/alpha.md",
                        "tags": ["架构", "重点"],
                        "note": "核心设计文档",
                        "starred": true,
                        "custom_meta": { "owner": "alice" }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(meta_upd.status(), StatusCode::OK);

    // Listing sorted by size descending shows alpha.md before zeta.txt with starred + tags
    let list_json = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files?path=docs&sort=size&descending=true")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let items = list_json["items"].as_array().unwrap();
    assert_eq!(items[0]["name"], "alpha.md");
    assert_eq!(items[0]["starred"], true);
    assert_eq!(items[1]["name"], "zeta.txt");

    // 2. Edit lock conflict & release + COW version snapshots & restore
    let lock_resp = app
        .clone()
        .oneshot(
            Request::post("/api/files/lock")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "path": "docs/alpha.md", "owner": "alice", "reason": "reviewing" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(lock_resp.status(), StatusCode::OK);

    let locked_save = app
        .clone()
        .oneshot(
            Request::post("/api/files/text")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": "docs/alpha.md",
                        "content": "blocked edit",
                        "actor": "bob"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(locked_save.status(), StatusCode::LOCKED);

    let unlock_resp = app
        .clone()
        .oneshot(
            Request::delete("/api/files/lock")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "path": "docs/alpha.md", "owner": "alice" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unlock_resp.status(), StatusCode::OK);

    // Save twice to create automatic COW snapshots
    for next in ["v2 content\n", "v3 content\n"] {
        let s = app
            .clone()
            .oneshot(
                Request::post("/api/files/text")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "path": "docs/alpha.md", "content": next }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(s.status(), StatusCode::OK);
    }

    let vers = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/versions?path=docs/alpha.md")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let ver_list = vers["versions"].as_array().unwrap();
    assert!(ver_list.len() >= 2);
    let oldest_id = ver_list.last().unwrap()["id"].as_str().unwrap().to_owned();

    let read_ver = read_json(
        app.clone()
            .oneshot(
                Request::get(format!("/api/files/versions/read?id={oldest_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(read_ver["content"]
        .as_str()
        .unwrap()
        .contains("WorkbenchSearchHit"));

    let restore_ver = app
        .clone()
        .oneshot(
            Request::post("/api/files/versions/restore")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "id": oldest_id }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(restore_ver.status(), StatusCode::OK);
    assert!(std::fs::read_to_string(dir.path().join("docs/alpha.md"))
        .unwrap()
        .contains("WorkbenchSearchHit"));

    // 3. Search (filename + content) & Virtual Views
    let search_json = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/search?q=WorkbenchSearchHit&include_content=true")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let hits = search_json["items"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["path"], "docs/alpha.md");
    assert_eq!(hits[0]["snippets"][0]["line"], 2);

    let starred_v = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/virtual?view=starred")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(starred_v["items"][0]["path"], "docs/alpha.md");

    let tags_v = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/virtual?view=tags")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(!tags_v["tags"].as_array().unwrap().is_empty());

    // 4. Trash lifecycle: batch trash -> list -> restore -> trash -> empty
    let batch_trash = app
        .clone()
        .oneshot(
            Request::post("/api/files/batch")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "op": "trash", "paths": ["docs/zeta.txt"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(batch_trash.status(), StatusCode::OK);
    assert!(!dir.path().join("docs/zeta.txt").exists());

    let trash_list = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/trash")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let trash_items = trash_list["items"].as_array().unwrap();
    assert_eq!(trash_items.len(), 1);
    let trash_name = trash_items[0]["trash_name"].as_str().unwrap().to_owned();
    assert_eq!(trash_items[0]["original_path"], "docs/zeta.txt");

    let restore_trash = read_json(
        app.clone()
            .oneshot(
                Request::post("/api/files/trash/restore")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "trash_name": trash_name }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(restore_trash["restored_to"], "docs/zeta.txt");
    assert!(dir.path().join("docs/zeta.txt").is_file());

    // Trash again and empty
    let _ = app
        .clone()
        .oneshot(
            Request::post("/api/files/trash")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "path": "docs/zeta.txt" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let empty_resp = read_json(
        app.clone()
            .oneshot(
                Request::post("/api/files/trash/empty")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(empty_resp["removed_count"], 1);
}

#[tokio::test]
async fn files_chunked_upload_archive_office_hex_shares_and_webdav() {
    let dir = tempdir().unwrap();
    let app = build_test_app(dir.path());

    // 1. Chunked resumable upload
    let payload_bytes = vec![b'A'; 128 * 1024]; // 128KB
    let init_json = read_json(
        app.clone()
            .oneshot(
                Request::post("/api/files/upload/init")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "path": "uploads",
                            "name": "big.bin",
                            "total_size": payload_bytes.len(),
                            "chunk_size": 65536
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let upload_id = init_json["upload_id"].as_str().unwrap().to_owned();
    assert_eq!(init_json["total_chunks"], 2);

    for idx in [0usize, 1usize] {
        let start = idx * 65536;
        let chunk = payload_bytes[start..start + 65536].to_vec();
        let r = app
            .clone()
            .oneshot(
                Request::put(format!(
                    "/api/files/upload/chunk?upload_id={upload_id}&index={idx}"
                ))
                .body(Body::from(chunk))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }

    let comp = read_json(
        app.clone()
            .oneshot(
                Request::post("/api/files/upload/complete")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "upload_id": upload_id }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(comp["entry"]["path"], "uploads/big.bin");
    assert_eq!(
        std::fs::read(dir.path().join("uploads/big.bin")).unwrap(),
        payload_bytes
    );

    // Hex preview
    let hex_json = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/hex?path=uploads/big.bin&offset=0&length=32")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(hex_json["length"], 32);

    // 2. Archive (.zip + .tar.gz) + ZIP-slip safety + Office (.docx/.xlsx/.pptx)
    let zip_bytes = make_zip_bytes(&[
        ("hello/readme.txt", b"zip inside content"),
        ("../evil.txt", b"bad"),
    ]);
    std::fs::write(dir.path().join("bundle.zip"), &zip_bytes).unwrap();
    let tgz_bytes = make_tar_gz_bytes(&[("nested/note.md", b"# Tar Note")]);
    std::fs::write(dir.path().join("bundle.tgz"), &tgz_bytes).unwrap();

    let zip_list = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/archive/list?path=bundle.zip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let z_entries = zip_list["entries"].as_array().unwrap();
    assert_eq!(z_entries.len(), 1); // ../evil.txt rejected!
    assert_eq!(z_entries[0]["path"], "hello/readme.txt");

    let zip_read = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/archive/read?path=bundle.zip&entry=hello/readme.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(zip_read["content"], "zip inside content");

    let zip_extract = read_json(
        app.clone()
            .oneshot(
                Request::post("/api/files/archive/extract")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "path": "bundle.zip", "target_dir": "out_zip" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(zip_extract["count"], 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out_zip/hello/readme.txt")).unwrap(),
        "zip inside content"
    );

    let tgz_read = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/archive/read?path=bundle.tgz&entry=nested/note.md")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(tgz_read["content"], "# Tar Note");

    // Minimal valid .docx, .xlsx, .pptx
    let docx_bytes = make_zip_bytes(&[(
        "word/document.xml",
        br#"<w:document><w:body><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Doc Title</w:t></w:r></w:p><w:p><w:r><w:t>Body text</w:t></w:r></w:p></w:body></w:document>"#,
    )]);
    std::fs::write(dir.path().join("sample.docx"), &docx_bytes).unwrap();
    let docx_prev = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/office/preview?path=sample.docx")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(docx_prev["kind"], "docx");
    assert_eq!(docx_prev["blocks"][0]["text"], "Doc Title");

    let xlsx_bytes = make_zip_bytes(&[
        ("xl/sharedStrings.xml", br#"<sst><si><t>Name</t></si><si><t>Score</t></si></sst>"#),
        ("xl/workbook.xml", br#"<workbook><sheets><sheet name="Grades" r:id="rId1"/></sheets></workbook>"#),
        ("xl/_rels/workbook.xml.rels", br#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#),
        ("xl/worksheets/sheet1.xml", br#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Alice</t></is></c><c r="B2" t="n"><v>99</v></c></row></sheetData></worksheet>"#),
    ]);
    std::fs::write(dir.path().join("sample.xlsx"), &xlsx_bytes).unwrap();
    let xlsx_prev = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/files/office/preview?path=sample.xlsx")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(xlsx_prev["kind"], "xlsx");
    assert_eq!(xlsx_prev["sheets"][0]["name"], "Grades");
    assert_eq!(xlsx_prev["sheets"][0]["rows"][1][0], "Alice");
    assert_eq!(xlsx_prev["sheets"][0]["rows"][1][1], "99");

    // 3. Controllable public share link (password + download limit + dropbox)
    std::fs::write(dir.path().join("secret.txt"), "top-secret-share").unwrap();
    let share_res = read_json(
        app.clone()
            .oneshot(
                Request::post("/api/files/shares")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "path": "secret.txt",
                            "mode": "view",
                            "password": "kod",
                            "allow_download": true,
                            "max_downloads": 1,
                            "watermark": "DEMO"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let token = share_res["share"]["token"].as_str().unwrap().to_owned();

    // HTML share page renders
    let html_resp = app
        .clone()
        .oneshot(
            Request::get(format!("/s/{token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(html_resp.status(), StatusCode::OK);

    // Locked download fails (401)
    let locked_dl = app
        .clone()
        .oneshot(
            Request::get(format!("/api/public/shares/{token}/download"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(locked_dl.status(), StatusCode::UNAUTHORIZED);

    // Unlock and download once (succeeds), second download hits max_downloads (403)
    let ver_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/public/shares/{token}/verify"))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "password": "kod" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ver_resp.status(), StatusCode::OK);
    let cookie = ver_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let dl1 = app
        .clone()
        .oneshot(
            Request::get(format!("/api/public/shares/{token}/download"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dl1.status(), StatusCode::OK);
    let dl1_bytes = axum::body::to_bytes(dl1.into_body(), 1024).await.unwrap();
    assert_eq!(&dl1_bytes[..], b"top-secret-share");

    let dl2 = app
        .clone()
        .oneshot(
            Request::get(format!("/api/public/shares/{token}/download"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dl2.status(), StatusCode::FORBIDDEN);

    // Revoke returns 410 GONE
    let _ = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/files/shares/{token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let after_revoke = app
        .clone()
        .oneshot(
            Request::get(format!("/api/public/shares/{token}/meta"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_revoke.status(), StatusCode::GONE);

    // 4. WebDAV server (disabled -> 404; enabled -> Basic Auth -> PROPFIND/PUT/GET/DELETE to trash)
    let dav_off = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PROPFIND")
                .uri("/dav/")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dav_off.status(), StatusCode::NOT_FOUND);

    let cfg_on = read_json(
        app.clone()
            .oneshot(
                Request::put("/api/files/webdav/config")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "enabled": true,
                            "username": "davuser",
                            "password": "davpass"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(cfg_on["enabled"], true);

    let auth_hdr = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("davuser:davpass")
    );
    let propfind = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PROPFIND")
                .uri("/dav/")
                .header(header::AUTHORIZATION, &auth_hdr)
                .header("depth", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(propfind.status(), StatusCode::MULTI_STATUS);
    let xml_body = String::from_utf8(
        axum::body::to_bytes(propfind.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(xml_body.contains("/dav/workspace/"));

    let dav_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/dav/workspace/dav-note.txt")
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::from("hello from webdav"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(dav_put.status() == StatusCode::CREATED || dav_put.status() == StatusCode::NO_CONTENT);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("dav-note.txt")).unwrap(),
        "hello from webdav"
    );

    let dav_del = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/dav/workspace/dav-note.txt")
                .header(header::AUTHORIZATION, &auth_hdr)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dav_del.status(), StatusCode::NO_CONTENT);
    assert!(!dir.path().join("dav-note.txt").exists());
}
