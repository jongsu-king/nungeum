//! Model Context Protocol server over stdin/stdout (one JSON-RPC message per line).

use crate::api;
use base64::Engine;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub fn serve() -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(m) => handle(&m),
            Err(e) => Some(error(Value::Null, -32700, &format!("parse error: {e}"))),
        };
        if let Some(r) = reply {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}

fn error(id: Value, code: i64, msg: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}})
}

pub fn handle(m: &Value) -> Option<Value> {
    // Notifications and responses carry no request to answer.
    let id = m.get("id")?.clone();
    let method = m.get("method")?.as_str()?;
    let result = match method {
        "initialize" => {
            let asked = m["params"]["protocolVersion"].as_str().unwrap_or("");
            let v = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
            json!({
                "protocolVersion": v,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "nungeum", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Scientific graphs and curve fitting. Call `guide` once before the first figure and `inspect` on each data file. After `plot`, act on `diagnostics`; after `fit`, report `warnings` with the numbers. Use absolute file paths."
            })
        }
        "ping" => json!({}),
        "tools/list" => {
            let tools: Vec<Value> = api::TOOLS
                .iter()
                .map(|t| json!({"name": t.name, "description": t.about, "inputSchema": api::compact_schema(t.name, (t.schema)()), "annotations": {"readOnlyHint": t.read_only, "openWorldHint": false}}))
                .collect();
            json!({"tools": tools})
        }
        "tools/call" => {
            let name = m["params"]["name"].as_str().unwrap_or("");
            let args = match m["params"].get("arguments") {
                None | Some(Value::Null) => json!({}),
                Some(a) => a.clone(),
            };
            if !api::TOOLS.iter().any(|t| t.name == name) {
                return Some(error(id, -32602, &format!("unknown tool '{name}'")));
            }
            // One bad request must not take the server down.
            let run = std::panic::catch_unwind(|| api::call(name, args, None, matches!(name, "plot" | "fit")));
            match run {
                Ok(Ok(r)) => {
                    let text = match r.json.get("guide").and_then(|g| g.as_str()) {
                        Some(g) => g.to_string(),
                        None => r.json.to_string(),
                    };
                    let mut content = vec![json!({"type": "text", "text": text})];
                    if let Some(png) = r.image {
                        content.push(json!({"type": "image", "mimeType": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(png)}));
                    }
                    json!({"content": content, "isError": false})
                }
                Ok(Err(e)) => json!({"content": [{"type": "text", "text": json!({"error": e}).to_string()}], "isError": true}),
                Err(_) => json!({"content": [{"type": "text", "text": json!({"error": {"code": "internal", "message": "internal error in nungeum; the server is still running"}}).to_string()}], "isError": true}),
            }
        }
        _ => return Some(error(id, -32601, &format!("method not found: {method}"))),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}
