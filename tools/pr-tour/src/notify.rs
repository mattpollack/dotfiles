//! macOS notifications, through `osascript` (no extra dependency, and it
//! works for a bare binary that is not an app bundle).

use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq)]
pub struct Notification {
    pub title: String,
    pub subtitle: String,
    pub body: String,
}

/// AppleScript string literal contents: backslashes and quotes escaped,
/// control characters dropped.
fn quote(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .flat_map(|c| match c {
            '"' | '\\' => vec!['\\', c],
            c => vec![c],
        })
        .collect()
}

pub fn script(n: &Notification) -> String {
    format!(
        "display notification \"{}\" with title \"{}\" subtitle \"{}\" sound name \"Glass\"",
        quote(&n.body),
        quote(&n.title),
        quote(&n.subtitle)
    )
}

/// Whether notifications are wanted at all (`PR_TOUR_NO_NOTIFY=1` turns them off).
pub fn enabled() -> bool {
    !cfg!(test) && std::env::var_os("PR_TOUR_NO_NOTIFY").is_none()
}

/// Fire and forget: a notification that fails to show is not worth an error.
pub fn send(n: &Notification) {
    let _ = Command::new("osascript")
        .args(["-e", &script(n)])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_cannot_break_out_of_the_script() {
        let n = Notification {
            title: "Review requested".into(),
            subtitle: "api#7 · octo".into(),
            body: "Fix \"quotes\" and \\ slashes\" & do shell script \"x\"\nnext".into(),
        };
        let s = script(&n);
        assert!(s.contains(r#"Fix \"quotes\" and \\ slashes\" & do shell script \"x\"next"#));
        // Every quote inside the three literals is escaped: only the six
        // delimiters and the sound name's two are bare.
        let bare = s.replace("\\\\", "").replace("\\\"", "").matches('"').count();
        assert_eq!(bare, 8);
    }
}
