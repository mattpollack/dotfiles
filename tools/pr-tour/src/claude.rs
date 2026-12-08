//! Bridge to Claude Code. Each request is one headless `claude -p` run with
//! `--output-format stream-json`; we translate its event stream into a small
//! set of events for the UI.
//!
//! Sessions are how the tour stays coherent: the tour-building run creates a
//! session that has read the diff, the ticket, the docs and Slack. Every
//! inline question *forks* that session, so answers start with all of that
//! context already loaded, and follow-ups resume the fork.

use std::{path::PathBuf, process::Stdio};

use serde_json::{Value, json};
use smol::{
    channel::Sender,
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    stream::StreamExt,
};

#[derive(Clone, Debug)]
pub enum Session {
    New,
    /// Branch off an existing session, leaving it untouched.
    Fork(String),
    /// Continue a session in place.
    Resume(String),
}

#[derive(Clone, Debug)]
pub struct Request {
    pub prompt: String,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub session: Session,
    /// JSON schema for a structured final answer.
    pub schema: Option<Value>,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// The run has started.
    Started,
    /// A human-readable note about what Claude is doing (tool calls).
    Activity(String),
    /// Streamed answer text.
    Text(String),
    Done {
        text: String,
        structured: Option<Value>,
        session_id: String,
    },
    Failed(String),
}

fn hook_settings() -> String {
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "pr-tour".into());
    json!({
        "hooks": {
            "PreToolUse": [{
                "matcher": ".*",
                "hooks": [{ "type": "command", "command": format!("'{exe}' hook-gate") }],
            }]
        }
    })
    .to_string()
}

fn short(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > max {
        format!("{}…", s.chars().take(max).collect::<String>())
    } else {
        s
    }
}

/// Turn a tool call into one line of progress, e.g. `Linear · get issue  ENG-123`.
pub fn describe_tool(name: &str, input: &Value) -> Option<String> {
    if name == "StructuredOutput" {
        return Some("Writing up the result…".into());
    }
    let arg = ["id", "query", "issueId", "url", "pattern", "file_path", "command", "channel_id"]
        .iter()
        .find_map(|k| input.get(k).and_then(Value::as_str))
        .map(|s| short(s, 70))
        .unwrap_or_default();
    if let Some(rest) = name.strip_prefix("mcp__") {
        let (server, tool) = rest.split_once("__").unwrap_or((rest, ""));
        let server = server
            .trim_start_matches("claude_ai_")
            .trim_start_matches("plugin_")
            .replace('_', " ");
        let server = server.split(' ').next().unwrap_or(&server).to_string();
        return Some(format!("{server} · {}  {arg}", tool.replace(['_', '-'], " ")));
    }
    Some(format!("{name}  {arg}"))
}

pub async fn run(req: Request, tx: Sender<Event>) {
    if let Err(err) = run_inner(req, &tx).await {
        let _ = tx.send(Event::Failed(format!("{err:#}"))).await;
    }
}

async fn run_inner(req: Request, tx: &Sender<Event>) -> anyhow::Result<()> {
    let bin = std::env::var("PR_TOUR_CLAUDE").unwrap_or_else(|_| "claude".into());
    let mut cmd = Command::new(bin);
    cmd.arg("-p")
        .args(["--output-format", "stream-json", "--verbose"])
        .arg("--include-partial-messages")
        // Nothing may prompt: the hook gate decides, everything else is denied.
        .args(["--permission-prompts", "none"])
        .args(["--settings", &hook_settings()]);
    if let Some(model) = &req.model {
        cmd.args(["--model", model]);
    }
    if let Some(schema) = &req.schema {
        cmd.args(["--json-schema", &schema.to_string()]);
    }
    match &req.session {
        Session::New => {}
        Session::Fork(id) => {
            cmd.args(["--resume", id, "--fork-session"]);
        }
        Session::Resume(id) => {
            cmd.args(["--resume", id]);
        }
    }
    std::fs::create_dir_all(&req.cwd).ok();
    let mut child = cmd
        .current_dir(&req.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| anyhow::anyhow!("could not start `claude` (is Claude Code on PATH?): {e}"))?;

    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(req.prompt.as_bytes()).await?;
    drop(stdin);

    let mut session_id = String::new();
    let mut finished = false;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    while let Some(line) = lines.next().await {
        let Ok(event) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        match event["type"].as_str().unwrap_or("") {
            "system" if event["subtype"] == "init" => {
                session_id = event["session_id"].as_str().unwrap_or("").to_string();
                let _ = tx.send(Event::Started).await;
            }
            "stream_event" => {
                let delta = &event["event"]["delta"];
                if delta["type"] == "text_delta" && req.schema.is_none() {
                    if let Some(text) = delta["text"].as_str() {
                        let _ = tx.send(Event::Text(text.to_string())).await;
                    }
                }
            }
            "assistant" => {
                for block in event["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_use" {
                        let name = block["name"].as_str().unwrap_or("");
                        if let Some(note) = describe_tool(name, &block["input"]) {
                            let _ = tx.send(Event::Activity(note)).await;
                        }
                    }
                }
            }
            "result" => {
                finished = true;
                let text = event["result"].as_str().unwrap_or("").to_string();
                if event["is_error"].as_bool().unwrap_or(false) {
                    let _ = tx.send(Event::Failed(short(&text, 400))).await;
                } else {
                    let structured = event.get("structured_output").filter(|v| !v.is_null());
                    let _ = tx
                        .send(Event::Done {
                            text,
                            structured: structured.cloned(),
                            session_id: event["session_id"]
                                .as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| session_id.clone()),
                        })
                        .await;
                }
            }
            _ => {}
        }
    }

    if !finished {
        let mut stderr = String::new();
        if let Some(mut err) = child.stderr.take() {
            use smol::io::AsyncReadExt;
            let _ = err.read_to_string(&mut stderr).await;
        }
        let status = child.status().await?;
        anyhow::bail!("claude exited ({status}) without a result: {}", short(&stderr, 400));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_tools_for_the_activity_feed() {
        let d = describe_tool("mcp__claude_ai_Linear__get_issue", &json!({"id": "ENG-12"})).unwrap();
        assert_eq!(d, "Linear · get issue  ENG-12");
        let d = describe_tool(
            "mcp__plugin_slack_slack__slack_search_public",
            &json!({"query": "ENG-12"}),
        )
        .unwrap();
        assert_eq!(d, "slack · slack search public  ENG-12");
        assert_eq!(describe_tool("Read", &json!({"file_path": "a.rs"})).unwrap(), "Read  a.rs");
    }
}
