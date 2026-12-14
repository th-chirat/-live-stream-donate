//! Minimal Omise (Opn Payments) client.
//!
//! Trust model: nothing a browser or a webhook *says* about a payment is
//! believed. The Worker always re-reads the charge from api.omise.co with the
//! secret key, then checks it belongs to this donation and the amount matches.

use serde_json::Value;
use worker::*;

const API: &str = "https://api.omise.co";
const API_VERSION: &str = "2019-05-29";
/// How long a QR / TrueMoney payment link stays payable.
pub const PAY_WINDOW_S: i64 = 15 * 60;
/// Omise's minimum charge (checked against the API: ฿10–19 are rejected).
pub const MIN_BAHT: i64 = 20;

/// Thai banks supported by Omise "Mobile Banking" (pay inside the bank's app).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Bank {
    Kbank,
    Scb,
    Ktb,
}

impl Bank {
    fn parse(s: &str) -> Option<Bank> {
        Some(match s {
            "kbank" => Bank::Kbank,
            "scb" => Bank::Scb,
            "ktb" => Bank::Ktb,
            _ => return None,
        })
    }
}

/// Which Omise source to create for each donor choice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    PromptPay,
    /// TrueMoney on a phone: opens the TrueMoney app.
    TrueMoneyApp,
    /// TrueMoney on a computer: QR to scan with the TrueMoney app.
    TrueMoneyQr,
    /// Phone only: Omise redirects into the chosen bank's app.
    MobileBanking(Bank),
}

impl Method {
    /// `Err` holds a message for the donor.
    pub fn parse(method: &str, bank: &str, mobile: bool) -> std::result::Result<Method, &'static str> {
        Ok(match (method, mobile) {
            ("truemoney", true) => Method::TrueMoneyApp,
            ("truemoney", false) => Method::TrueMoneyQr,
            // The bank app must be on the same device, so computers use the PromptPay QR.
            ("mobile_banking", false) => return Err("Mobile Banking ใช้ได้บนมือถือเท่านั้น บนคอมพิวเตอร์เลือกพร้อมเพย์แล้วสแกนด้วยแอปธนาคารได้เลย"),
            ("mobile_banking", true) => Method::MobileBanking(Bank::parse(bank).ok_or("กรุณาเลือกธนาคาร")?),
            _ => Method::PromptPay,
        })
    }
    pub fn source_type(self) -> &'static str {
        match self {
            Method::PromptPay => "promptpay",
            Method::TrueMoneyApp => "truemoney_jumpapp",
            Method::TrueMoneyQr => "truemoney_qr",
            Method::MobileBanking(Bank::Kbank) => "mobile_banking_kbank",
            Method::MobileBanking(Bank::Scb) => "mobile_banking_scb",
            Method::MobileBanking(Bank::Ktb) => "mobile_banking_ktb",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Method::PromptPay => "promptpay",
            Method::TrueMoneyApp | Method::TrueMoneyQr => "truemoney",
            // Stored per bank so /admin shows which app was used.
            Method::MobileBanking(_) => self.source_type(),
        }
    }
}

