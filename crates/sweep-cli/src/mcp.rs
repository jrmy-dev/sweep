//! Minimal MCP server over stdio (newline-delimited JSON-RPC 2.0). Every tool is read-only:
//! an agent can see the state of the disk, but only a person or the daemon can clean.

use std::io::{self, BufRead, Write};

use anyhow::Result;
use serde_json::{Value, json};
use sweep_actions::{Outcome, State, cache, journal};
use sweep_core::{ScanConfig, Verdict, disk, now_millis};

const TOOLS: [(&str, &str); 4] = [
    (
        "disk_status",
        "Check how much disk space is left, for example before creating large caches, worktrees or builds. Returns free_bytes and total_bytes of the user's main volume, measured now, plus safe_bytes_upper_bound and review_bytes_upper_bound summed from the last saved scan, and scan_age_minutes. It never starts a scan. For the items behind those totals, call cleanup_candidates.",
    ),
    (
        "cleanup_candidates",
        "List what sweep could reclaim, from the last saved scan (it never starts one; scanned_at_ms dates it). Each candidate has kind, label, path, bytes, exact (false when bytes is an upper bound), verdict (safe, review or keep), a one-sentence reason and the action sweep would take. Use it to explain where disk space went or to suggest a cleanup; this tool cannot clean. The user previews a cleanup with `sweep clean` and runs it with `sweep clean --apply`.",
    ),
    (
        "cleanup_history",
        "Read the 50 most recent finished entries of sweep's journal, newest first: label, path, action, bytes, trigger (manual, daemon or session), outcome with its reason, and where a quarantined item now lives. Use it to tell what sweep already removed, skipped or kept and why. The user restores a quarantined run with `sweep undo`; this tool changes nothing.",
    ),
    (
        "leftover_processes",
        "List agent runtime processes (such as node or python) whose launcher is gone, read live from the process table: pid, name, memory_bytes, age_secs, a shortened command (the program and its script name only) and the reason it counts as a leftover. Use it when memory runs short after agent sessions. Informational only: neither this tool nor sweep stops a process.",
    ),
];

pub fn serve(state: &State, config: &ScanConfig) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        let Ok(request) = serde_json::from_str::<Value>(&line) else { continue };
        // Notifications carry no id and must not be answered.
        let Some(id) = request.get("id").cloned() else { continue };
        let response = match handle(state, config, &request) {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        };
        writeln!(stdout, "{response}")?;
        stdout.flush()?;
    }
    Ok(())
}

