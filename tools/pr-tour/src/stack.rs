//! Stacked pull requests: chains of PRs where each one is based on the
//! branch of the one below it.
//!
//! A stack is discovered from branch names, not from who is assigned, so it
//! includes PRs I was never asked to review. Those still matter: they are
//! what the PR in front of me builds on, or where the "missing" piece lives.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::github::{self, PrRef};

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub pr: PrRef,
    pub title: String,
    pub url: String,
    pub author: String,
    pub draft: bool,
    pub head: String,
    pub head_ref: String,
    pub base_ref: String,
    /// APPROVED | CHANGES_REQUESTED | REVIEW_REQUIRED, from all reviewers.
    pub decision: Option<String>,
    /// My latest review on it, if any.
    pub my_review: Option<String>,
    /// My review is requested on it directly.
    pub requested: bool,
}

impl Member {
    pub fn key(&self) -> String {
        format!("{}#{}", self.pr.slug(), self.pr.number)
    }

    /// Whether this PR is part of my review work at all.
    pub fn mine(&self) -> bool {
        self.requested || self.my_review.is_some()
    }

    /// One short phrase on where this PR stands, for lists.
    pub fn status(&self) -> String {
        let mine = match (self.my_review.as_deref(), self.requested) {
            (Some("APPROVED"), false) => "you approved",
            (Some("CHANGES_REQUESTED"), false) => "you requested changes",
            (Some(_), false) => "you commented",
            (Some(_), true) => "your re-review requested",
            (None, true) => "your review requested",
            (None, false) => "not assigned to you",
        };
        let overall = match self.decision.as_deref() {
            _ if self.draft => ", draft",
            Some("APPROVED") if self.my_review.as_deref() != Some("APPROVED") => ", approved by others",
            Some("CHANGES_REQUESTED") if self.my_review.as_deref() != Some("CHANGES_REQUESTED") => {
                ", changes requested by others"
            }
            _ => "",
        };
        format!("{mine}{overall}")
    }
}

/// Members in review order: the bottom of the stack (closest to trunk) first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stack {
    pub members: Vec<Member>,
    /// The trunk branch the bottom PR targets.
    pub trunk: String,
}

impl Stack {
    pub fn position(&self, pr: &PrRef) -> Option<usize> {
        self.members.iter().position(|m| &m.pr == pr)
    }

    pub fn len(&self) -> usize {
        self.members.len()
    }

    /// The first PR, bottom-up, that is waiting on my review: where to
    /// start. `None` when nothing in the stack is waiting on me.
    pub fn next_for_me(&self) -> Option<usize> {
        self.members.iter().position(|m| m.requested)
    }

    /// The stack as Claude should see it while touring `pr`.
    pub fn describe(&self, pr: &PrRef) -> Option<String> {
        let at = self.position(pr)?;
        let mut out = format!(
            "This PR is part {} of {} in a stack of dependent pull requests. Each one is based on the \
             branch of the one before it, and the bottom one targets `{}`. The diff you are given is \
             only this PR's own layer.\n\n",
            at + 1,
            self.len(),
            self.trunk
        );
        for (i, m) in self.members.iter().enumerate() {
            out.push_str(&format!(
                "{} {}/{}  #{}  {}  [{}]{}\n",
                if i == at { "->" } else { "  " },
                i + 1,
                self.len(),
                m.pr.number,
                m.title,
                m.status(),
                if i == at { "  <- this PR" } else { "" }
            ));
        }
        out.push_str(&format!(
            "\nThe reviewer is not necessarily assigned to every PR in the stack, but all of it is \
             context. Use it:\n\
             - Before calling something missing (tests, wiring, a migration, cleanup, the caller of a new \
             function), check whether a later PR in the stack adds it: `gh pr view <n> -R {slug}` and \
             `gh pr diff <n> -R {slug}`. If it does, do not raise it; mention where it lands in the \
             narrative instead.\n\
             - Before questioning something this PR relies on, check the earlier PRs that introduce it.\n\
             - If a concern belongs to a different PR in the stack, say so in the suggestion rather than \
             pinning it on this one.\n\
             - In the summary, say in one sentence what this layer contributes to the stack as a whole.\n",
            slug = pr.slug()
        ));
        Some(out)
    }
}