/// Where we may send the donor's browser. Omise's hosted page always; for
/// Mobile Banking, live mode may also hand back a bank-app deep link
/// (e.g. `scbeasy://...`), which is fine, but never a web or script URL.
pub fn safe_redirect(uri: &str, method: Method) -> bool {
    if uri.starts_with("https://pay.omise.co/") {
        return true;
    }
    if !matches!(method, Method::MobileBanking(_)) {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once("://") else { return false };
    let scheme = scheme.to_ascii_lowercase();
    !rest.is_empty()
        && (2..=40).contains(&scheme.len())
        && scheme.starts_with(|c: char| c.is_ascii_lowercase())
        && scheme.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-' | '.'))
        && !matches!(scheme.as_str(), "http" | "https" | "javascript" | "data" | "file" | "blob" | "vbscript" | "ftp" | "ws" | "wss")
        && !uri.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub struct NewCharge {
    pub id: String,
    /// QR image (PromptPay / TrueMoney QR), fetched server-side only.
    pub qr_uri: Option<String>,
    /// Hosted page to redirect to (TrueMoney app flow).
    pub authorize_uri: Option<String>,
    pub expires_at_ms: i64,
}

fn headers(secret_key: &str, form: bool) -> Result<Headers> {
    let h = Headers::new();
    // Basic auth: secret key as username, empty password.
    let token = base64_encode(format!("{secret_key}:").as_bytes());
    h.set("Authorization", &format!("Basic {token}"))?;
    h.set("Omise-Version", API_VERSION)?;
    if form {
        h.set("Content-Type", "application/x-www-form-urlencoded")?;
    }
    Ok(h)
}

pub async fn create_charge(
    secret_key: &str,
    method: Method,
    amount_baht: i64,
    donation_id: &str,
    return_uri: &str,
    description: &str,
    now_ms: i64,
) -> Result<NewCharge> {
    let expires_ms = now_ms + PAY_WINDOW_S * 1000;
    let mut form = form_urlencoded::Serializer::new(String::new());
    form.append_pair("amount", &(amount_baht * 100).to_string())
        .append_pair("currency", "thb")
        .append_pair("source[type]", method.source_type())
        .append_pair("return_uri", return_uri)
        .append_pair("description", description)
        .append_pair("expires_at", &iso8601(expires_ms / 1000))
        .append_pair("metadata[donation_id]", donation_id);

    let mut init = RequestInit::new();
    init.with_method(Method_::Post)
        .with_headers(headers(secret_key, true)?)
        .with_body(Some(form.finish().into()));
    let req = Request::new_with_init(&format!("{API}/charges"), &init)?;
    let mut resp = Fetch::Request(req).send().await?;
    let status = resp.status_code();
    let body: Value = resp.json().await?;
    if status != 200 || body["object"] != "charge" {
        // Log Omise's reason server-side only; never echo it to the donor.
        let msg = body["message"].as_str().unwrap_or("unknown");
        return Err(Error::RustError(format!("omise {status}: {msg}")));
    }
    let id = body["id"].as_str().unwrap_or_default().to_string();
    if !is_charge_id(&id) {
        return Err(Error::RustError("omise: unexpected charge id".into()));
    }
    let qr_uri = body["source"]["scannable_code"]["image"]["download_uri"]
        .as_str()
        .filter(|u| u.starts_with(&format!("{API}/charges/{id}/")))
        .map(str::to_string);
    let authorize_uri = match body["authorize_uri"].as_str() {
        Some(u) if safe_redirect(u, method) => Some(u.to_string()),
        Some(u) => {
            // Live mode may hand out a bank's own https link: log where it
            // points (scheme + host only) so it can be reviewed and allowed.
            let target = u.split_once("://").map(|(s, r)| format!("{s}://{}", r.split(['/', '?', '#']).next().unwrap_or(""))).unwrap_or_default();
            worker::console_error!("authorize_uri refused for {}: {target}", method.label());
            None
        }
        None => None,
    };
    if qr_uri.is_none() && authorize_uri.is_none() {
        return Err(Error::RustError("omise: no QR or authorize uri".into()));
    }
    Ok(NewCharge { id, qr_uri, authorize_uri, expires_at_ms: expires_ms })
}

/// The source of truth for every payment decision.
pub async fn get_charge(secret_key: &str, charge_id: &str) -> Result<Value> {
    if !is_charge_id(charge_id) {
        return Err(Error::RustError("bad charge id".into()));
    }
    let mut init = RequestInit::new();
    init.with_method(Method_::Get).with_headers(headers(secret_key, false)?);
    let req = Request::new_with_init(&format!("{API}/charges/{charge_id}"), &init)?;
    let mut resp = Fetch::Request(req).send().await?;
    let status = resp.status_code();
    let body: Value = resp.json().await?;
    if status != 200 || body["object"] != "charge" {
        return Err(Error::RustError(format!("omise get {status}")));
    }
    Ok(body)
}

/// Download the QR image (Omise redirects to a signed S3 URL).
pub async fn fetch_qr(uri: &str) -> Result<(Vec<u8>, String)> {
    if !uri.starts_with(&format!("{API}/charges/")) {
        return Err(Error::RustError("bad qr uri".into()));
    }
    let mut resp = Fetch::Url(Url::parse(uri)?).send().await?;
    let ct = resp.headers().get("Content-Type")?.unwrap_or_default();
    let ct = match ct.split(';').next().unwrap_or("").trim() {
        "image/svg+xml" => "image/svg+xml",
        "image/png" => "image/png",
        _ => return Err(Error::RustError(format!("qr: unexpected type {ct}"))),
    };
    if resp.status_code() != 200 {
        return Err(Error::RustError(format!("qr {}", resp.status_code())));
    }
    Ok((resp.bytes().await?, ct.to_string()))
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Paid,
    Failed,
    Pending,
    /// Charge is not for this donation or the money doesn't match: ignore it.
    Reject,
}

/// Decide what a charge (as returned by Omise's API) means for one donation.
pub fn verdict(charge: &Value, donation_id: &str, stored_charge_id: &str, amount_baht: i64) -> Verdict {
    if charge["object"] != "charge"
        || charge["id"].as_str() != Some(stored_charge_id)
        || charge["metadata"]["donation_id"].as_str() != Some(donation_id)
    {
        return Verdict::Reject;
    }
    match charge["status"].as_str().unwrap_or_default() {
        "successful" => {
            let currency_ok = charge["currency"].as_str().is_some_and(|c| c.eq_ignore_ascii_case("thb"));
            let amount_ok = charge["amount"].as_i64() == Some(amount_baht * 100);
            if charge["paid"].as_bool() == Some(true) && currency_ok && amount_ok {
                Verdict::Paid
            } else {
                Verdict::Reject
            }
        }
        "failed" | "expired" | "reversed" => Verdict::Failed,
        _ => Verdict::Pending,
    }
}

pub fn is_charge_id(id: &str) -> bool {
    let rest = id.strip_prefix("chrg_").map(|r| r.strip_prefix("test_").unwrap_or(r));
    matches!(rest, Some(r) if (8..=64).contains(&r.len())
        && r.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

// worker::Method collides with our Method enum.
use worker::Method as Method_;

fn iso8601(unix_s: i64) -> String {
    // Civil-from-days (Howard Hinnant), UTC.
    let days = unix_s.div_euclid(86_400);
    let secs = unix_s.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs % 3600 / 60, secs % 60)
}

fn base64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DID: &str = "0123456789abcdef0123456789abcdef";
    const CID: &str = "chrg_test_000example000charge0";

    fn charge(status: &str, paid: bool, amount: i64, currency: &str, did: &str) -> Value {
        json!({ "object": "charge", "id": CID, "status": status, "paid": paid,
                "amount": amount, "currency": currency, "metadata": { "donation_id": did } })
    }

    #[test]
    fn paid_only_when_everything_matches() {
        assert_eq!(verdict(&charge("successful", true, 10000, "THB", DID), DID, CID, 100), Verdict::Paid);
        assert_eq!(verdict(&charge("successful", true, 10000, "thb", DID), DID, CID, 100), Verdict::Paid);
    }

    #[test]
    fn rejects_mismatches() {
        assert_eq!(verdict(&charge("successful", true, 9900, "THB", DID), DID, CID, 100), Verdict::Reject);
        assert_eq!(verdict(&charge("successful", true, 10000, "USD", DID), DID, CID, 100), Verdict::Reject);
        assert_eq!(verdict(&charge("successful", false, 10000, "THB", DID), DID, CID, 100), Verdict::Reject);
        let other = "ffffffffffffffffffffffffffffffff";
        assert_eq!(verdict(&charge("successful", true, 10000, "THB", other), DID, CID, 100), Verdict::Reject);
        assert_eq!(verdict(&charge("successful", true, 10000, "THB", DID), DID, "chrg_test_other0000", 100), Verdict::Reject);
        assert_eq!(verdict(&json!({ "object": "error" }), DID, CID, 100), Verdict::Reject);
    }

    #[test]
    fn pending_and_failed() {
        assert_eq!(verdict(&charge("pending", false, 10000, "THB", DID), DID, CID, 100), Verdict::Pending);
        assert_eq!(verdict(&charge("failed", false, 10000, "THB", DID), DID, CID, 100), Verdict::Failed);
        assert_eq!(verdict(&charge("expired", false, 10000, "THB", DID), DID, CID, 100), Verdict::Failed);
    }

    #[test]
    fn charge_ids() {
        assert!(is_charge_id(CID));
        assert!(is_charge_id("chrg_5x9k2l0abcdefgh"));
        assert!(!is_charge_id("chrg_test_../../account"));
        assert!(!is_charge_id("src_test_abcdefgh123"));
        assert!(!is_charge_id("chrg_test_"));
    }

    #[test]
    fn methods() {
        assert_eq!(Method::parse("promptpay", "", false), Ok(Method::PromptPay));
        assert_eq!(Method::parse("anything", "", true), Ok(Method::PromptPay));
        assert_eq!(Method::parse("truemoney", "", true), Ok(Method::TrueMoneyApp));
        assert_eq!(Method::parse("mobile_banking", "scb", true), Ok(Method::MobileBanking(Bank::Scb)));
        assert_eq!(Method::parse("mobile_banking", "scb", true).unwrap().source_type(), "mobile_banking_scb");
        assert!(Method::parse("mobile_banking", "scb", false).is_err());
        assert!(Method::parse("mobile_banking", "evil", true).is_err());
    }

    #[test]
    fn redirects() {
        let mb = Method::MobileBanking(Bank::Kbank);
        assert!(safe_redirect("https://pay.omise.co/payments/x/authorize", Method::TrueMoneyApp));
        assert!(safe_redirect("https://pay.omise.co/payments/x/authorize", mb));
        assert!(safe_redirect("scbeasy://payments/x?y=1", mb));
        assert!(!safe_redirect("scbeasy://payments/x", Method::TrueMoneyApp));
        assert!(!safe_redirect("https://evil.example/", mb));
        assert!(!safe_redirect("http://pay.omise.co/x", mb));
        assert!(!safe_redirect("javascript://%0aalert(1)", mb));
        assert!(!safe_redirect("JavaScript://x", mb));
        assert!(!safe_redirect("data://x", mb));
        assert!(!safe_redirect("kplus://", mb));
        assert!(!safe_redirect("kplus://a b", mb));
    }

    #[test]
    fn helpers() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(1_796_637_713), "2026-12-07T10:01:53Z");
        assert_eq!(base64_encode(b"skey_test_x:"), "c2tleV90ZXN0X3g6");
        assert_eq!(base64_encode(b"ab"), "YWI=");
    }
}
