//! The PR's discussion as it stands on GitHub: review threads on lines of
//! the diff, and the conversation (plain comments and review summaries).
//! Read with one GraphQL query; replies and resolving go straight back.

use anyhow::{Context as _, Result};
use serde_json::Value;

use crate::diff::Side;
use crate::github::{self, PrRef};
use crate::triage::parse_iso;

#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    pub author: String,
    pub body: String,
    pub at: i64,
    pub url: String,
    /// For a review summary: APPROVED | CHANGES_REQUESTED | COMMENTED.
    pub verdict: Option<String>,
    /// Written by an app or automation rather than a person.
    pub bot: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Thread {
    /// GraphQL node id, for replying and resolving.
    pub id: String,
    pub resolved: bool,
    /// The code under it has changed since it was written.
    pub outdated: bool,
    pub path: String,
    /// Where it sits in the current diff. `None` once outdated.
    pub line: Option<(Side, u32)>,
    pub can_reply: bool,
    pub can_resolve: bool,
    pub comments: Vec<Comment>,
}

impl Thread {
    pub fn url(&self) -> &str {
        self.comments.first().map(|c| c.url.as_str()).unwrap_or("")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Discussion {
    pub threads: Vec<Thread>,
    /// Comments on the PR as a whole and review summaries, oldest first.
    pub conversation: Vec<Comment>,
}

const QUERY: &str = r#"
query($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 100) {
        nodes {
          id isResolved isOutdated path line originalLine diffSide
          viewerCanReply viewerCanResolve viewerCanUnresolve
          comments(first: 50) { nodes { author { login __typename } body createdAt url } }
        }
      }
      comments(first: 100) { nodes { author { login __typename } body createdAt url } }
      reviews(first: 100) { nodes { author { login __typename } body state submittedAt url } }
    }
  }
}"#;

pub fn fetch(pr: &PrRef) -> Result<Discussion> {
    let raw = github::gh(
        &[
            "api", "graphql",
            "-f", &format!("query={QUERY}"),
            "-f", &format!("owner={}", pr.owner),
            "-f", &format!("repo={}", pr.repo),
            "-F", &format!("number={}", pr.number),
        ],
        None,
    )?;
    let json: Value = serde_json::from_str(&raw).context("unexpected GitHub response")?;
    parse(&json).context("unexpected GitHub response shape")
}

fn comment(node: &Value, at: &str, verdict: Option<String>) -> Comment {
    Comment {
        author: node["author"]["login"].as_str().unwrap_or("ghost").to_string(),
        body: strip_html_comments(&node["body"].as_str().unwrap_or("").replace("\r\n", "\n")),
        at: parse_iso(node[at].as_str().unwrap_or("")),
        url: node["url"].as_str().unwrap_or("").to_string(),
        verdict,
        bot: node["author"]["__typename"] == "Bot",
    }
}

/// Drop `<!-- markers -->` that tools leave in comment bodies.
fn strip_html_comments(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        rest = rest[start..].find("-->").map(|end| &rest[start + end + 3..]).unwrap_or("");
    }
    out.push_str(rest);
    out.trim().to_string()
}

pub fn parse(json: &Value) -> Option<Discussion> {
    let pr = &json["data"]["repository"]["pullRequest"];
    if !pr.is_object() {
        return None;
    }
    let nodes = |v: &Value| v["nodes"].as_array().cloned().unwrap_or_default();
    let threads = nodes(&pr["reviewThreads"])
        .iter()
        .filter_map(|t| {
            let comments: Vec<Comment> =
                nodes(&t["comments"]).iter().map(|c| comment(c, "createdAt", None)).collect();
            if comments.is_empty() {
                return None;
            }
            let resolved = t["isResolved"].as_bool().unwrap_or(false);
            let side = Side::parse(t["diffSide"].as_str().unwrap_or("RIGHT"));
            Some(Thread {
                id: t["id"].as_str()?.to_string(),
                resolved,
                outdated: t["isOutdated"].as_bool().unwrap_or(false),
                path: t["path"].as_str().unwrap_or("").to_string(),
                line: t["line"].as_u64().map(|n| (side, n as u32)),
                can_reply: t["viewerCanReply"].as_bool().unwrap_or(false),
                can_resolve: t[if resolved { "viewerCanUnresolve" } else { "viewerCanResolve" }]
                    .as_bool()
                    .unwrap_or(false),
                comments,
            })
        })
        .collect();
    let mut conversation: Vec<Comment> =
        nodes(&pr["comments"]).iter().map(|c| comment(c, "createdAt", None)).collect();
    // A review with no summary text is only a container for its threads.
    conversation.extend(
        nodes(&pr["reviews"])
            .iter()
            .filter(|r| r["state"] != "PENDING")
            .map(|r| comment(r, "submittedAt", r["state"].as_str().map(str::to_string)))
            .filter(|c| !c.body.is_empty() || matches!(c.verdict.as_deref(), Some("APPROVED" | "CHANGES_REQUESTED"))),
    );
    conversation.sort_by_key(|c| c.at);
    Some(Discussion { threads, conversation })
}