fn handle(state: &State, config: &ScanConfig, request: &Value) -> Result<Value, (i64, String)> {
    match request["method"].as_str().unwrap_or_default() {
        "initialize" => Ok(json!({
            // Echoing the client's version keeps us compatible with whichever revision it speaks.
            "protocolVersion": request["params"]["protocolVersion"].as_str().unwrap_or("2024-11-05"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "sweep", "version": env!("CARGO_PKG_VERSION") },
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({
            "tools": TOOLS.iter().map(|(name, description)| json!({
                "name": name,
                "description": description,
                "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
                "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
            })).collect::<Vec<_>>()
        })),
        "tools/call" => {
            let name = request["params"]["name"].as_str().unwrap_or_default();
            let (text, is_error) = match call(state, config, name) {
                Some(Ok(value)) => (serde_json::to_string_pretty(&value).unwrap_or_default(), false),
                Some(Err(message)) => (message, true),
                None => return Err((-32602, format!("unknown tool: {name}"))),
            };
            Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
        }
        method => Err((-32601, format!("method not found: {method}"))),
    }
}

fn call(state: &State, config: &ScanConfig, tool: &str) -> Option<Result<Value, String>> {
    // A scan takes minutes, so tools only ever read the report the daemon or CLI last saved.
    let report = || cache::load(state).ok_or_else(|| "No scan yet. Ask the user to run `sweep scan`.".to_owned());
    Some(match tool {
        "disk_status" => report().map(|r| {
            let sum = |v: Verdict| r.candidates.iter().filter(|c| c.verdict == v).map(|c| c.bytes).sum::<u64>();
            let space = disk::space(&config.home);
            json!({
                "free_bytes": space.map(|s| s.0),
                "total_bytes": space.map(|s| s.1),
                "safe_bytes_upper_bound": sum(Verdict::Safe),
                "review_bytes_upper_bound": sum(Verdict::Review),
                "scan_age_minutes": now_millis().saturating_sub(r.scanned_at_ms) / 60_000,
            })
        }),
        "cleanup_candidates" => report().map(|r| without_session_folders(json!({ "scanned_at_ms": r.scanned_at_ms, "candidates": r.candidates }))),
        "cleanup_history" => journal::read_all(state).map_err(|e| e.to_string()).map(|entries| {
            let recent: Vec<_> = entries.iter().rev().filter(|e| e.outcome != Outcome::Pending).take(50).collect();
            without_session_folders(json!(recent))
        }),
        // Not the full command line nor the working directory: arguments can hold secrets, and
        // whatever is returned here ends up in an agent's context.
        "leftover_processes" => sweep_core::processes::leftovers().ok_or_else(|| "Could not read the process table".to_owned()).map(|found| {
            let brief = |l: &sweep_core::processes::Leftover| {
                json!({
                    "pid": l.pid,
                    "name": l.name,
                    "memory_bytes": l.memory_bytes,
                    "age_secs": l.age_secs,
                    "command": l.short_command,
                    "reason": l.reason,
                })
            };
            json!(found.iter().map(brief).collect::<Vec<_>>())
        }),
        _ => return None,
    })
}

/// A "live session" reason names the session's working directory, in its English text and in
/// a `cwd` param of its translatable form. Agents get neither: each `cwd` is dropped and its
/// value blanked out of the reason texts. Paths of candidates and entries are left as they are,
/// even where a working directory is their prefix.
fn without_session_folders(mut value: Value) -> Value {
    const LIVE_SESSION: &str = "A live Claude Code session is running in ";
    fn take_cwds(value: &mut Value, found: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(cwd)) = map.remove("cwd") {
                    found.push(cwd);
                }
                map.values_mut().for_each(|v| take_cwds(v, found));
            }
            Value::Array(items) => items.iter_mut().for_each(|v| take_cwds(v, found)),
            _ => {}
        }
    }
    fn blank(value: &mut Value, cwds: &[String]) {
        match value {
            Value::Object(map) => {
                for (key, v) in map.iter_mut() {
                    match v {
                        Value::String(text) if key == "reason" || key == "error" => {
                            for cwd in cwds {
                                *text = text.replace(cwd.as_str(), "[working directory]");
                            }
                            // Lines and scans saved before reasons had a `cwd` param carry the folder
                            // in the English alone, where it always ends the sentence.
                            if let Some(at) = text.find(LIVE_SESSION) {
                                text.truncate(at + LIVE_SESSION.len());
                                text.push_str("[working directory]");
                            }
                        }
                        _ => blank(v, cwds),
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|v| blank(v, cwds)),
            _ => {}
        }
    }
    let mut cwds = Vec::new();
    take_cwds(&mut value, &mut cwds);
    // Longest first, so a folder is never blanked inside a longer one that also appears.
    cwds.retain(|cwd| !cwd.is_empty());
    cwds.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    cwds.dedup();
    blank(&mut value, &cwds);
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> (State, ScanConfig) {
        let root = std::env::temp_dir().join(format!("sweep-mcp-{}", std::process::id()));
        (State { root }, ScanConfig::from_env().unwrap())
    }

    #[test]
    fn calling_every_tool_leaves_the_state_directory_untouched() {
        use std::fs;

        let root = std::env::temp_dir().join(format!("sweep-mcp-readonly-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("quarantine/1000")).unwrap();
        fs::write(root.join("quarantine/1000/0-item.bin"), b"held").unwrap();
        fs::write(root.join("last-scan.json"), r#"{"candidates":[],"elapsed_ms":1,"scanned_at_ms":1}"#).unwrap();
        // Ends in a torn line, which a reader must not "repair".
        fs::write(root.join("journal.jsonl"), b"{\"at_ms\":1,\"run_id\":\"1").unwrap();
        fs::write(root.join("config.toml"), "auto_clean = true\n").unwrap();
        let state = State { root: root.clone() };
        let config = ScanConfig::from_env().unwrap();

        fn snapshot(dir: &std::path::Path, into: &mut Vec<(std::path::PathBuf, Vec<u8>, std::time::SystemTime)>) {
            let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
            entries.sort();
            for path in entries {
                let modified = fs::metadata(&path).unwrap().modified().unwrap();
                if path.is_dir() {
                    into.push((path.clone(), Vec::new(), modified));
                    snapshot(&path, into);
                } else {
                    into.push((path.clone(), fs::read(&path).unwrap(), modified));
                }
            }
        }
        let mut before = Vec::new();
        snapshot(&root, &mut before);
        for (name, _) in TOOLS {
            let request = json!({ "id": 1, "method": "tools/call", "params": { "name": name } });
            let result = handle(&state, &config, &request).unwrap();
            assert_eq!(result["isError"], false, "{name}: {result}");
            assert!(!result["content"][0]["text"].as_str().unwrap().contains("\"cwd\""), "{name}");
        }
        let mut after = Vec::new();
        snapshot(&root, &mut after);
        assert_eq!(before, after);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_live_session_folder_never_reaches_an_agent() {
        use std::fs;

        let root = std::env::temp_dir().join(format!("sweep-mcp-cwd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let cwd = "/home/dev/secret-client/api";
        let path = format!("{cwd}/.claude/worktrees/agent-1");
        let reason = format!("A live Claude Code session is running in {cwd}");
        let text = json!({ "key": "reason.live_session", "params": { "cwd": cwd } });
        let candidate = json!({
            "kind": "worktree", "label": "Worktree agent-1 (api)", "path": path, "bytes": 1, "exact": true,
            "verdict": "keep", "reason": reason, "action": { "type": "git_worktree_remove", "repo": cwd }, "reason_text": text,
        });
        fs::write(root.join("last-scan.json"), json!({ "candidates": [candidate], "elapsed_ms": 1, "scanned_at_ms": now_millis() }).to_string()).unwrap();
        let skipped = json!({
            "at_ms": 1, "run_id": "1", "trigger": "session", "label": "Worktree agent-1 (api)", "path": path,
            "action": "git_worktree_remove", "bytes": 0, "quarantined_at": null,
            "outcome": { "status": "skipped", "reason": format!("no longer safe: {reason}"),
                "reason_text": { "key": "journal.no_longer_safe", "params": { "reason": reason, "reason_key": "reason.live_session", "cwd": cwd } } },
        });
        // Written by an older version: no translatable form, so no `cwd` key to go by.
        let older = json!({
            "at_ms": 2, "run_id": "2", "trigger": "daemon", "label": "Worktree agent-1 (api)", "path": path,
            "action": "git_worktree_remove", "bytes": 0, "quarantined_at": null,
            "outcome": { "status": "skipped", "reason": format!("verdict is not safe: {reason}") },
        });
        fs::write(root.join("journal.jsonl"), format!("{skipped}\n{older}\n")).unwrap();
        let (state, config) = (State { root: root.clone() }, ScanConfig::from_env().unwrap());

        for name in ["cleanup_candidates", "cleanup_history"] {
            let request = json!({ "id": 1, "method": "tools/call", "params": { "name": name } });
            let result = handle(&state, &config, &request).unwrap();
            let body: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            let items = if name == "cleanup_candidates" { &body["candidates"] } else { &body };
            assert_eq!(items.as_array().unwrap().len(), if name == "cleanup_candidates" { 1 } else { 2 });
            for item in items.as_array().unwrap() {
                // The path is the agent's to see; the session's folder in the reason is not.
                assert_eq!(item["path"], path.as_str(), "{name}");
                let mut rest = item.clone();
                rest.as_object_mut().unwrap().remove("path");
                rest.as_object_mut().unwrap().remove("action");
                let rest = rest.to_string();
                assert!(!rest.contains(cwd) && !rest.contains("\"cwd\""), "{name}: {rest}");
                assert!(rest.contains("running in [working directory]"), "{name}: {rest}");
            }
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lists_only_read_only_tools() {
        let (state, config) = fixtures();
        let result = handle(&state, &config, &json!({ "id": 1, "method": "tools/list" })).unwrap();
        let tools = result["tools"].as_array().unwrap();
        assert_eq!(tools.len(), TOOLS.len());
        assert!(tools.iter().all(|t| t["annotations"]["readOnlyHint"] == true));
    }

    #[test]
    fn reports_a_missing_scan_as_a_tool_error_not_a_protocol_error() {
        let (state, config) = fixtures();
        let request = json!({ "id": 2, "method": "tools/call", "params": { "name": "cleanup_candidates" } });
        let result = handle(&state, &config, &request).unwrap();
        assert_eq!(result["isError"], true);
        let unknown = json!({ "id": 3, "method": "tools/call", "params": { "name": "delete_everything" } });
        assert_eq!(handle(&state, &config, &unknown).unwrap_err().0, -32602);
    }
}
