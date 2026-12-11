//! The "way in" for the orch Personal add-on (Personal > Mail): a thin MCP client.
//!
//! Personal runs `proton-mcp way` with {"action", "values"} as JSON on stdin and reads one JSON object from stdout.
//! It only reads and makes drafts; Personal refuses any other action for mail, and the token this client uses
//! should not list send_mail in the gateway config either. The Bridge password never comes near it.

use std::io::Read;

use rmcp::{
    model::{CallToolRequestParams, ContentBlock},
    transport::{streamable_http_client::StreamableHttpClientTransportConfig, StreamableHttpClientTransport},
    ServiceExt,
};
use serde_json::{json, Map, Value};

pub struct WayArgs {
    pub url: String,
    pub token_file: String,
}

/// Exit codes for the self-check, as Personal expects: 0 works, 1 stopped.
pub async fn run(args: WayArgs) -> i32 {
    let mut input = String::new();
    let _ = std::io::stdin().take(16 * 1024 * 1024).read_to_string(&mut input);
    let req: Value = serde_json::from_str(&input).unwrap_or(json!({}));
    let action = req.get("action").and_then(Value::as_str).unwrap_or("").to_string();
    let values = req.get("values").and_then(Value::as_object).cloned().unwrap_or_default();
    let out = act(&args, &action, &values).await;
    if action == "selfcheck" {
        return match out {
            Ok(_) => 0,
            Err(e) => {
                println!("{e}");
                1
            }
        };
    }
    let v = out.unwrap_or_else(|e| json!({"error": e}));
    println!("{v}");
    0
}

async fn call(args: &WayArgs, tool: &'static str, params: Value) -> Result<Value, String> {
    let token = std::fs::read_to_string(&args.token_file)
        .map_err(|_| "proton-mcp: the token file is missing; see the README".to_string())?;
    let cfg = StreamableHttpClientTransportConfig::with_uri(args.url.as_str()).auth_header(token.trim().to_string());
    let transport = StreamableHttpClientTransport::from_config(cfg);
    let client = ().serve(transport).await.map_err(|e| format!("proton-mcp is not reachable: {e}"))?;
    let mut p = CallToolRequestParams::new(tool);
    if let Value::Object(m) = params {
        p = p.with_arguments(m);
    }
    let res = client.call_tool(p).await.map_err(|e| format!("proton-mcp: {e}"));
    let _ = client.cancel().await;
    let res = res?;
    let text: String = res
        .content
        .iter()
        .filter_map(|c| match c {
            ContentBlock::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .collect();
    if res.is_error == Some(true) {
        return Err(text);
    }
    serde_json::from_str(&text).map_err(|_| "proton-mcp sent an answer that is not JSON".to_string())
}

/// Mailbox names the person picked in Personal ("accounts"), as indexes; all when none picked.
async fn picked(args: &WayArgs, values: &Map<String, Value>) -> Result<Vec<usize>, String> {
    let info = call(args, "list_mailboxes", json!({})).await?;
    let all: Vec<(usize, String)> = info["mailboxes"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| Some((m["index"].as_u64()? as usize, m["name"].as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let want: Vec<String> = values
        .get("accounts")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    Ok(all.into_iter().filter(|(_, n)| want.is_empty() || want.contains(n)).map(|(i, _)| i).collect())
}

fn items(list: &Value) -> Vec<Value> {
    list["mails"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|m| {
                    json!({
                        "ref": m["id"], "from": m["from"], "subject": m["subject"], "when": m["date"],
                        "preview": "", "unread": m["unread"], "flagged": false, "to_me": true,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) async fn act(args: &WayArgs, action: &str, values: &Map<String, Value>) -> Result<Value, String> {
    let limit = values.get("limit").and_then(Value::as_u64).unwrap_or(50).clamp(1, 50);
    match action {
        "selfcheck" => call(args, "list_mailboxes", json!({})).await,
        "accounts" => {
            let info = call(args, "list_mailboxes", json!({})).await?;
            let names: Vec<Value> =
                info["mailboxes"].as_array().map(|a| a.iter().map(|m| m["name"].clone()).collect()).unwrap_or_default();
            Ok(json!({"accounts": names}))
        }
        "list" | "find" => {
            let words = values.get("words").and_then(Value::as_str).unwrap_or("").to_string();
            if action == "find" && words.trim().is_empty() {
                return Err("Say what to look for.".into());
            }
            let mut all = Vec::new();
            let mut more = false;
            let boxes = picked(args, values).await?;
            let several = boxes.len() > 1;
            for mb in boxes {
                let res = if action == "list" {
                    call(args, "list_mail", json!({"mailbox": mb, "limit": limit})).await?
                } else {
                    call(args, "search_mail", json!({"mailbox": mb, "words": words, "limit": limit})).await?
                };
                more |= !res["before"].is_null();
                all.extend(items(&res));
            }
            if several {
                // Each mailbox comes newest first already; only merge them.
                all.sort_by(|a, b| b["when"].as_str().unwrap_or("").cmp(a["when"].as_str().unwrap_or("")));
            }
            more |= all.len() > limit as usize;
            all.truncate(limit as usize);
            Ok(json!({"items": all, "more": more}))
        }
        "show" => {
            let id = values.get("ref").and_then(Value::as_str).ok_or("No mail given.")?;
            let m = call(args, "read_mail", json!({"id": id})).await?;
            Ok(json!({
                "from": m["from"], "to": m["to"], "cc": m["cc"], "subject": m["subject"],
                "when": m["date"], "text": m["text"],
            }))
        }
        "draft" => {
            let id = values.get("ref").and_then(Value::as_str).ok_or("No mail given.")?;
            let text = values.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
            if text.is_empty() {
                return Err("The reply is empty.".into());
            }
            let r = call(args, "create_draft", json!({"reply_to_id": id, "body": text})).await?;
            Ok(json!({"saved": r["saved"].as_bool() == Some(true), "draft": values.get("request").cloned().unwrap_or(Value::Null)}))
        }
        _ => Err("Unknown action.".into()),
    }
}
