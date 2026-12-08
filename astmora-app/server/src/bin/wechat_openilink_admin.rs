//! WeChat OpeniLink configurable binding table — admin CLI over the same SQLite store
//! as the HTTP management API (`server/src/http/openilink.rs`).
//!
//! Usage:
//!   wechat-openilink-admin --db <path> list
//!   wechat-openilink-admin --db <path> add --open-id oX --agent-id software-lead --device-id dev-1 [--user-alias Max]
//!   wechat-openilink-admin --db <path> remove --open-id oX
//!   wechat-openilink-admin --db <path> lookup --open-id oX

use std::path::PathBuf;

use astmora_server::openilink::{OpeniLinkBinding, OpeniLinkStore};

fn main() {
    let mut db_path: Option<PathBuf> = None;
    let mut command = String::new();
    let mut open_id = String::new();
    let mut agent_id = String::new();
    let mut device_id = String::new();
    let mut user_alias = String::new();
    let mut raw = std::env::args().skip(1).peekable();
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "--db" => db_path = raw.next().map(PathBuf::from),
            "list" => command = "list".into(),
            "add" => command = "add".into(),
            "remove" | "rm" | "delete" => command = "remove".into(),
            "lookup" => command = "lookup".into(),
            "--open-id" => open_id = raw.next().unwrap_or_default(),
            "--agent-id" => agent_id = raw.next().unwrap_or_default(),
            "--device-id" => device_id = raw.next().unwrap_or_default(),
            "--user-alias" => user_alias = raw.next().unwrap_or_default(),
            _ => {}
        }
    }
    let Some(db_path) = db_path else {
        eprintln!("usage: wechat-openilink-admin --db <sqlite> <list|add|remove|lookup> [...]");
        std::process::exit(2);
    };
    let store = match OpeniLinkStore::from_path(&db_path) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("open store failed: {err}");
            std::process::exit(1);
        }
    };
    let code = match command.as_str() {
        "list" => cmd_list(&store),
        "add" => cmd_add(&store, &open_id, &agent_id, &device_id, &user_alias),
        "remove" => cmd_remove(&store, &open_id),
        "lookup" => cmd_lookup(&store, &open_id),
        other => {
            eprintln!("unknown command: {other}");
            2
        }
    };
    std::process::exit(code);
}

fn cmd_list(store: &OpeniLinkStore) -> i32 {
    match store.list() {
        Ok(bindings) => {
            if bindings.is_empty() {
                println!("(no bindings)");
            }
            for b in bindings {
                println!(
                    "open_id={} agent_id={} device_id={} user_alias={} created_at={}",
                    b.open_id, b.agent_id, b.device_id, b.user_alias, b.created_at
                );
            }
            0
        }
        Err(err) => {
            eprintln!("list failed: {err}");
            1
        }
    }
}

fn cmd_add(
    store: &OpeniLinkStore,
    open_id: &str,
    agent_id: &str,
    device_id: &str,
    user_alias: &str,
) -> i32 {
    if open_id.trim().is_empty() || agent_id.trim().is_empty() {
        eprintln!("add requires --open-id and --agent-id");
        return 2;
    }
    match store.upsert(OpeniLinkBinding {
        open_id: open_id.trim().to_owned(),
        agent_id: agent_id.trim().to_owned(),
        device_id: device_id.trim().to_owned(),
        user_alias: user_alias.trim().to_owned(),
        ..Default::default()
    }) {
        Ok(binding) => {
            println!(
                "saved open_id={} -> agent_id={} device_id={}",
                binding.open_id, binding.agent_id, binding.device_id
            );
            0
        }
        Err(err) => {
            eprintln!("add failed: {err}");
            1
        }
    }
}

fn cmd_remove(store: &OpeniLinkStore, open_id: &str) -> i32 {
    match store.remove(open_id.trim()) {
        Ok(true) => {
            println!("removed {open_id}");
            0
        }
        Ok(false) => {
            println!("not found: {open_id}");
            0
        }
        Err(err) => {
            eprintln!("remove failed: {err}");
            1
        }
    }
}

fn cmd_lookup(store: &OpeniLinkStore, open_id: &str) -> i32 {
    match store.get(open_id.trim()) {
        Ok(Some(binding)) => {
            println!(
                "open_id={} agent_id={} device_id={} user_alias={}",
                binding.open_id, binding.agent_id, binding.device_id, binding.user_alias
            );
            0
        }
        Ok(None) => {
            println!("(no binding for {open_id})");
            0
        }
        Err(err) => {
            eprintln!("lookup failed: {err}");
            1
        }
    }
}
