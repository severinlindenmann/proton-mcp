//! proton-mcp: a governed MCP server between agents and Proton Mail Bridge.
//!
//!   proton-mcp serve <config.toml>         run the MCP server (as the gateway's own user)
//!   proton-mcp check <config.toml>         check the config and that Bridge answers
//!   proton-mcp token <client-name>         make a new client token; prints the token and the line for the config
//!   proton-mcp pin [host] [imap-port]      print the SHA-256 of Bridge's certificate, to pin it in the config
//!   proton-mcp way <url> <token-file>      the way in for the orch Personal add-on (JSON on stdin and stdout)

use std::{path::Path, process::ExitCode, sync::Arc};

mod calendar;
mod config;
mod gateway;
mod imap;
mod mail;
mod mcp;
mod notify;
mod policy;
mod smtp;
mod tls;
mod way;
#[cfg(test)]
mod e2e_tests;

use base64::Engine;

fn usage() -> ExitCode {
    eprintln!(
        "usage:\n  proton-mcp serve <config.toml>\n  proton-mcp check <config.toml>\n  proton-mcp token <client-name>\n  \
         proton-mcp pin [host] [imap-port]\n  proton-mcp way <url> <token-file>"
    );
    ExitCode::from(2)
}

fn load(path: Option<&String>) -> Result<config::Config, String> {
    let p = path.ok_or("give the config file")?;
    config::Config::load(Path::new(p))
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else { return usage() };
    match cmd.as_str() {
        "serve" => match load(args.get(1)) {
            Ok(cfg) => {
                if let Err(e) = cfg.bridge_password() {
                    eprintln!("proton-mcp: {e}");
                    return ExitCode::FAILURE;
                }
                let gw = Arc::new(gateway::Gateway::new(cfg));
                match mcp::serve(gw).await {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => {
                        eprintln!("proton-mcp: {e}");
                        ExitCode::FAILURE
                    }
                }
            }
            Err(e) => {
                eprintln!("proton-mcp: {e}");
                ExitCode::FAILURE
            }
        },
        "check" => {
            let cfg = match load(args.get(1)) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("proton-mcp: {e}");
                    return ExitCode::FAILURE;
                }
            };
            println!("config: ok");
            let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
                let pw = cfg.bridge_password()?;
                let mut im = imap::Imap::connect(&cfg.bridge, &pw).map_err(|e| format!("Bridge IMAP: {e}"))?;
                for m in &cfg.read.mailboxes {
                    let v = im.examine(m).map_err(|e| format!("{m}: {e}"))?;
                    let n = im.uid_search(&imap::Search::All).map_err(|e| format!("{m}: {e}"))?.len();
                    println!("{m}: ok, {n} mails (uidvalidity {v})");
                }
                im.logout();
                Ok(())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match res {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("proton-mcp: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "token" => {
            let Some(name) = args.get(1) else { return usage() };
            let mut raw = [0u8; 32];
            if getrandom::fill(&mut raw).is_err() {
                eprintln!("proton-mcp: no random source");
                return ExitCode::FAILURE;
            }
            let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
            println!("token (give it to the client, keep it secret): {token}");
            println!("for the config:\n[[client]]\nname = \"{name}\"\ntoken_sha256 = \"{}\"", policy::token_sha256(&token));
            println!("tools = [\"list_mail\", \"search_mail\", \"read_mail\", \"create_draft\"]");
            ExitCode::SUCCESS
        }
        "pin" => {
            let host = args.get(1).cloned().unwrap_or_else(|| "127.0.0.1".into());
            let port: u16 = args.get(2).and_then(|p| p.parse().ok()).unwrap_or(1143);
            match tokio::task::spawn_blocking(move || tls::peek_fingerprint(&host, port, true)).await {
                Ok(Ok(fp)) => {
                    println!("cert_sha256 = \"{fp}\"");
                    ExitCode::SUCCESS
                }
                Ok(Err(e)) => {
                    eprintln!("proton-mcp: {e}");
                    ExitCode::FAILURE
                }
                Err(e) => {
                    eprintln!("proton-mcp: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "way" => {
            let (Some(url), Some(token_file)) = (args.get(1), args.get(2)) else { return usage() };
            let code = way::run(way::WayArgs { url: url.clone(), token_file: token_file.clone() }).await;
            ExitCode::from(code as u8)
        }
        _ => usage(),
    }
}
