//! GitHub access through the `gh` CLI (reuses the user's existing auth).

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::diff::Side;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrRef {
    pub owner: String,
    pub repo: String,
    pub number: u64,
}

impl PrRef {
    /// Accepts `https://github.com/o/r/pull/12[/files…]` or `o/r#12`.
    pub fn parse(input: &str) -> Result<PrRef> {
        let input = input.trim();
        if let Some((slug, number)) = input.split_once('#') {
            if let (Some((owner, repo)), Ok(number)) = (slug.split_once('/'), number.parse()) {
                return Ok(PrRef { owner: owner.into(), repo: repo.into(), number });
            }
        }
        let path = input
            .split_once("github.com/")
            .map(|(_, p)| p)
            .context("expected a GitHub PR link (https://github.com/owner/repo/pull/123) or owner/repo#123")?;
        let parts: Vec<&str> = path.split(['/', '?', '#']).collect();
        match parts.as_slice() {
            [owner, repo, "pull", number, ..] => Ok(PrRef {
                owner: owner.to_string(),
                repo: repo.to_string(),
                number: number.parse().context("PR number is not a number")?,
            }),
            _ => bail!("not a pull request link: {input}"),
        }
    }

    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    pub fn url(&self) -> String {
        format!("https://github.com/{}/pull/{}", self.slug(), self.number)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Author {
    #[serde(default)]
    pub login: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pr {
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub author: Author,
    pub base_ref_name: String,
    pub head_ref_name: String,
    pub head_ref_oid: String,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    #[serde(default)]
    pub changed_files: u64,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub is_draft: bool,
}

pub(crate) fn gh(args: &[&str], stdin: Option<&str>) -> Result<String> {
    let mut child = Command::new("gh")
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("could not run `gh` (is the GitHub CLI installed?)")?;
    if let Some(input) = stdin {
        child.stdin.take().unwrap().write_all(input.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("gh {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The login `gh` is signed in as, asked once per run.
pub fn viewer() -> Option<String> {
    static LOGIN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    LOGIN
        .get_or_init(|| {
            gh(&["api", "user", "--jq", ".login"], None)
                .ok()
                .map(|login| login.trim().to_string())
                .filter(|login| !login.is_empty())
        })
        .clone()
}

pub fn fetch_pr(pr: &PrRef) -> Result<(Pr, String)> {
    let url = pr.url();
    let meta = gh(
        &[
            "pr", "view", &url, "--json",
            "title,body,author,baseRefName,headRefName,headRefOid,additions,deletions,changedFiles,state,isDraft",
        ],
        None,
    )?;
    let meta: Pr = serde_json::from_str(&meta).context("unexpected `gh pr view` output")?;
    let diff = gh(&["pr", "diff", &url], None)?;
    Ok((meta, diff))
}

/// If `dir` is a checkout of the PR's repository, the tour can read the
/// surrounding code, not just the diff.
pub fn checkout_for(pr: &PrRef, dir: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["-C", &dir.to_string_lossy(), "remote", "-v"])
        .output()
        .ok()?;
    let remotes = String::from_utf8_lossy(&out.stdout).to_lowercase();
    let slug = pr.slug().to_lowercase();
    let matches = remotes.lines().any(|l| {
        l.contains(&format!("{slug}.git")) || l.contains(&format!("{slug} "))
    });
    if !matches {
        return None;
    }
    let top = Command::new("git")
        .args(["-C", &dir.to_string_lossy(), "rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    Some(PathBuf::from(String::from_utf8_lossy(&top.stdout).trim()))
}

/// The checkout configured for this repository in
/// `~/.config/pr-tour/config.json`:
///
/// ```json
/// { "repos": { "owner/repo": "~/code/repo" } }
/// ```
pub fn configured_checkout(pr: &PrRef) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let raw = std::fs::read_to_string(base.join("pr-tour").join("config.json")).ok()?;
    let config: Value = serde_json::from_str(&raw).ok()?;
    let slug = pr.slug().to_lowercase();
    let path = config["repos"]
        .as_object()?
        .iter()
        .find(|(name, _)| name.to_lowercase() == slug)?
        .1
        .as_str()?;
    let path = match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(path),
    };
    path.is_dir().then_some(path)
}

/// Make the PR's head commit available in the checkout so Claude can read
/// files as of the PR (`git show <sha>:path`). Only fetches objects; the
/// working tree and branches are untouched. Failure is fine: the tour then
/// works from whatever the checkout has.
pub fn fetch_head(checkout: &Path, pr: &PrRef) {
    let _ = Command::new("git")
        .args(["-C", &checkout.to_string_lossy(), "fetch", "--quiet", "--no-tags", "origin"])
        .arg(format!("refs/pull/{}/head", pr.number))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// A file's text as of `sha`: from the local checkout when it has the commit
/// (no network), otherwise from GitHub.
pub fn fetch_file(pr: &PrRef, sha: &str, path: &str, checkout: Option<&Path>) -> Result<String> {
    if let Some(dir) = checkout {
        let out = Command::new("git")
            .args(["-C", &dir.to_string_lossy(), "show", &format!("{sha}:{path}")])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        if let Ok(out) = out {
            if out.status.success() {
                return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
            }
        }
    }
    gh(
        &[
            "api",
            &format!("repos/{}/{}/contents/{}?ref={sha}", pr.owner, pr.repo, encode_path(path)),
            "-H",
            "Accept: application/vnd.github.raw",
        ],
        None,
    )
}

/// Percent-encode a repository path for a URL, keeping the slashes.
fn encode_path(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            b => format!("%{b:02X}"),
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct ReviewComment {
    pub path: String,
    /// `None` for comments that could not be tied to a diff line; these are
    /// folded into the review body instead.
    pub line: Option<(Side, u32)>,
    pub body: String,
}

/// What a review says overall.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Comment,
    Approve,
    RequestChanges,
}

impl Verdict {
    pub const ALL: [Verdict; 3] = [Verdict::Comment, Verdict::Approve, Verdict::RequestChanges];

    /// The `event` GitHub's review API expects.
    pub fn github(self) -> &'static str {
        match self {
            Verdict::Comment => "COMMENT",
            Verdict::Approve => "APPROVE",
            Verdict::RequestChanges => "REQUEST_CHANGES",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Verdict::Comment => "Comment",
            Verdict::Approve => "Approve",
            Verdict::RequestChanges => "Request changes",
        }
    }

    /// GitHub accepts an approval with nothing attached, but a comment-only
    /// or change-requesting review has to say something.
    pub fn needs_comments(self) -> bool {
        self != Verdict::Approve
    }
}

/// The request body for `POST /repos/{o}/{r}/pulls/{n}/reviews`.
/// `summary` is the review's own comment, as typed into GitHub's submit box;
/// comments with no line to attach to follow it in the body.
pub fn review_payload(commit: &str, verdict: Verdict, summary: &str, comments: &[ReviewComment]) -> Value {
    let mut body = summary.trim().to_string();
    let mut inline = Vec::new();
    for c in comments {
        match c.line {
            Some((side, line)) => inline.push(json!({
                "path": c.path,
                "line": line,
                "side": side.github(),
                "body": c.body,
            })),
            None => {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                if c.path.is_empty() {
                    body.push_str(&c.body);
                } else {
                    body.push_str(&format!("**`{}`** — {}", c.path, c.body));
                }
            }
        }
    }
    json!({ "commit_id": commit, "event": verdict.github(), "body": body, "comments": inline })
}

/// Post all drafts as a single review. Returns the review's URL.
pub fn submit_review(
    pr: &PrRef,
    commit: &str,
    verdict: Verdict,
    summary: &str,
    comments: &[ReviewComment],
) -> Result<String> {
    let payload = review_payload(commit, verdict, summary, comments).to_string();
    let endpoint = format!("repos/{}/pulls/{}/reviews", pr.slug(), pr.number);
    let out = gh(&["api", &endpoint, "--method", "POST", "--input", "-"], Some(&payload))?;
    let v: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
    Ok(v["html_url"].as_str().unwrap_or(&pr.url()).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pr_links() {
        let want = PrRef { owner: "acme".into(), repo: "api".into(), number: 42 };
        assert_eq!(PrRef::parse("https://github.com/acme/api/pull/42").unwrap(), want);
        assert_eq!(PrRef::parse("https://github.com/acme/api/pull/42/files#diff-abc").unwrap(), want);
        assert_eq!(PrRef::parse("github.com/acme/api/pull/42?w=1").unwrap(), want);
        assert_eq!(PrRef::parse("acme/api#42").unwrap(), want);
        assert!(PrRef::parse("https://github.com/acme/api/issues/42").is_err());
        assert!(PrRef::parse("nonsense").is_err());
    }

    #[test]
    fn review_payload_splits_inline_and_body_comments() {
        let p = review_payload(
            "abc",
            Verdict::Comment,
            "",
            &[
                ReviewComment { path: "a.rs".into(), line: Some((Side::New, 7)), body: "x".into() },
                ReviewComment { path: "b.rs".into(), line: Some((Side::Old, 3)), body: "y".into() },
                ReviewComment { path: "c.rs".into(), line: None, body: "general".into() },
            ],
        );
        assert_eq!(p["event"], "COMMENT");
        assert_eq!(p["commit_id"], "abc");
        assert_eq!(p["comments"].as_array().unwrap().len(), 2);
        assert_eq!(p["comments"][0]["side"], "RIGHT");
        assert_eq!(p["comments"][1]["side"], "LEFT");
        assert_eq!(p["comments"][1]["line"], 3);
        assert!(p["body"].as_str().unwrap().contains("general"));

        // The verdict is the review event; an approval can be empty.
        let approve = review_payload("abc", Verdict::Approve, "", &[]);
        assert_eq!(approve["event"], "APPROVE");
        assert_eq!(approve["comments"].as_array().unwrap().len(), 0);
        assert_eq!(review_payload("abc", Verdict::RequestChanges, "", &[])["event"], "REQUEST_CHANGES");
        // The summary leads the body; loose comments follow it.
        let loose = [ReviewComment { path: String::new(), line: None, body: "Also this.".into() }];
        assert_eq!(review_payload("abc", Verdict::Comment, " Looks good overall.\n", &loose)["body"], "Looks good overall.\n\nAlso this.");
        assert_eq!(review_payload("abc", Verdict::Approve, "Ship it", &[])["body"], "Ship it");
        assert!(Verdict::Comment.needs_comments() && Verdict::RequestChanges.needs_comments());
        assert!(!Verdict::Approve.needs_comments());
    }
}
