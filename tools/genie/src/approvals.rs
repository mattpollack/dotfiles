//! Which commands each extension may run. Approval is tied to the exact source
//! text: edit the extension and it has to ask again.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::paths;

/// What the search mode we ship may run, as long as it is unmodified.
const BUNDLED: &[&str] = &["/usr/bin/mdfind", "/usr/bin/open"];

#[derive(Default, Serialize, Deserialize)]
struct Entry {
    source: String,
    programs: BTreeSet<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Approvals(BTreeMap<String, Entry>);

impl Approvals {
    pub fn load() -> Self {
        std::fs::read(paths::state().join("approvals.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn allows(&self, extension: &str, source: &str, program: &str) -> bool {
        if source == paths::SEARCH && BUNDLED.contains(&program) {
            return true;
        }
        self.0.get(extension).is_some_and(|e| e.source == source && e.programs.contains(program))
    }

    pub fn allow(&mut self, extension: &str, source: &str, program: &str) {
        let entry = self.0.entry(extension.to_string()).or_default();
        if entry.source != source {
            *entry = Entry { source: source.to_string(), programs: BTreeSet::new() };
        }
        entry.programs.insert(program.to_string());
    }

    pub fn save(&self) -> std::io::Result<()> {
        std::fs::write(paths::state().join("approvals.json"), serde_json::to_vec_pretty(self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_an_extension_revokes_its_approvals() {
        let mut a = Approvals::default();
        a.allow("prs", "v1", "gh");
        assert!(a.allows("prs", "v1", "gh"));
        assert!(!a.allows("prs", "v1", "rm"));
        assert!(!a.allows("prs", "v2", "gh"));
        assert!(!a.allows("other", "v1", "gh"));
        a.allow("prs", "v2", "git");
        assert!(!a.allows("prs", "v2", "gh"), "old grants do not carry over");

        assert!(a.allows("search", paths::SEARCH, "/usr/bin/mdfind"));
        assert!(!a.allows("search", paths::SEARCH, "rm"));
        assert!(!a.allows("search", &format!("{} ", paths::SEARCH), "/usr/bin/mdfind"));
    }
}