#[cfg_attr(test, allow(dead_code))]
fn mutate(query: &str, fields: &[(&str, &str)]) -> Result<()> {
    let mut args: Vec<String> = vec!["api".into(), "graphql".into(), "-f".into(), format!("query={query}")];
    for (key, value) in fields {
        args.push("-f".into());
        args.push(format!("{key}={value}"));
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    github::gh(&args, None).map(|_| ())
}

#[cfg_attr(test, allow(dead_code))]
/// Post a reply in a review thread. It is visible on GitHub straight away.
pub fn reply(thread: &str, body: &str) -> Result<()> {
    mutate(
        "mutation($thread: ID!, $body: String!) { addPullRequestReviewThreadReply(input: {pullRequestReviewThreadId: $thread, body: $body}) { comment { id } } }",
        &[("thread", thread), ("body", body)],
    )
}

#[cfg_attr(test, allow(dead_code))]
pub fn set_resolved(thread: &str, resolved: bool) -> Result<()> {
    let query = if resolved {
        "mutation($thread: ID!) { resolveReviewThread(input: {threadId: $thread}) { thread { id } } }"
    } else {
        "mutation($thread: ID!) { unresolveReviewThread(input: {threadId: $thread}) { thread { id } } }"
    };
    mutate(query, &[("thread", thread)])
}

impl Thread {
    /// The thread as plain text, for Claude.
    pub fn transcript(&self) -> String {
        let place = match self.line {
            Some((side, line)) => format!(
                "{}:{line} ({})",
                self.path,
                if side == Side::Old { "old" } else { "new" }
            ),
            None => format!("{} (the code has changed since)", self.path),
        };
        let mut out = format!(
            "Thread on {place}{}:\n",
            if self.resolved { ", resolved" } else { ", unresolved" }
        );
        for c in &self.comments {
            out.push_str(&format!("  @{}: {}\n", c.author, c.body.replace('\n', "\n    ")));
        }
        out
    }
}

impl Discussion {
    pub fn is_empty(&self) -> bool {
        self.threads.is_empty() && self.conversation.is_empty()
    }

    pub fn unresolved(&self) -> usize {
        self.threads.iter().filter(|t| !t.resolved).count()
    }

    /// What reviewers have already said, appended to the tour prompt so
    /// Claude builds on the discussion instead of repeating it.
    pub fn prompt_section(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "\n\n# Existing review discussion on GitHub\n\
             Reviewers have already said the following. Do not suggest comments that repeat a point \
             made here. Where an unresolved thread concerns a stop, say in that stop whether the \
             current code addresses it.\n\n",
        );
        // Bots (ticket link-backs, CI summaries) are noise to a reviewer.
        for c in self.conversation.iter().filter(|c| !c.bot) {
            let verdict = c.verdict.as_deref().map(|v| format!(" [{v}]")).unwrap_or_default();
            out.push_str(&format!("@{}{verdict}: {}\n", c.author, c.body.replace('\n', "\n  ")));
        }
        for t in &self.threads {
            out.push('\n');
            out.push_str(&t.transcript());
        }
        // Long bot output should not crowd out the diff.
        if out.len() > 24_000 {
            let mut cut = 24_000;
            while !out.is_char_boundary(cut) {
                cut -= 1;
            }
            out.truncate(cut);
            out.push_str("\n[discussion truncated]\n");
        }
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn thread(id: &str, path: &str, line: Option<(Side, u32)>, body: &str) -> Thread {
        Thread {
            id: id.into(),
            resolved: false,
            outdated: line.is_none(),
            path: path.into(),
            line,
            can_reply: true,
            can_resolve: true,
            comments: vec![Comment {
                author: "rev".into(),
                body: body.into(),
                at: 100,
                url: format!("https://github.com/acme/api/pull/7#discussion_{id}"),
                verdict: None,
                bot: false,
            }],
        }
    }

    #[test]
    fn parses_threads_and_the_conversation() {
        let json = json!({ "data": { "repository": { "pullRequest": {
            "reviewThreads": { "nodes": [
                { "id": "T1", "isResolved": false, "isOutdated": false, "path": "src/a.rs", "line": 11,
                  "originalLine": 11, "diffSide": "LEFT", "viewerCanReply": true, "viewerCanResolve": true,
                  "viewerCanUnresolve": false,
                  "comments": { "nodes": [
                      { "author": { "login": "rev" }, "body": "Why?\r\nReally.", "createdAt": "2026-12-01T10:00:00Z", "url": "u1" },
                      { "author": { "login": "octo" }, "body": "Because.", "createdAt": "2026-12-01T11:00:00Z", "url": "u2" }
                  ] } },
                { "id": "T2", "isResolved": true, "isOutdated": true, "path": "src/b.rs", "line": null,
                  "originalLine": 3, "diffSide": "RIGHT", "viewerCanReply": true, "viewerCanResolve": false,
                  "viewerCanUnresolve": true,
                  "comments": { "nodes": [
                      { "author": null, "body": "Old point", "createdAt": "2026-12-01T09:00:00Z", "url": "u3" }
                  ] } },
                { "id": "T3", "isResolved": false, "isOutdated": false, "path": "x", "line": 1, "comments": { "nodes": [] } }
            ] },
            "comments": { "nodes": [
                { "author": { "login": "octo" }, "body": "<!-- marker -->\nReady for another look", "createdAt": "2026-12-02T10:00:00Z", "url": "c1" },
                { "author": { "login": "linkbot", "__typename": "Bot" }, "body": "Linked ENG-1", "createdAt": "2026-12-02T09:00:00Z", "url": "c0" }
            ] },
            "reviews": { "nodes": [
                { "author": { "login": "rev" }, "body": "", "state": "COMMENTED", "submittedAt": "2026-12-01T10:00:00Z", "url": "r1" },
                { "author": { "login": "rev" }, "body": "", "state": "APPROVED", "submittedAt": "2026-12-03T10:00:00Z", "url": "r2" },
                { "author": { "login": "rev" }, "body": "Needs tests", "state": "CHANGES_REQUESTED", "submittedAt": "2026-12-01T12:00:00Z", "url": "r3" },
                { "author": { "login": "me" }, "body": "draft", "state": "PENDING", "submittedAt": null, "url": "r4" }
            ] }
        } } } });
        let d = parse(&json).unwrap();
        assert_eq!(d.threads.len(), 2, "a thread with no comments is dropped");
        let t = &d.threads[0];
        assert_eq!((t.id.as_str(), t.line, t.resolved), ("T1", Some((Side::Old, 11)), false));
        assert_eq!(t.comments[0].body, "Why?\nReally.");
        assert_eq!(t.comments[1].author, "octo");
        assert!(t.can_reply && t.can_resolve);
        let t = &d.threads[1];
        assert_eq!((t.line, t.resolved, t.outdated, t.can_resolve), (None, true, true, true));
        assert_eq!(t.comments[0].author, "ghost");
        assert_eq!(d.unresolved(), 1);

        // Review summaries join the conversation in time order; an empty
        // "commented" review and my own pending one do not.
        let who: Vec<_> = d.conversation.iter().map(|c| (c.url.as_str(), c.verdict.as_deref())).collect();
        assert_eq!(who, [("r3", Some("CHANGES_REQUESTED")), ("c0", None), ("c1", None), ("r2", Some("APPROVED"))]);
        assert!(d.conversation[1].bot && !d.conversation[2].bot);
        assert_eq!(d.conversation[2].body, "Ready for another look");
        assert!(!d.prompt_section().contains("Linked ENG-1"), "bots are left out of what Claude reads");

        let prompt = d.prompt_section();
        assert!(prompt.contains("Thread on src/a.rs:11 (old), unresolved"));
        assert!(prompt.contains("@octo: Because."));
        assert!(prompt.contains("@rev [CHANGES_REQUESTED]: Needs tests"));
        assert!(Discussion::default().prompt_section().is_empty());
    }
}
