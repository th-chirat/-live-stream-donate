//! Server-side text-to-speech (Google Cloud TTS, Chirp3-HD Thai voices).
//!
//! OBS's browser source can't use the computer's speech voices, so the alert
//! text is turned into an MP3 here, cached in KV, and played by the overlay
//! through a plain <audio> element that OBS captures like any other sound.
//! Each donation is synthesized at most once per voice (cost + abuse control).

use serde_json::{json, Value};
use worker::{Method as Method_, *};

const API: &str = "https://texttospeech.googleapis.com/v1/text:synthesize";
pub const DEFAULT_VOICE: &str = "Kore";
/// Google rejects requests over 5000 bytes; Thai is 3 bytes per char in UTF-8.
const MAX_TEXT_BYTES: usize = 4800;

/// Voice names are Google's Chirp3-HD short names (Kore, Aoede, Charon, ...).
pub fn valid_voice(v: &str) -> bool {
    (2..=24).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Keyed by the text too, so editing the banned-word list re-synthesizes.
pub fn cache_key(id: &str, voice: &str, text: &str) -> String {
    // FNV-1a: not for security, only to tell texts apart.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("tts/{id}/{voice}/{h:016x}")
}

/// What the overlay reads: "<name> สนับสนุน <amount> บาท" + the text message.
/// Voice donations get only the announcement; their clip plays afterwards.
pub fn alert_text(name: &str, amount: i64, message: &str, with_message: bool) -> String {
    let mut s = format!("{} สนับสนุน {} บาท", speakable(name), group_thousands(amount));
    let message = speakable(message);
    if with_message && !message.is_empty() {
        s.push_str(". ");
        s.push_str(&message);
    }
    while s.len() > MAX_TEXT_BYTES {
        s.pop();
    }
    s
}

/// Drop emoji / pictographs (otherwise read out as "party popper" etc.).
fn speakable(s: &str) -> String {
    let kept: String = s
        .chars()
        .filter(|&c| {
            let u = c as u32;
            !(u >= 0x1F000 || (0x2600..=0x27BF).contains(&u) || (0x2B00..=0x2BFF).contains(&u) || u == 0xFE0F)
        })
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn group_thousands(n: i64) -> String {
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// Ask Google for an MP3 of `text`.
pub async fn synthesize(api_key: &str, voice: &str, text: &str) -> Result<Vec<u8>> {
    if !valid_voice(voice) {
        return Err(Error::RustError("bad voice".into()));
    }
    let body = json!({
        "input": { "text": text },
        "voice": { "languageCode": "th-TH", "name": format!("th-TH-Chirp3-HD-{voice}") },
        "audioConfig": { "audioEncoding": "MP3" },
    });
    let headers = Headers::new();
    headers.set("Content-Type", "application/json; charset=utf-8")?;
    // Header rather than ?key= so the key never lands in URL logs.
    headers.set("X-Goog-Api-Key", api_key)?;
    let mut init = RequestInit::new();
    init.with_method(Method_::Post)
        .with_headers(headers)
        .with_body(Some(body.to_string().into()));
    let req = Request::new_with_init(API, &init)?;
    let mut resp = Fetch::Request(req).send().await?;
    let status = resp.status_code();
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    if status != 200 {
        let msg = v["error"]["message"].as_str().unwrap_or("unknown");
        return Err(Error::RustError(format!("google tts {status}: {msg}")));
    }
    let b64 = v["audioContent"].as_str().unwrap_or_default();
    let bytes = base64_decode(b64).ok_or_else(|| Error::RustError("google tts: bad audio".into()))?;
    if bytes.len() < 100 {
        return Err(Error::RustError("google tts: empty audio".into()));
    }
    Ok(bytes)
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    let clean: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let trimmed = clean.strip_suffix(b"==").or_else(|| clean.strip_suffix(b"=")).unwrap_or(&clean);
    let mut out = Vec::with_capacity(trimmed.len() * 3 / 4);
    for chunk in trimmed.chunks(4) {
        if chunk.len() == 1 {
            return None;
        }
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= val(c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8h").unwrap(), b"hello!");
        assert_eq!(base64_decode("aGk=").unwrap(), b"hi");
        assert_eq!(base64_decode("aG\nk=").unwrap(), b"hi");
        assert!(base64_decode("a").is_none());
        assert!(base64_decode("aG*k").is_none());
    }

    #[test]
    fn voices() {
        assert!(valid_voice("Kore"));
        assert!(valid_voice("Achernar"));
        assert!(!valid_voice("Kore/../x"));
        assert!(!valid_voice("th-TH-Kore"));
        assert!(!valid_voice("K"));
    }

    #[test]
    fn text() {
        assert_eq!(alert_text("ก", 1500, "สู้ๆ", true), "ก สนับสนุน 1,500 บาท. สู้ๆ");
        assert_eq!(alert_text("ก", 20, "สู้ๆ", false), "ก สนับสนุน 20 บาท");
        assert_eq!(alert_text("ก", 20, "  ", true), "ก สนับสนุน 20 บาท");
        assert_eq!(alert_text("ก 🎉", 20, "เย้ 🎉🎉 ok", true), "ก สนับสนุน 20 บาท. เย้ ok");
        assert_eq!(group_thousands(1234567), "1,234,567");
        assert!(alert_text("ก", 1, &"ข".repeat(3000), true).len() <= MAX_TEXT_BYTES);
    }
}
