//! Read-only permission gate, run as a Claude Code `PreToolUse` hook.
//!
//! Every Claude session pr-tour starts registers `pr-tour hook-gate` for all
//! tools. Claude Code pipes the pending tool call to us as JSON on stdin and
//! we answer allow/deny. The rule is simple: the tour may *read* anything
//! (code, tickets, docs, Slack) and *write* nothing. Posting review comments
//! is done by the app itself, only when the reviewer clicks submit.

use std::io::Read;

use serde_json::{Value, json};

const READ_VERBS: &[&str] = &[
    "get", "list", "search", "read", "fetch", "query", "find", "view", "whoami", "lookup",
    "describe", "retrieve", "show", "export", "extract",
];

const WRITE_VERBS: &[&str] = &[
    "create", "update", "delete", "send", "post", "save", "add", "remove", "set", "write", "edit",
    "schedule", "merge", "submit", "resolve", "share", "unshare", "mark", "upload", "complete",
    "restore", "retire", "move", "archive", "draft", "authenticate", "reply", "invite", "assign",
    "transition", "close", "open", "approve", "publish", "run", "exec", "execute", "notify",
    "rename", "duplicate", "trash", "certify", "uncertify", "batch", "import", "insert", "append",
    "put", "patch", "react",
];

const BUILTIN_READ_TOOLS: &[&str] = &[
    "Read",
    "Grep",
    "Glob",
    "LS",
    "ToolSearch",
    "StructuredOutput",
    "TodoWrite",
    "ListMcpResourcesTool",
    "ReadMcpResourceTool",
];

const BASH_PREFIXES: &[&str] = &[
    "gh pr view",
    "gh pr diff",
    "gh pr checks",
    "gh pr list",
    "gh issue view",
    "gh issue list",
    "gh repo view",
    "gh api",
    "git log",
    "git show",
    "git diff",
    "git blame",
    "git grep",
    "git status",
    "git ls-files",
    "git ls-tree",
    "git rev-parse",
    "git merge-base",
    "git cat-file",
    "rg",
    "ls",
    "cat",
    "head",
    "tail",
    "wc",
];

