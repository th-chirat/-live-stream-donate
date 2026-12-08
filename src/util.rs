//! Small, dependency-light helpers shared by the handlers.

use subtle::ConstantTimeEq;
use worker::*;

/// 128 bits of CSPRNG randomness, hex encoded (32 chars).
pub fn random_id() -> String {
    let mut buf = [0u8; 16];
    getrandom::getrandom(&mut buf).expect("crypto.getRandomValues unavailable");
    hex::encode(buf)
}

/// Accept only ids that `random_id` could have produced.
pub fn is_valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Constant-time string comparison for secrets (overlay/admin keys).
/// An empty expected value never matches, so a missing secret cannot be bypassed.
pub fn secret_eq(given: &str, expected: &str) -> bool {
    if expected.is_empty() || given.len() != expected.len() {
        return false;
    }
    given.as_bytes().ct_eq(expected.as_bytes()).into()
}

pub fn now_ms() -> i64 {
    Date::now().as_millis() as i64
}

/// Trim, drop control / invisible formatting characters, collapse whitespace,
/// and cap at `max_chars` Unicode scalar values. The overlay renders with
/// `textContent`, so this is about tidiness and length, not HTML escaping.
pub fn clean_text(input: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(input.len().min(max_chars * 4));
    let mut last_space = true;
    let mut count = 0;
    for c in input.chars() {
        if count >= max_chars {
            break;
        }
        let c = if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c };
        if c.is_control() || is_invisible_format(c) {
            continue;
        }
        if c.is_whitespace() {
            if last_space {
                continue;
            }
            last_space = true;
            out.push(' ');
        } else {
            last_space = false;
            out.push(c);
        }
        count += 1;
    }
    out.trim_end().to_string()
}

/// Bidi overrides and zero-width chars are used to spoof text on stream.
fn is_invisible_format(c: char) -> bool {
    matches!(c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' |
        '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}')
}

/// One character as the banned-word matcher sees it: lower case, with spaces,
/// punctuation and invisible characters dropped, so "b a.d" still matches "bad".
fn fold(c: char) -> Option<char> {
    if c.is_whitespace() || c.is_control() || is_invisible_format(c) || c.is_ascii_punctuation()
        || matches!(c, '‘' | '’' | '“' | '”' | '…' | '·' | '•' | '–' | '—' | '¯')
    {
        return None;
    }
    Some(c.to_lowercase().next().unwrap_or(c))
}

/// The matching form of a banned word ("" if nothing matchable is left).
pub fn fold_word(word: &str) -> String {
    word.chars().filter_map(fold).collect()
}