/// Group one repository's open PRs into stacks. PRs that neither build on
/// another PR nor are built on are not stacks and are left out.
pub fn build(prs: Vec<Member>, trunk: &str) -> Vec<Stack> {
    let by_head: HashMap<&str, usize> = prs
        .iter()
        .enumerate()
        .rev() // on a duplicate branch name, the first (most recently updated) wins
        .map(|(i, p)| (p.head_ref.as_str(), i))
        .collect();
    let parent: Vec<Option<usize>> = prs
        .iter()
        .enumerate()
        .map(|(i, p)| {
            by_head
                .get(p.base_ref.as_str())
                .copied()
                .filter(|&parent| parent != i && p.base_ref != trunk)
        })
        .collect();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); prs.len()];
    for (i, p) in parent.iter().enumerate() {
        if let Some(p) = p {
            children[*p].push(i);
        }
    }
    for list in &mut children {
        list.sort_by_key(|&i| prs[i].pr.number);
    }

    let mut stacks = Vec::new();
    let mut seen = HashSet::new();
    for root in 0..prs.len() {
        if parent[root].is_some() || children[root].is_empty() {
            continue;
        }
        // Depth-first, so a branching stack still reads bottom-up per branch.
        let mut order = Vec::new();
        let mut todo = vec![root];
        while let Some(i) = todo.pop() {
            if !seen.insert(i) {
                continue;
            }
            order.push(i);
            todo.extend(children[i].iter().rev());
        }
        stacks.push(Stack {
            members: order.into_iter().map(|i| prs[i].clone()).collect(),
            trunk: prs[root].base_ref.clone(),
        });
    }
    stacks
}

fn safe(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect()
}

/// Every stack among the open PRs of the given repositories.
pub fn fetch(repos: &[(String, String)]) -> Result<Vec<Stack>> {
    if repos.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = String::from("query { viewer { login }\n");
    for (i, (owner, repo)) in repos.iter().enumerate() {
        query.push_str(&format!(
            r#"r{i}: repository(owner: "{}", name: "{}") {{
  defaultBranchRef {{ name }}
  pullRequests(states: OPEN, first: 100, orderBy: {{ field: UPDATED_AT, direction: DESC }}) {{
    nodes {{
      number title url isDraft headRefName baseRefName headRefOid isCrossRepository reviewDecision
      author {{ login }}
      viewerLatestReview {{ state }}
      reviewRequests(first: 20) {{ nodes {{ requestedReviewer {{ ... on User {{ login }} }} }} }}
    }}
  }}
}}
"#,
            safe(owner),
            safe(repo)
        ));
    }
    query.push('}');
    let raw = github::gh(&["api", "graphql", "-f", &format!("query={query}")], None)?;
    let json: Value = serde_json::from_str(&raw).context("unexpected GitHub response")?;
    Ok(parse(&json, repos))
}

