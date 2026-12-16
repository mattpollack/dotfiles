//! Where things live. `GENIE_HOME` moves everything under one directory.

use std::path::PathBuf;

#[cfg(test)]
thread_local! {
    /// Each test runs on its own thread; this gives it its own home.
    pub static TEST_HOME: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn base(default: &str, sub: &str) -> PathBuf {
    #[cfg(test)]
    if let Some(home) = TEST_HOME.with_borrow(Clone::clone) {
        return home.join(sub);
    }
    match std::env::var_os("GENIE_HOME") {
        Some(root) => PathBuf::from(root).join(sub),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(default),
    }
}

/// The default text mode, seeded into the extensions directory.
pub const SEARCH: &str = include_str!("../extensions/search.lua");

/// The only directory Claude may write to.
pub fn extensions() -> PathBuf {
    base(".config/genie", "config").join("extensions")
}

/// Session id, command approvals and the unpacked skill. Deliberately outside
/// Claude's working directory, so it cannot approve its own commands.
pub fn state() -> PathBuf {
    base(".local/state/genie", "state")
}

/// The elements Claude can draw with, in extensions and in its replies.
pub const DRAWING: &str = include_str!("../skill/DRAWING.md");

/// The whole skill, as Claude reads it.
pub fn skill() -> String {
    format!("{}\n{DRAWING}", include_str!("../skill/SKILL.md"))
}

/// Create the directories, unpack the skill, and seed the search mode.
pub fn prepare() -> std::io::Result<()> {
    let extensions = extensions();
    std::fs::create_dir_all(&extensions)?;
    if !extensions.join("search.lua").exists() {
        std::fs::write(extensions.join("search.lua"), SEARCH)?;
    }
    let plugin = state().join("plugin");
    std::fs::create_dir_all(plugin.join(".claude-plugin"))?;
    std::fs::create_dir_all(plugin.join("skills/extensions"))?;
    std::fs::write(
        plugin.join(".claude-plugin/plugin.json"),
        r#"{"name":"genie","version":"0.1.0","description":"Build genie extensions"}"#,
    )?;
    std::fs::write(plugin.join("skills/extensions/SKILL.md"), skill())
}
