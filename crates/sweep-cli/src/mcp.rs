//! Minimal MCP server over stdio (newline-delimited JSON-RPC 2.0). Every tool is read-only:
//! an agent can see the state of the disk, but only a person or the daemon can clean.

use std::io::{self, BufRead, Write};

use anyhow::Result;
use serde_json::{Value, json};
use sweep_actions::{Outcome, State, cache, journal};
use sweep_core::{ScanConfig, Verdict, disk, now_millis};

const TOOLS: [(&str, &str); 4] = [
    ("disk_status", "Free and total space on the user's main volume, and how much sweep considers safe to reclaim or in need of review."),
    ("cleanup_candidates", "Cleanup candidates from the last scan: label, path, size, verdict (safe/review/keep) and the reason for the verdict."),
    ("cleanup_history", "The most recent actions sweep took (manual and automatic), newest first."),
    ("leftover_processes", "Agent runtime processes whose launcher is gone, with the memory they hold. Command lines are reduced to the program and its script. Informational only."),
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
                "annotations": { "readOnlyHint": true },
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
        "cleanup_candidates" => report().map(|r| json!({ "scanned_at_ms": r.scanned_at_ms, "candidates": r.candidates })),
        "cleanup_history" => journal::read_all(state).map_err(|e| e.to_string()).map(|entries| {
            let recent: Vec<_> = entries.iter().rev().filter(|e| e.outcome != Outcome::Pending).take(50).collect();
            json!(recent)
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