/// Split `getJiraIssue`, `slack_read_thread`, `notion-search` into lowercase words.
fn words(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in name.chars() {
        if c == '_' || c == '-' || c == '.' || c == ' ' {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else if c.is_uppercase() && cur.chars().last().is_some_and(|p| p.is_lowercase()) {
            out.push(std::mem::take(&mut cur));
            cur.extend(c.to_lowercase());
        } else {
            cur.extend(c.to_lowercase());
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn mcp_is_read_only(tool: &str) -> bool {
    // mcp__<server>__<tool>
    let name = tool.rsplit("__").next().unwrap_or(tool);
    let words = words(name);
    if words.iter().any(|w| WRITE_VERBS.contains(&w.as_str())) {
        return false;
    }
    // The verb is usually first, sometimes after a product prefix (`slack_read_…`).
    words
        .iter()
        .take(2)
        .any(|w| READ_VERBS.contains(&w.as_str()))
}

fn bash_is_read_only(command: &str) -> bool {
    let command = command.trim();
    // No chaining, substitution or redirection: one plain command only.
    if command
        .chars()
        .any(|c| matches!(c, ';' | '&' | '|' | '>' | '<' | '`' | '\n' | '$'))
    {
        return false;
    }
    let Some(prefix) = BASH_PREFIXES.iter().find(|p| {
        command == **p || command.starts_with(&format!("{p} "))
    }) else {
        return false;
    };
    let args: Vec<&str> = command.split_whitespace().collect();
    if args.iter().any(|a| a.starts_with("--output")) {
        return false;
    }
    if *prefix == "gh api" {
        // `gh api` defaults to GET; any flag that sets a method or a body can mutate.
        let mutating = |a: &&str| {
            matches!(*a, "-X" | "-f" | "-F" | "--input")
                || a.starts_with("--method")
                || a.starts_with("--field")
                || a.starts_with("--raw-field")
                || a.starts_with("--input")
                || (a.starts_with("-X") && a.len() > 2)
        };
        if args.iter().any(mutating) || command.contains("graphql") {
            return false;
        }
    }
    true
}

pub fn allowed(tool: &str, input: &Value) -> bool {
    if tool.starts_with("mcp__") {
        return mcp_is_read_only(tool);
    }
    if tool == "Bash" {
        return input
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(bash_is_read_only);
    }
    BUILTIN_READ_TOOLS.contains(&tool)
}

/// Entry point for `pr-tour hook-gate`.
pub fn run_hook() {
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let event: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let tool = event.get("tool_name").and_then(Value::as_str).unwrap_or("");
    let input = event.get("tool_input").cloned().unwrap_or(Value::Null);
    let ok = allowed(tool, &input);
    let reason = if ok {
        "pr-tour: read-only tool"
    } else {
        "pr-tour sessions are read-only: this tool can modify state, so it is blocked. Do not retry; continue without it."
    };
    println!(
        "{}",
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": if ok { "allow" } else { "deny" },
                "permissionDecisionReason": reason,
            }
        })
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash(cmd: &str) -> bool {
        allowed("Bash", &json!({ "command": cmd }))
    }

    #[test]
    fn mcp_reads_allowed_writes_denied() {
        for t in [
            "mcp__claude_ai_Linear__get_issue",
            "mcp__claude_ai_Linear__list_comments",
            "mcp__plugin_slack_slack__slack_search_public_and_private",
            "mcp__plugin_slack_slack__slack_read_thread",
            "mcp__claude_ai_Atlassian__getJiraIssue",
            "mcp__claude_ai_Atlassian__searchConfluenceUsingCql",
            "mcp__claude_ai_Notion__notion-fetch",
            "mcp__claude_ai_Google_Docs__read_document",
        ] {
            assert!(allowed(t, &Value::Null), "{t} should be allowed");
        }
        for t in [
            "mcp__claude_ai_Linear__save_comment",
            "mcp__claude_ai_Linear__create_issue_label",
            "mcp__claude_ai_Linear__resolve_diff_thread",
            "mcp__claude_ai_Linear__get_or_create_thing",
            "mcp__plugin_slack_slack__slack_send_message",
            "mcp__plugin_slack_slack__slack_get_file_upload_url",
            "mcp__claude_ai_Atlassian__createJiraIssue",
            "mcp__claude_ai_Atlassian__addCommentToJiraIssue",
            "mcp__claude_ai_Notion__notion-update-page",
            "mcp__nvim__exec",
            "mcp__nvim__open_file",
        ] {
            assert!(!allowed(t, &Value::Null), "{t} should be denied");
        }
    }

    #[test]
    fn builtins() {
        assert!(allowed("Read", &Value::Null));
        assert!(allowed("Grep", &Value::Null));
        assert!(!allowed("Edit", &Value::Null));
        assert!(!allowed("Write", &Value::Null));
        assert!(!allowed("Agent", &Value::Null));
    }

    #[test]
    fn bash_is_restricted_to_plain_read_commands() {
        assert!(bash("git log --oneline -5"));
        assert!(bash("git show abc123:src/main.rs"));
        assert!(bash("gh pr view 12 --json title"));
        assert!(bash("gh api repos/o/r/pulls/1/comments"));
        assert!(bash("rg -n foo src"));

        assert!(!bash("gh pr comment 12 --body hi"));
        assert!(!bash("gh pr merge 12"));
        assert!(!bash("gh api -X POST repos/o/r/issues"));
        assert!(!bash("gh api repos/o/r/issues -f title=x"));
        assert!(!bash("gh api --method=DELETE repos/o/r"));
        assert!(!bash("gh api graphql -f query=x"));
        assert!(!bash("git push"));
        assert!(!bash("git log; rm -rf ."));
        assert!(!bash("cat x > y"));
        assert!(!bash("git diff --output=/tmp/x"));
        assert!(!bash("echo $(rm x)"));
        assert!(!bash("rm -rf ."));
        assert!(!bash("lsblk"));
    }
}