pub fn parse(json: &Value, repos: &[(String, String)]) -> Vec<Stack> {
    let data = &json["data"];
    let login = data["viewer"]["login"].as_str().unwrap_or("");
    let mut stacks = Vec::new();
    for (i, (owner, repo)) in repos.iter().enumerate() {
        let node = &data[format!("r{i}")];
        let trunk = node["defaultBranchRef"]["name"].as_str().unwrap_or("main");
        let prs: Vec<Member> = node["pullRequests"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            // A fork's branch name says nothing about branches in this repo.
            .filter(|n| !n["isCrossRepository"].as_bool().unwrap_or(false))
            .filter_map(|n| {
                let text = |key: &str| n[key].as_str().unwrap_or("").to_string();
                Some(Member {
                    pr: PrRef { owner: owner.clone(), repo: repo.clone(), number: n["number"].as_u64()? },
                    title: text("title"),
                    url: text("url"),
                    author: n["author"]["login"].as_str().unwrap_or("ghost").to_string(),
                    draft: n["isDraft"].as_bool().unwrap_or(false),
                    head: text("headRefOid"),
                    head_ref: text("headRefName"),
                    base_ref: text("baseRefName"),
                    decision: n["reviewDecision"].as_str().map(str::to_string),
                    my_review: n["viewerLatestReview"]["state"]
                        .as_str()
                        .filter(|s| *s != "PENDING")
                        .map(str::to_string),
                    requested: n["reviewRequests"]["nodes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|r| r["requestedReviewer"]["login"].as_str() == Some(login)),
                })
            })
            .collect();
        stacks.extend(build(prs, trunk));
    }
    stacks
}

/// The stack containing `pr`, if it is in one.
pub fn stack_for(pr: &PrRef) -> Option<Stack> {
    fetch(&[(pr.owner.clone(), pr.repo.clone())])
        .ok()?
        .into_iter()
        .find(|s| s.position(pr).is_some())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn member(number: u64, head_ref: &str, base_ref: &str) -> Member {
        Member {
            pr: PrRef { owner: "acme".into(), repo: "api".into(), number },
            title: format!("PR {number}"),
            url: format!("https://github.com/acme/api/pull/{number}"),
            author: "octo".into(),
            draft: false,
            head: "aaa".into(),
            head_ref: head_ref.into(),
            base_ref: base_ref.into(),
            decision: None,
            my_review: None,
            requested: false,
        }
    }

    fn numbers(stack: &Stack) -> Vec<u64> {
        stack.members.iter().map(|m| m.pr.number).collect()
    }

    #[test]
    fn chains_prs_bottom_up_whatever_order_they_arrive_in() {
        let stacks = build(
            vec![
                member(12, "part-3", "part-2"),
                member(9, "solo", "main"),
                member(10, "part-1", "main"),
                member(11, "part-2", "part-1"),
            ],
            "main",
        );
        assert_eq!(stacks.len(), 1, "a lone PR is not a stack");
        assert_eq!(numbers(&stacks[0]), vec![10, 11, 12]);
        assert_eq!(stacks[0].trunk, "main");
        assert_eq!(stacks[0].position(&stacks[0].members[1].pr), Some(1));
    }

    #[test]
    fn keeps_members_i_am_not_assigned_to() {
        let mut prs = vec![
            member(10, "part-1", "main"),
            member(11, "part-2", "part-1"),
            member(12, "part-3", "part-2"),
        ];
        prs[0].requested = true;
        prs[2].my_review = Some("APPROVED".into());
        let stack = build(prs, "main").remove(0);
        assert_eq!(stack.len(), 3);
        assert!(stack.members[0].mine());
        assert!(!stack.members[1].mine(), "the middle PR is context only");
        assert_eq!(stack.members[1].status(), "not assigned to you");
        assert_eq!(stack.members[2].status(), "you approved");
    }

    #[test]
    fn review_starts_at_the_lowest_pr_waiting_on_me() {
        let mut prs = vec![
            member(10, "part-1", "main"),
            member(11, "part-2", "part-1"),
            member(12, "part-3", "part-2"),
        ];
        assert_eq!(build(prs.clone(), "main")[0].next_for_me(), None);
        prs[1].requested = true;
        prs[2].requested = true;
        assert_eq!(build(prs.clone(), "main")[0].next_for_me(), Some(1), "#10 is not mine, so #11 is first");
        // Already reviewed and not re-requested: it no longer comes first.
        prs[1].requested = false;
        prs[1].my_review = Some("APPROVED".into());
        assert_eq!(build(prs, "main")[0].next_for_me(), Some(2));
    }

    #[test]
    fn handles_branching_stacks_separate_stacks_and_cycles() {
        // 10 <- 11 <- 13, and 10 <- 12: a branch.
        let branched = build(
            vec![
                member(10, "a", "main"),
                member(11, "b", "a"),
                member(12, "c", "a"),
                member(13, "d", "b"),
            ],
            "main",
        );
        assert_eq!(numbers(&branched[0]), vec![10, 11, 13, 12]);

        let two = build(
            vec![
                member(1, "x1", "main"),
                member(2, "x2", "x1"),
                member(3, "y1", "release"),
                member(4, "y2", "y1"),
            ],
            "main",
        );
        assert_eq!(two.len(), 2);
        assert_eq!(two[1].trunk, "release", "a stack can sit on a non-default branch");

        // Two PRs pointing at each other have no bottom; they are not a stack.
        assert!(build(vec![member(1, "a", "b"), member(2, "b", "a")], "main").is_empty());
        // A PR whose head is the trunk name must not capture every PR as a child.
        let odd = build(vec![member(1, "main", "release"), member(2, "feature", "main")], "main");
        assert!(odd.is_empty());
    }

    #[test]
    fn describes_the_stack_for_the_tour_prompt() {
        let mut prs = vec![member(10, "part-1", "main"), member(11, "part-2", "part-1")];
        prs[1].requested = true;
        let stack = build(prs, "main").remove(0);
        let text = stack.describe(&stack.members[1].pr).unwrap();
        assert!(text.contains("part 2 of 2"));
        assert!(text.contains("   1/2  #10  PR 10  [not assigned to you]"));
        assert!(text.contains("-> 2/2  #11  PR 11  [your review requested]  <- this PR"));
        assert!(text.contains("gh pr diff <n> -R acme/api"));
        let outsider = PrRef { owner: "acme".into(), repo: "api".into(), number: 99 };
        assert!(stack.describe(&outsider).is_none());
    }

    #[test]
    fn parses_the_repository_response() {
        let pr = |n: u64, head: &str, base: &str, fork: bool, requested: &str| {
            json!({
                "number": n, "title": "T", "url": "u", "isDraft": false,
                "headRefName": head, "baseRefName": base, "headRefOid": "sha",
                "isCrossRepository": fork, "reviewDecision": "REVIEW_REQUIRED",
                "author": { "login": "octo" }, "viewerLatestReview": null,
                "reviewRequests": { "nodes": [{ "requestedReviewer": { "login": requested } }, { "requestedReviewer": {} }] }
            })
        };
        let response = json!({ "data": {
            "viewer": { "login": "me" },
            "r0": { "defaultBranchRef": { "name": "main" }, "pullRequests": { "nodes": [
                pr(2, "part-2", "part-1", false, "me"),
                pr(1, "part-1", "main", false, "someone"),
                pr(3, "part-1", "main", true, "me"),
            ]}}
        }});
        let stacks = parse(&response, &[("acme".into(), "api".into())]);
        assert_eq!(stacks.len(), 1);
        assert_eq!(numbers(&stacks[0]), vec![1, 2], "the fork's same-named branch is ignored");
        assert!(!stacks[0].members[0].requested);
        assert!(stacks[0].members[1].requested);
    }
}
