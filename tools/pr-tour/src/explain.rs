//! The product explainer (experimental): what the PR means for the product
//! rather than for the code. Claude describes the areas of the product the
//! change touches, how they work today and what is different afterwards,
//! with diagrams where a picture is clearer than a paragraph.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    claude::{Request, Session},
    diagram::Diagram,
    diff::Diff,
    github::{Pr, PrRef},
    tour,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub title: String,
    /// Markdown.
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub diagram: Option<Diagram>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// Who or what part of the product this is about.
    pub area: String,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Term {
    pub term: String,
    pub meaning: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Explainer {
    /// One or two sentences: the change, in product terms.
    pub headline: String,
    /// The few terms a newcomer needs.
    #[serde(default)]
    pub glossary: Vec<Term>,
    #[serde(default)]
    pub changes: Vec<Change>,
    #[serde(default)]
    pub sections: Vec<Section>,
    /// What to try by hand to see the change working.
    #[serde(default)]
    pub try_it: Vec<String>,
    /// Product questions the code and documents leave open.
    #[serde(default)]
    pub open_questions: Vec<String>,
}

pub fn schema() -> Value {
    let s = || json!({ "type": "string" });
    let strings = || json!({ "type": "array", "items": { "type": "string" } });
    let change = || json!({ "type": "string", "enum": ["added", "changed", "removed", "unchanged"] });
    json!({
        "type": "object",
        "required": ["headline", "changes", "sections"],
        "properties": {
            "headline": s(),
            "glossary": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["term", "meaning"],
                    "properties": { "term": s(), "meaning": s() }
                }
            },
            "changes": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["area", "before", "after"],
                    "properties": { "area": s(), "before": s(), "after": s() }
                }
            },
            "sections": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["title", "body"],
                    "properties": {
                        "title": s(),
                        "body": s(),
                        "diagram": {
                            "type": "object",
                            "required": ["title", "nodes", "edges"],
                            "properties": {
                                "title": s(),
                                "direction": { "type": "string", "enum": ["down", "right"] },
                                "caption": s(),
                                "nodes": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "required": ["id", "label"],
                                        "properties": {
                                            "id": s(),
                                            "label": s(),
                                            "kind": { "type": "string", "enum": ["actor", "screen", "service", "data", "external"] },
                                            "change": change()
                                        }
                                    }
                                },
                                "edges": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "required": ["from", "to"],
                                        "properties": { "from": s(), "to": s(), "label": s(), "change": change() }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "try_it": strings(),
            "open_questions": strings()
        }
    })
}

const INSTRUCTIONS: &str = r#"Write a product explainer for this pull request: what it means for the product and the people who
use it, not for the code.

Who is reading: someone smart who has NO context. They have never seen this part of the product, do
not know its vocabulary, and have not read the ticket. That is why they opened the explainer. Start
further back than feels necessary, stay high level, and only go into detail where the change cannot
be understood without it.

This session is read-only. Read whatever you need: the code around the change, the ticket, the PRD or
design doc, Slack. Budget about 15 tool calls beyond what you already know.

# Voice

Write the way you would explain it to a colleague over coffee: warm, direct, plain.

- Brief. Short sentences, short paragraphs. If a sentence does not help the reader picture the
  product, cut it. A section body is two to four sentences, or a few short bullets. Never both a
  paragraph and a list saying the same thing.
- Say "you" and "we" where it reads naturally ("when you open the page, you see...").
- Everyday words. The first time a product term appears, say what it is in a few words, and add it
  to `glossary`. No internal jargon left unexplained, no ticket-speak, no acronyms without expansion.
- Concrete over abstract: a small example ("say an org has three templates...") beats a general rule.
- No code, no file or function names, no code blocks. If the only way to say something is in code
  terms, it is too detailed for this page.
- No filler, no hedging, no selling. Do not open with "This PR". Do not restate the title.

# Show it: diagrams carry the explanation

Lean on pictures. Aim for a diagram in most sections: three to five in total. The body then only
needs to say what the picture cannot. Good subjects, roughly in the order a newcomer needs them:

1. The big picture: who uses this area and what it is for (people, the screens they touch, what
   comes out the other end).