/// Replace every banned word in `text` with `repl` (one `repl` per hidden run).
/// `banned` must already be folded with `fold_word`. Substring match on purpose:
/// Thai has no spaces between words, so word boundaries can't be used.
pub fn mask_banned(text: &str, banned: &[String], repl: &str) -> String {
    if banned.is_empty() || text.is_empty() {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut folded = Vec::with_capacity(chars.len());
    let mut origin = Vec::with_capacity(chars.len()); // folded index -> chars index
    for (i, &c) in chars.iter().enumerate() {
        if let Some(f) = fold(c) {
            folded.push(f);
            origin.push(i);
        }
    }
    let mut hide = vec![false; chars.len()];
    for word in banned {
        let w: Vec<char> = word.chars().collect();
        if w.is_empty() || w.len() > folded.len() {
            continue;
        }
        for start in 0..=folded.len() - w.len() {
            if folded[start..start + w.len()] == w[..] {
                for h in &mut hide[origin[start]..=origin[start + w.len() - 1]] {
                    *h = true;
                }
            }
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut hiding = false;
    for (i, &c) in chars.iter().enumerate() {
        if hide[i] {
            if !hiding {
                out.push_str(repl);
            }
            hiding = true;
        } else {
            hiding = false;
            out.push(c);
        }
    }
    out
}

/// Identify audio by magic bytes; never trust the client's Content-Type.
pub fn sniff_audio(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 {
        return None;
    }
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some("audio/webm");
    }
    if bytes.starts_with(b"OggS") {
        return Some("audio/ogg");
    }
    if &bytes[4..8] == b"ftyp" {
        return Some("audio/mp4");
    }
    None
}

/// Profile pictures: PNG, JPEG or WebP only (never SVG, which can carry script).
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 {
        return None;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

pub fn json_response(status: u16, body: &serde_json::Value) -> Result<Response> {
    Ok(Response::from_json(body)?.with_status(status))
}

pub fn json_error(status: u16, message: &str) -> Result<Response> {
    json_response(status, &serde_json::json!({ "error": message }))
}

pub fn var_str(env: &Env, name: &str, default: &str) -> String {
    env.var(name).map(|v| v.to_string()).unwrap_or_else(|_| default.to_string())
}

pub fn var_num(env: &Env, name: &str, default: i64) -> i64 {
    env.var(name)
        .ok()
        .and_then(|v| v.to_string().trim().parse().ok())
        .unwrap_or(default)
}

/// Secrets are required: a missing one is a deployment error, never "open access".
pub fn secret(env: &Env, name: &str) -> Result<String> {
    let v = env.secret(name).map(|s| s.to_string()).unwrap_or_default();
    if v.is_empty() {
        return Err(Error::RustError(format!("missing secret {name}")));
    }
    Ok(v)
}

pub fn query_param(req: &Request, key: &str) -> Option<String> {
    req.url()
        .ok()?
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

pub fn bearer(req: &Request) -> Option<String> {
    let h = req.headers().get("Authorization").ok().flatten()?;
    h.strip_prefix("Bearer ").map(|s| s.trim().to_string())
}

/// Apply defensive headers to every response we build.
pub fn harden(mut resp: Response, csp: Option<&str>) -> Response {
    let h = resp.headers_mut();
    let csp = csp.unwrap_or("default-src 'none'; frame-ancestors 'none'; base-uri 'none'");
    let _ = h.set("Content-Security-Policy", csp);
    let _ = h.set("X-Content-Type-Options", "nosniff");
    let _ = h.set("Referrer-Policy", "no-referrer");
    let _ = h.set("Strict-Transport-Security", "max-age=63072000; includeSubDomains");
    let _ = h.set("Cross-Origin-Opener-Policy", "same-origin");
    let _ = h.set("Cross-Origin-Resource-Policy", "same-origin");
    if !h.has("Permissions-Policy").unwrap_or(false) {
        let _ = h.set("Permissions-Policy", "camera=(), microphone=(), geolocation=(), payment=()");
    }
    if !h.has("Cache-Control").unwrap_or(false) {
        let _ = h.set("Cache-Control", "no-store");
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_text() {
        assert_eq!(clean_text("  hi\n\n there\u{202E}!  ", 50), "hi there!");
        assert_eq!(clean_text("สวัสดีครับ", 3), "สวั");
        assert_eq!(clean_text("\u{0000}\u{200B}", 10), "");
    }

    #[test]
    fn ids() {
        assert!(is_valid_id("0123456789abcdef0123456789abcdef"));
        assert!(!is_valid_id("0123456789ABCDEF0123456789abcdef"));
        assert!(!is_valid_id("../../etc/passwd"));
    }

    #[test]
    fn secrets() {
        assert!(secret_eq("abc", "abc"));
        assert!(!secret_eq("abd", "abc"));
        assert!(!secret_eq("", ""));
    }

    #[test]
    fn sniffs() {
        assert_eq!(sniff_audio(&[0x1A, 0x45, 0xDF, 0xA3, 0, 0, 0, 0, 0, 0, 0, 0]), Some("audio/webm"));
        assert_eq!(sniff_audio(b"OggS\0\0\0\0\0\0\0\0"), Some("audio/ogg"));
        assert_eq!(sniff_audio(b"\0\0\0\x20ftypM4A "), Some("audio/mp4"));
        assert_eq!(sniff_audio(b"<html><script>"), None);
    }

    #[test]
    fn masks_banned_words() {
        let banned: Vec<String> = ["Bad", "คำหยาบ", "s p a m"].iter().map(|w| fold_word(w)).collect();
        assert_eq!(banned, vec!["bad", "คำหยาบ", "spam"]);
        assert_eq!(mask_banned("hello BAD world", &banned, "***"), "hello *** world");
        assert_eq!(mask_banned("b.a.d and b a d", &banned, "***"), "*** and ***");
        assert_eq!(mask_banned("นี่คือคำหยาบนะ", &banned, "***"), "นี่คือ***นะ");
        assert_eq!(mask_banned("คำ\u{200B}หยาบ", &banned, "***"), "***");
        assert_eq!(mask_banned("spamspam!", &banned, "***"), "***!");
        assert_eq!(mask_banned("badคำหยาบ", &banned, ""), "");
        assert_eq!(mask_banned("all good", &banned, "***"), "all good");
        assert_eq!(mask_banned("anything", &[], "***"), "anything");
        assert_eq!(fold_word(" . - "), "");
    }

    #[test]
    fn sniffs_images() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\n\0\0\0\0"), Some("image/png"));
        assert_eq!(sniff_image(b"\xFF\xD8\xFF\xE0\0\0\0\0\0\0\0\0"), Some("image/jpeg"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image(b"<svg onload=alert(1)>"), None);
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WAVEfmt "), None);
        assert_eq!(sniff_image(b"\x89PNG"), None);
    }
}
