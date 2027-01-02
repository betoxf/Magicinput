//! A quick note to Bullfighter Studio from the panel, without an account. It goes to the same
//! place as the contact form on the website.

use std::io::Write;
use std::process::Stdio;

use crate::update;

const URL: &str = "https://bullfighterstudio.com/api/studio/contact";
/// The form needs an address to answer to. Ours means the person didn't leave one.
const NO_ANSWER: &str = "noreply@bullfighterstudio.com";
pub const MAX_NOTE: usize = 4000;

/// What gets sent: the note, the address if there is one, and both versions. Nothing else (no
/// names, pairing code or logs).
fn body(note: &str, email: &str, system: &str, other: Option<&str>) -> Option<String> {
    let (note, email) = (note.trim(), email.trim());
    if note.is_empty() || note.chars().count() > MAX_NOTE || !(email.is_empty() || plausible(email)) {
        return None;
    }
    let mut message = format!("{note}\n\nMagicInput {} on {system}", update::VERSION);
    if let Some(other) = other {
        message += &format!(", linked to MagicInput {other}");
    }
    if email.is_empty() {
        message += "\nNo email address given.";
    }
    let email = if email.is_empty() { NO_ANSWER } else { email };
    Some(serde_json::json!({ "email": email, "message": message, "page": "/magicinput/app" }).to_string())
}

fn plausible(email: &str) -> bool {
    !email.contains(char::is_whitespace)
        && email.split_once('@').is_some_and(|(name, host)| {
            !name.is_empty() && !host.contains('@') && host.split_once('.').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
        })
}

/// Send a note. Whether the studio has it.
pub fn send(note: &str, email: &str, other: Option<&str>) -> bool {
    let Some(body) = body(note, email, &update::system(), other) else { return false };
    let Some(mut cmd) = update::system_curl() else { return false };
    let sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
    cmd.args(["-q", "-fsS", "--proto", "=https", "--max-time", "20", "-o", sink, "-H", "Content-Type: application/json"]);
    let child = cmd.args(["--data-binary", "@-", URL]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { return false };
    let written = child.stdin.take().is_some_and(|mut i| i.write_all(body.as_bytes()).is_ok());
    child.wait().is_ok_and(|s| s.success()) && written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_carries_only_what_the_form_says() {
        let sent = |note: &str, email: &str| {
            let json: serde_json::Value = serde_json::from_str(&body(note, email, "macOS 15.5", Some("0.11.2"))?).unwrap();
            assert_eq!(json.as_object().unwrap().len(), 3);
            Some((json["email"].as_str()?.to_string(), json["message"].as_str()?.to_string()))
        };
        let (email, message) = sent(" It \"jumps\" back\n", "ana@example.com ").unwrap();
        assert_eq!(email, "ana@example.com");
        assert_eq!(message, format!("It \"jumps\" back\n\nMagicInput {} on macOS 15.5, linked to MagicInput 0.11.2", update::VERSION));
        let (email, message) = sent("Nice app", "").unwrap();
        assert_eq!(email, NO_ANSWER);
        assert!(message.ends_with("No email address given."));
        assert!(sent("  ", "").is_none());
        assert!(sent(&"é".repeat(MAX_NOTE), "").is_some() && sent(&"é".repeat(MAX_NOTE + 1), "").is_none());
        for bad in ["ana", "ana@", "@example.com", "ana@example", "a b@example.com", "a@b@c.com"] {
            assert!(sent("note", bad).is_none(), "{bad}");
        }
    }
}