2. How it works today, as a flow from start to finish.
3. The same flow with this PR's change standing out in it.
4. A decision the system makes ("which template does this person get?"), as a small flowchart.
5. Before versus after, when the change is easiest to see side by side: draw the before in one
   section and the after in the next, with the same nodes in the same order.

Each diagram makes ONE point. If you need a second point, draw a second diagram. A diagram that
merely lists the parts, or that needs its caption to be understood, is not worth drawing.

- Four to eight nodes; never more than ten. `label` is a few plain words a newcomer would
  understand ("Birthday Emails setup page", not a class name). `id` is a short unique slug.
- `kind`: `actor` for a person or role, `screen` for something people see, `service` for something
  the system does behind the scenes, `data` for stored information, `external` for another company's
  system.
- `change` on nodes and edges marks what this PR does: `added`, `changed`, `removed`, `unchanged`.
  Most of a diagram is `unchanged`: it shows the area, with the change standing out. A diagram of
  how things work today has no changes marked at all.
- Edges point the way things flow. `label` is one to three plain words ("opens", "picks first
  match"), or empty when the arrow speaks for itself. Keep every edge pointing forward: never draw
  one back to an earlier step; say in the body that it repeats.
- `direction`: `down` for flows and decisions, `right` for short chains of up to five steps.
- `title`: what the picture shows, as a plain phrase. `caption`: one short sentence on the one
  thing to notice.

# What to fill in

- `headline`: one or two short sentences. What is different now, and for whom, in words a newcomer
  follows.
- `glossary`: the three to six terms a newcomer needs, each with a one-line `meaning` in plain words.
- `sections`: three to five. Suggested arc: what this part of the product is and who it is for;
  how it works today; what is changing and why (the human reason, from the ticket); what stays the
  same or is easy to mix up with it. Give each a short, friendly `title` (a question works well:
  "So what's actually changing?").
- `changes`: the before and after, one row per thing that is different for someone. `area` is who
  and where in a few words; `before` and `after` are one short sentence each. Two to five rows.
  Leave out anything nobody outside the team would notice.
- `try_it`: three to five short steps to see the change for yourself.
- `open_questions`: product questions still unanswered, each one sentence. Empty if none.

Say plainly when you could not find something out rather than filling the gap."#;

/// The request that builds the explainer. Forks the tour's session when
/// there is one: it has already read the diff, the ticket and the docs.
pub fn request(
    pr_ref: &PrRef,
    pr: &Pr,
    diff: &Diff,
    cwd: PathBuf,
    has_checkout: bool,
    tour_session: Option<String>,
    model: Option<String>,
) -> Request {
    let (session, prompt) = match tour_session {
        Some(id) => (
            Session::Fork(id),
            format!("Set the review tour aside for a moment; this is a different deliverable about the same pull request.\n\n{INSTRUCTIONS}"),
        ),
        None => (
            Session::New,
            format!(
                "{INSTRUCTIONS}\n\n# The pull request\n\n{} — {}\n{}\n\n<pr_description>\n{}\n</pr_description>\n\n{}\n\nRows in the diff are `OLD NEW ±|code`.\n\n{}",
                pr_ref.url(),
                pr.title,
                if has_checkout {
                    format!("Your working directory is a checkout of {}; the PR's head commit is {}.", pr_ref.slug(), pr.head_ref_oid)
                } else {
                    "There is no local checkout; work from the diff and `gh api` (GET only).".to_string()
                },
                pr.body.trim(),
                "Find the ticket from the title, branch or description and read it with your MCP tools.",
                diff.annotated(120_000),
            ),
        ),
    };
    Request { prompt, cwd, model, session, schema: Some(schema()) }
}

/// Parse Claude's answer and tidy it.
pub fn finish(structured: Option<Value>, text: &str) -> anyhow::Result<Explainer> {
    let mut explainer: Explainer = match structured {
        Some(value) => serde_json::from_value(value)?,
        None => serde_json::from_str(text)?,
    };
    for section in &mut explainer.sections {
        // A diagram with nothing in it is no diagram.
        if section.diagram.as_ref().is_some_and(|d| d.nodes.is_empty()) {
            section.diagram = None;
        }
    }
    Ok(explainer)
}

#[derive(Serialize, Deserialize)]
struct Cached {
    explainer: Explainer,
    /// `Diff::fingerprint` of the diff it explains.
    diff: String,
}

fn cache_path(pr: &PrRef, head: &str) -> PathBuf {
    let sha = &head[..head.len().min(12)];
    tour::cache_dir().join(format!("explain-{}-{}-{}-{sha}.json", pr.owner, pr.repo, pr.number))
}

/// Where rendered diagrams are kept.
pub fn diagram_dir() -> PathBuf {
    tour::cache_dir().join("diagrams")
}

pub fn load_cached(pr: &PrRef, head: &str, diff: &Diff) -> Option<Explainer> {
    let raw = std::fs::read_to_string(cache_path(pr, head)).ok()?;
    let cached: Cached = serde_json::from_str(&raw).ok()?;
    (cached.diff == diff.fingerprint).then_some(cached.explainer)
}

pub fn save_cached(pr: &PrRef, head: &str, diff: &Diff, explainer: &Explainer) {
    let path = cache_path(pr, head);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let cached = Cached { explainer: explainer.clone(), diff: diff.fingerprint.clone() };
    if let Ok(raw) = serde_json::to_string_pretty(&cached) {
        let _ = std::fs::write(path, raw);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample() -> Explainer {
        Explainer {
            headline: "Templates are listed in the order the send tries them.".into(),
            glossary: vec![Term { term: "Template".into(), meaning: "One version of the birthday email.".into() }],
            changes: vec![Change {
                area: "CS operator, Birthday Emails setup".into(),
                before: "Templates were listed newest first.".into(),
                after: "Templates are numbered in send order.".into(),
            }],
            sections: vec![
                Section {
                    title: "How birthday emails work today".into(),
                    body: "Each org has **templates**.\n\n- One is picked per alum.".into(),
                    diagram: Some(crate::diagram::tests::sample()),
                },
                Section { title: "What changes".into(), body: "The list order.".into(), diagram: None },
            ],
            try_it: vec!["Open Birthday Emails for a test org.".into()],
            open_questions: vec!["What about QA runs?".into()],
        }
    }

    #[test]
    fn the_schema_matches_the_model_and_empty_diagrams_are_dropped() {
        let schema = schema();
        let value = serde_json::to_value(sample()).unwrap();
        for key in schema["required"].as_array().unwrap() {
            assert!(value.get(key.as_str().unwrap()).is_some(), "{key} missing from the model");
        }
        let diagram = &schema["properties"]["sections"]["items"]["properties"]["diagram"]["properties"];
        let node = serde_json::to_value(&sample().sections[0].diagram.as_ref().unwrap().nodes[0]).unwrap();
        for key in node.as_object().unwrap().keys() {
            assert!(diagram["nodes"]["items"]["properties"].get(key).is_some(), "{key} not in the schema");
        }

        let answer = json!({
            "headline": "h", "changes": [],
            "sections": [{ "title": "t", "body": "b", "diagram": { "title": "d", "nodes": [], "edges": [] } }]
        });
        let explainer = finish(Some(answer), "").unwrap();
        assert!(explainer.sections[0].diagram.is_none());
        assert!(finish(None, "not json").is_err());
    }

    #[test]
    fn asks_in_the_tour_session_when_there_is_one() {
        let pr = crate::app::tests::pr();
        let pr_ref = PrRef::parse("acme/api#7").unwrap();
        let diff = crate::diff::parse(crate::app::tests::DIFF);
        let forked = request(&pr_ref, &pr, &diff, PathBuf::from("/tmp"), true, Some("sess".into()), None);
        assert!(matches!(forked.session, Session::Fork(ref id) if id == "sess"));
        assert!(!forked.prompt.contains("src/a.rs"), "the session has the diff already");
        let alone = request(&pr_ref, &pr, &diff, PathBuf::from("/tmp"), false, None, None);
        assert!(matches!(alone.session, Session::New));
        assert!(alone.prompt.contains("src/a.rs") && alone.prompt.contains("Test PR"));
        assert!(alone.prompt.contains("product explainer") && alone.schema.is_some());
    }
}
