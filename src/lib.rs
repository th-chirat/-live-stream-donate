//! Stream donation Worker (Rust / workers-rs).
//!
//! Flow: donor fills the form -> POST /api/donate (Turnstile + validation,
//! voice clip to KV, pending row in D1, Omise charge created) -> donor scans
//! the PromptPay / TrueMoney QR (or is sent to the TrueMoney app) -> Omise
//! calls POST /webhook/omise, and the donor's page polls /status -> either way
//! the Worker re-reads the charge from Omise's API with the secret key, and
//! only a matching, successful charge marks the row paid -> alert pushed
//! through the OverlayHub Durable Object to the OBS browser source.

use serde::Deserialize;
use serde_json::json;
use worker::*;

mod assets;
mod hub;
mod omise;
mod tts;
mod util;

pub use hub::OverlayHub;
use omise::Verdict;
use util::*;

const MAX_FORM_BYTES: usize = 1_200_000;
const MAX_WEBHOOK_BYTES: usize = 64 * 1024;
/// Minimum gap between two Omise look-ups for the same donation.
const CHECK_INTERVAL_MS: i64 = 3_000;
/// Give up on a charge Omise still calls "pending" this long after it expired.
const PENDING_GRACE_MS: i64 = 60 * 60 * 1000;
const ANONYMOUS: &str = "ผู้ไม่ประสงค์ออกนาม";
const TEST_NAME: &str = "ทดสอบระบบ";
const TEST_AMOUNT: i64 = 100;
const TEST_MESSAGE: &str = "นี่คือข้อความทดสอบ ถ้าเห็นอันนี้แปลว่า OBS ต่อสำเร็จแล้ว 🎉";

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    // WebSocket upgrades are passed straight through from the Durable Object.
    if req.path() == "/ws" {
        return match overlay_socket(req, &env).await {
            Ok(r) => Ok(r),
            Err(e) => {
                console_error!("ws: {e}");
                Ok(harden(Response::error("error", 500)?, None))
            }
        };
    }
    match route(req, &env).await {
        Ok(r) => Ok(r),
        Err(e) => {
            console_error!("unhandled: {e}");
            Ok(harden(json_error(500, "เกิดข้อผิดพลาด กรุณาลองใหม่อีกครั้ง")?, None))
        }
    }
}

async fn route(req: Request, env: &Env) -> Result<Response> {
    let method = req.method();
    let path = req.path();

    if let Some(resp) = assets::serve(&method, &path, env)? {
        return Ok(resp);
    }

    let resp = match (method, path.as_str()) {
        (Method::Get, "/api/config") => config(env)?,
        (Method::Post, "/api/donate") => donate(req, env).await?,
        (Method::Post, "/webhook/omise") => omise_webhook(req, env).await?,
        (Method::Get, p) if p.starts_with("/api/donation/") => {
            let rest = p.trim_start_matches("/api/donation/");
            match rest.split_once('/') {
                Some((id, "status")) if is_valid_id(id) => donation_status(env, id).await?,
                Some((id, "qr")) if is_valid_id(id) => donation_qr(env, id).await?,
                _ => json_error(404, "not found")?,
            }
        }
        (Method::Get, p) if p.starts_with("/api/voice/") => voice(req, env).await?,
        (Method::Get, p) if p.starts_with("/api/tts/") => tts_audio(req, env).await?,
        (Method::Get, "/api/admin/donations") => admin_list(req, env).await?,
        (Method::Post, "/api/admin/replay") => admin_replay(req, env).await?,
        (Method::Post, "/api/admin/skip") => admin_broadcast(req, env, json!({ "type": "skip" })).await?,
        (Method::Post, "/api/admin/test") => {
            let test = json!({
                "type": "donation", "id": "test", "name": TEST_NAME, "amount": TEST_AMOUNT,
                "message": TEST_MESSAGE, "voice": false
            });
            admin_broadcast(req, env, test).await?
        }
        _ => json_error(404, "not found")?,
    };
    Ok(harden(resp, None))
}

// ---------------------------------------------------------------- public API

fn config(env: &Env) -> Result<Response> {
    let presets: Vec<i64> = var_str(env, "PRESETS", "20,50,100,300,500")
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    let mut resp = Response::from_json(&json!({
        "streamer_name": var_str(env, "STREAMER_NAME", "Streamer"),
        "tagline": var_str(env, "STREAMER_TAGLINE", ""),
        "min_amount": min_amount(env),
        "max_amount": var_num(env, "MAX_AMOUNT", 20000),
        "presets": presets,
        "max_voice_seconds": var_num(env, "MAX_VOICE_SECONDS", 5),
        "max_voice_bytes": var_num(env, "MAX_VOICE_BYTES", 150_000),
        "turnstile_site_key": var_str(env, "TURNSTILE_SITE_KEY", ""),
    }))?;
    resp.headers_mut().set("Cache-Control", "public, max-age=60")?;
    Ok(resp)
}

async fn donate(mut req: Request, env: &Env) -> Result<Response> {
    let public_url = var_str(env, "PUBLIC_URL", "");

    // CSRF: only our own page may post here.
    let origin = req.headers().get("Origin")?.unwrap_or_default();
    if public_url.is_empty() || origin != public_url {
        return json_error(403, "คำขอไม่ถูกต้อง");
    }
    // Size limit before buffering the body.
    let len: usize = match req.headers().get("Content-Length")?.and_then(|v| v.parse().ok()) {
        Some(n) => n,
        None => return json_error(411, "คำขอไม่ถูกต้อง"),
    };
    if len > MAX_FORM_BYTES {
        return json_error(413, "ไฟล์เสียงใหญ่เกินไป");
    }

    let form = match req.form_data().await {
        Ok(f) => f,
        Err(_) => return json_error(400, "ข้อมูลไม่ถูกต้อง"),
    };
    let field = |k: &str| form.get_field(k).unwrap_or_default();

    let min = min_amount(env);
    let max = var_num(env, "MAX_AMOUNT", 20000);
    let amount: i64 = match field("amount").trim().parse() {
        Ok(a) if a >= min && a <= max => a,
        _ => return json_error(400, &format!("จำนวนเงินต้องอยู่ระหว่าง ฿{min} - ฿{max}")),
    };
    let mut name = clean_text(&field("name"), 32);
    if name.is_empty() {
        name = ANONYMOUS.to_string();
    }
    let message = clean_text(&field("message"), 200);
    let has_voice_file = matches!(form.get("voice"), Some(FormEntry::File(f)) if f.size() > 0);
    if has_voice_file && !message.is_empty() {
        return json_error(400, "เลือกได้อย่างเดียว: ข้อความหรือข้อความเสียง");
    }
    let method = omise::Method::parse(&field("method"), field("mobile") == "1");

    // Bot protection (verified server-side; the widget alone proves nothing).
    let ip = req.headers().get("CF-Connecting-IP")?;
    if !turnstile_ok(env, &field("cf-turnstile-response"), ip.as_deref()).await? {
        return json_error(403, "ยืนยันตัวตนไม่สำเร็จ กรุณาลองใหม่");
    }

    // Optional voice clip: bounded size, verified by magic bytes.
    let max_voice = var_num(env, "MAX_VOICE_BYTES", 150_000) as usize;
    let mut voice: Option<(Vec<u8>, &'static str)> = None;
    if let Some(FormEntry::File(file)) = form.get("voice") {
        if file.size() > 0 {
            if file.size() > max_voice {
                return json_error(413, "ไฟล์เสียงใหญ่เกินไป");
            }
            let bytes = file.bytes().await?;
            match sniff_audio(&bytes) {
                Some(ct) => voice = Some((bytes, ct)),
                None => return json_error(400, "รูปแบบไฟล์เสียงไม่รองรับ"),
            }
        }
    }

    let id = random_id();
    let now = now_ms();
    let db = env.d1("DB")?;

    // The content type is re-sniffed from the bytes when the clip is served.
    if let Some((bytes, _)) = voice.as_ref() {
        env.kv("VOICE")?
            .put_bytes(&voice_key(&id), bytes)?
            .expiration_ttl(voice_ttl_secs(env))
            .execute()
            .await?;
    }

    db.prepare(
        "INSERT INTO donations (id, name, message, amount, has_voice, status, method, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7)",
    )
    .bind(&[
        id.clone().into(),
        name.into(),
        message.into(),
        (amount as f64).into(),
        (if voice.is_some() { 1.0 } else { 0.0 }).into(),
        method.label().into(),
        (now as f64).into(),
    ])?
    .run()
    .await?;

    let streamer = var_str(env, "STREAMER_NAME", "Streamer");
    let description = format!("สนับสนุน {streamer}");
    let return_uri = format!("{public_url}/thanks?d={id}");
    let key = secret(env, "OMISE_SECRET_KEY")?;
    let charge = match omise::create_charge(&key, method, amount, &id, &return_uri, &description, now).await {
        Ok(c) => c,
        Err(e) => {
            console_error!("create charge: {e}");
            discard_pending(env, &id).await;
            return json_error(502, "ระบบชำระเงินขัดข้อง กรุณาลองใหม่อีกครั้ง");
        }
    };

    db.prepare("UPDATE donations SET charge_id = ?1, qr_uri = ?2, expires_at = ?3 WHERE id = ?4")
        .bind(&[
            charge.id.into(),
            charge.qr_uri.clone().map(Into::into).unwrap_or(worker::wasm_bindgen::JsValue::NULL),
            (charge.expires_at_ms as f64).into(),
            id.clone().into(),
        ])?
        .run()
        .await?;

    // QR flows stay on our page; the TrueMoney app flow goes to Omise's page.
    let body = match (charge.qr_uri.is_some(), charge.authorize_uri) {
        (true, _) | (false, None) => json!({
            "id": id, "kind": "qr", "method": method.label(),
            "amount": amount, "expires_at": charge.expires_at_ms,
        }),
        (false, Some(url)) => json!({ "id": id, "kind": "redirect", "url": url }),
    };
    json_response(200, &body)
}

async fn turnstile_ok(env: &Env, token: &str, ip: Option<&str>) -> Result<bool> {
    if token.is_empty() || token.len() > 2048 {
        return Ok(false);
    }
    let secret_key = secret(env, "TURNSTILE_SECRET")?;
    let mut form = form_urlencoded::Serializer::new(String::new());
    form.append_pair("secret", &secret_key).append_pair("response", token);
    if let Some(ip) = ip {
        form.append_pair("remoteip", ip);
    }
    let headers = Headers::new();
    headers.set("Content-Type", "application/x-www-form-urlencoded")?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(form.finish().into()));
    let req = Request::new_with_init("https://challenges.cloudflare.com/turnstile/v0/siteverify", &init)?;
    let mut resp = Fetch::Request(req).send().await?;
    let v: serde_json::Value = resp.json().await?;
    Ok(v["success"].as_bool() == Some(true))
}

// ------------------------------------------------- payment confirmation (Omise)

#[derive(Deserialize)]
struct PaidRow {
    id: String,
    name: String,
    message: String,
    amount: i64,
    has_voice: i64,
}

#[derive(Deserialize)]
struct PendingRow {
    id: String,
    amount: i64,
    charge_id: Option<String>,
    expires_at: Option<i64>,
}

/// Ask Omise about one pending donation and act on the answer. Every path that
/// can mark a donation paid (webhook, donor polling, cron) goes through here.
async fn settle(env: &Env, row: &PendingRow) -> Result<&'static str> {
    let Some(charge_id) = row.charge_id.as_deref() else { return Ok("pending") };
    let key = secret(env, "OMISE_SECRET_KEY")?;
    let charge = omise::get_charge(&key, charge_id).await?;
    match omise::verdict(&charge, &row.id, charge_id, row.amount) {
        Verdict::Paid => {
            // Atomic + idempotent: only one caller can flip it to paid, so a
            // webhook racing the donor's poll still alerts exactly once.
            // 'expired' is included on purpose: a genuine payment that lands
            // after our timer (e.g. the TrueMoney app link outlives it) must
            // still reach the screen rather than take money silently.
            let rows = env
                .d1("DB")?
                .prepare(
                    "UPDATE donations SET status = 'paid', paid_at = ?1
                     WHERE id = ?2 AND status IN ('pending', 'expired') AND charge_id = ?3
                     RETURNING id, name, message, amount, has_voice",
                )
                .bind(&[(now_ms() as f64).into(), row.id.clone().into(), charge_id.into()])?
                .all()
                .await?
                .results::<PaidRow>()?;
            if let Some(paid) = rows.first() {
                if let Err(e) = broadcast(env, &alert_json(paid)).await {
                    // Payment is recorded; the streamer can replay from /admin.
                    console_error!("broadcast failed: {e}");
                }
                if paid.has_voice == 1 {
                    if let Err(e) = expire_voice_soon(env, &paid.id).await {
                        console_error!("voice ttl {}: {e}", paid.id);
                    }
                }
            }
            Ok("paid")
        }
        Verdict::Failed => {
            discard_pending(env, &row.id).await;
            Ok("expired")
        }
        Verdict::Pending => Ok("pending"),
        Verdict::Reject => {
            console_error!("charge {charge_id} does not match donation {}", row.id);
            Ok("pending")
        }
    }
}

async fn load_pending(env: &Env, sql: &str, arg: &str) -> Result<Option<PendingRow>> {
    env.d1("DB")?.prepare(sql).bind(&[arg.into()])?.first::<PendingRow>(None).await
}

/// Omise webhook. The body is only a hint ("look at charge X"); we never trust
/// its contents and re-read the charge from Omise with our secret key.
async fn omise_webhook(mut req: Request, env: &Env) -> Result<Response> {
    let body = req.bytes().await?;
    if body.len() > MAX_WEBHOOK_BYTES {
        return json_error(413, "too large");
    }
    let event: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return json_error(400, "bad json"),
    };
    let charge_id = event["data"]["id"].as_str().unwrap_or_default();
    if event["data"]["object"] != "charge" || !omise::is_charge_id(charge_id) {
        return json_response(200, &json!({ "ignored": true }));
    }
    let row = load_pending(
        env,
        "SELECT id, amount, charge_id, expires_at FROM donations
         WHERE charge_id = ?1 AND status IN ('pending', 'expired')",
        charge_id,
    )
    .await?;
    if let Some(row) = row {
        // An Omise outage returns 500 so Omise retries the webhook later.
        settle(env, &row).await?;
    }
    json_response(200, &json!({ "received": true }))
}

/// Polled by the donor's page. Also confirms the payment itself, so alerts
/// still arrive if a webhook is slow or lost.
async fn donation_status(env: &Env, id: &str) -> Result<Response> {
    let db = env.d1("DB")?;
    let now = now_ms();
    // Claim a check slot: at most one Omise call per donation every few seconds.
    let claimed = db
        .prepare(
            "UPDATE donations SET checked_at = ?1
             WHERE id = ?2 AND status = 'pending' AND charge_id IS NOT NULL
               AND (checked_at IS NULL OR checked_at < ?3)
             RETURNING id, amount, charge_id, expires_at",
        )
        .bind(&[(now as f64).into(), id.into(), ((now - CHECK_INTERVAL_MS) as f64).into()])?
        .first::<PendingRow>(None)
        .await?;
    if let Some(row) = claimed {
        if let Err(e) = settle(env, &row).await {
            console_error!("status check: {e}");
        }
    }
    let status = db
        .prepare("SELECT status FROM donations WHERE id = ?1")
        .bind(&[id.into()])?
        .first::<String>(Some("status"))
        .await?;
    match status {
        Some(s) => json_response(200, &json!({ "status": s })),
        None => json_error(404, "not found"),
    }
}

/// The QR is fetched by the Worker so the page never loads third-party images,
/// and only while the donation is still waiting for payment.
async fn donation_qr(env: &Env, id: &str) -> Result<Response> {
    let uri = env
        .d1("DB")?
        .prepare("SELECT qr_uri FROM donations WHERE id = ?1 AND status = 'pending'")
        .bind(&[id.into()])?
        .first::<Option<String>>(Some("qr_uri"))
        .await?
        .flatten();
    let Some(uri) = uri else { return json_error(404, "not found") };
    match omise::fetch_qr(&uri).await {
        Ok((bytes, ct)) => {
            let mut r = Response::from_bytes(bytes)?;
            r.headers_mut().set("Content-Type", &ct)?;
            r.headers_mut().set("Cache-Control", "private, max-age=900")?;
            // It's an SVG: route() adds CSP `default-src 'none'`, so scripts in it
            // can't run even if someone opens the URL directly.
            Ok(r)
        }
        Err(e) => {
            console_error!("qr: {e}");
            json_error(502, "โหลด QR ไม่สำเร็จ")
        }
    }
}

fn alert_json(row: &PaidRow) -> serde_json::Value {
    json!({
        "type": "donation",
        "id": row.id,
        "name": row.name,
        "amount": row.amount,
        "message": row.message,
        "voice": row.has_voice == 1,
    })
}

// --------------------------------------------------------------- overlay side

async fn overlay_socket(req: Request, env: &Env) -> Result<Response> {
    let key = query_param(&req, "key").unwrap_or_default();
    if !secret_eq(&key, &secret(env, "OVERLAY_KEY")?) {
        return Response::error("unauthorized", 401);
    }
    let upgrade = req.headers().get("Upgrade")?.unwrap_or_default();
    if !upgrade.eq_ignore_ascii_case("websocket") {
        return Response::error("expected websocket", 426);
    }
    hub_stub(env)?.fetch_with_request(req).await
}

/// Voice clips are private: overlay key (query, for <audio>) or admin bearer.
async fn voice(req: Request, env: &Env) -> Result<Response> {
    let id = req.path().trim_start_matches("/api/voice/").to_string();
    if !is_valid_id(&id) {
        return json_error(404, "not found");
    }
    let overlay_ok = query_param(&req, "key")
        .map(|k| secret_eq(&k, &secret(env, "OVERLAY_KEY").unwrap_or_default()))
        .unwrap_or(false);
    let admin_ok = bearer(&req)
        .map(|k| secret_eq(&k, &secret(env, "ADMIN_KEY").unwrap_or_default()))
        .unwrap_or(false);
    if !overlay_ok && !admin_ok {
        return json_error(401, "unauthorized");
    }
    let paid = env
        .d1("DB")?
        .prepare("SELECT 1 AS ok FROM donations WHERE id = ?1 AND status = 'paid' AND has_voice = 1")
        .bind(&[id.clone().into()])?
        .first::<serde_json::Value>(None)
        .await?;
    if paid.is_none() {
        return json_error(404, "not found");
    }
    let Some(bytes) = env.kv("VOICE")?.get(&voice_key(&id)).bytes().await? else {
        return json_error(404, "not found");
    };
    let ct = sniff_audio(&bytes).unwrap_or("application/octet-stream");
    let mut resp = Response::from_bytes(bytes)?;
    resp.headers_mut().set("Content-Type", &ct)?;
    resp.headers_mut().set("Cache-Control", "private, no-store")?;
    Ok(resp)
}

#[derive(Deserialize)]
struct TtsRow {
    name: String,
    message: String,
    amount: i64,
    has_voice: i64,
}

/// Spoken alert as MP3 (Google TTS), for OBS. Overlay key required; only paid
/// donations (or the admin test alert); generated once per voice, then served from KV.
async fn tts_audio(req: Request, env: &Env) -> Result<Response> {
    let id = req.path().trim_start_matches("/api/tts/").to_string();
    if id != "test" && !is_valid_id(&id) {
        return json_error(404, "not found");
    }
    let key = query_param(&req, "key").unwrap_or_default();
    if !secret_eq(&key, &secret(env, "OVERLAY_KEY")?) {
        return json_error(401, "unauthorized");
    }
    let voice = query_param(&req, "voice")
        .filter(|v| tts::valid_voice(v))
        .unwrap_or_else(|| var_str(env, "TTS_VOICE", tts::DEFAULT_VOICE));
    if !tts::valid_voice(&voice) {
        return json_error(400, "bad voice");
    }
    // Not configured -> 503 and the overlay falls back to the computer's voice.
    let api_key = env.secret("GOOGLE_TTS_KEY").map(|s| s.to_string()).unwrap_or_default();
    if api_key.is_empty() {
        return json_error(503, "tts not configured");
    }

    let kv = env.kv("VOICE")?;
    let ck = tts::cache_key(&id, &voice);
    let cached = kv.get(&ck).bytes().await?;
    let bytes = match cached {
        Some(b) => b,
        None => {
            let text = if id == "test" {
                tts::alert_text(TEST_NAME, TEST_AMOUNT, TEST_MESSAGE, true)
            } else {
                let row = env
                    .d1("DB")?
                    .prepare("SELECT name, message, amount, has_voice FROM donations WHERE id = ?1 AND status = 'paid'")
                    .bind(&[id.clone().into()])?
                    .first::<TtsRow>(None)
                    .await?;
                let Some(r) = row else {
                    return json_error(404, "not found");
                };
                tts::alert_text(&r.name, r.amount, &r.message, r.has_voice != 1)
            };
            match tts::synthesize(&api_key, &voice, &text).await {
                Ok(b) => {
                    // Contains the donor's name/message: expires like voice clips.
                    kv.put_bytes(&ck, &b)?.expiration_ttl(retention_secs(env)).execute().await?;
                    b
                }
                Err(e) => {
                    console_error!("tts {id}: {e}");
                    return json_error(502, "tts failed");
                }
            }
        }
    };
    let mut resp = Response::from_bytes(bytes)?;
    resp.headers_mut().set("Content-Type", "audio/mpeg")?;
    resp.headers_mut().set("Cache-Control", "private, no-store")?;
    Ok(resp)
}

// ---------------------------------------------------------------------- admin

fn is_admin(req: &Request, env: &Env) -> Result<bool> {
    Ok(bearer(req).map(|k| secret_eq(&k, &secret(env, "ADMIN_KEY").unwrap_or_default())).unwrap_or(false))
}

async fn admin_list(req: Request, env: &Env) -> Result<Response> {
    if !is_admin(&req, env)? {
        return json_error(401, "unauthorized");
    }
    let rows = env
        .d1("DB")?
        .prepare(
            "SELECT id, name, message, amount, has_voice, paid_at FROM donations
             WHERE status = 'paid' ORDER BY paid_at DESC LIMIT 100",
        )
        .all()
        .await?
        .results::<serde_json::Value>()?;
    json_response(200, &json!({ "donations": rows }))
}

#[derive(Deserialize)]
struct ReplayBody {
    id: String,
}

async fn admin_replay(mut req: Request, env: &Env) -> Result<Response> {
    if !is_admin(&req, env)? {
        return json_error(401, "unauthorized");
    }
    let body: ReplayBody = match req.json().await {
        Ok(b) => b,
        Err(_) => return json_error(400, "bad request"),
    };
    if !is_valid_id(&body.id) {
        return json_error(400, "bad id");
    }
    let row = env
        .d1("DB")?
        .prepare("SELECT id, name, message, amount, has_voice FROM donations WHERE id = ?1 AND status = 'paid'")
        .bind(&[body.id.into()])?
        .first::<PaidRow>(None)
        .await?;
    match row {
        Some(r) => {
            broadcast(env, &alert_json(&r)).await?;
            json_response(200, &json!({ "ok": true }))
        }
        None => json_error(404, "not found"),
    }
}

async fn admin_broadcast(req: Request, env: &Env, msg: serde_json::Value) -> Result<Response> {
    if !is_admin(&req, env)? {
        return json_error(401, "unauthorized");
    }
    let delivered = broadcast(env, &msg).await?;
    json_response(200, &json!({ "ok": true, "overlays": delivered }))
}

// -------------------------------------------------------------------- helpers

/// Omise rejects PromptPay / TrueMoney charges under ฿20, so never go lower.
fn min_amount(env: &Env) -> i64 {
    var_num(env, "MIN_AMOUNT", 20).max(omise::MIN_BAHT)
}

/// How long cached spoken-alert MP3s are kept, in seconds (KV expiration_ttl).
fn retention_secs(env: &Env) -> u64 {
    (var_num(env, "TTS_RETENTION_DAYS", 7).max(1) * 24 * 60 * 60) as u64
}

/// How long a voice clip is kept after payment, in seconds. One alert with a
/// 5 s clip takes ~10-15 s on screen, so even a queue of ~20 alerts after a
/// burst of donations has finished within 10 minutes. KV's minimum TTL is 60 s.
fn voice_keep_secs(env: &Env) -> u64 {
    (var_num(env, "VOICE_KEEP_MINUTES", 10).max(1) * 60) as u64
}

/// Initial TTL when the clip is uploaded (before payment): the payment window
/// plus the pending grace period, then the post-payment keep time.
fn voice_ttl_secs(env: &Env) -> u64 {
    (omise::PAY_WINDOW_S + PENDING_GRACE_MS / 1000) as u64 + voice_keep_secs(env)
}

/// Once paid, rewrite the clip with a short TTL so it disappears a few minutes
/// after it has played on stream (privacy: no voice archive).
async fn expire_voice_soon(env: &Env, id: &str) -> Result<()> {
    let kv = env.kv("VOICE")?;
    let key = voice_key(id);
    if let Some(bytes) = kv.get(&key).bytes().await? {
        kv.put_bytes(&key, &bytes)?.expiration_ttl(voice_keep_secs(env)).execute().await?;
    }
    Ok(())
}

fn voice_key(id: &str) -> String {
    format!("voice/{id}")
}

fn hub_stub(env: &Env) -> Result<Stub> {
    env.durable_object("OVERLAY")?.id_from_name("main")?.get_stub()
}

async fn broadcast(env: &Env, msg: &serde_json::Value) -> Result<u64> {
    let headers = Headers::new();
    headers.set("Content-Type", "application/json")?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(msg.to_string().into()));
    let req = Request::new_with_init("https://hub/broadcast", &init)?;
    let mut resp = hub_stub(env)?.fetch_with_request(req).await?;
    let v: serde_json::Value = resp.json().await?;
    Ok(v["delivered"].as_u64().unwrap_or(0))
}

/// Remove an unpaid donation and its voice clip (best effort).
async fn discard_pending(env: &Env, id: &str) {
    if let Ok(kv) = env.kv("VOICE") {
        let _ = kv.delete(&voice_key(id)).await;
    }
    if let Ok(db) = env.d1("DB") {
        if let Ok(stmt) = db
            .prepare("UPDATE donations SET status = 'expired', has_voice = 0 WHERE id = ?1 AND status = 'pending'")
            .bind(&[id.into()])
        {
            let _ = stmt.run().await;
        }
    }
}

// ------------------------------------------------------------- scheduled job

#[derive(Deserialize)]
struct IdRow {
    id: String,
}

#[event(scheduled)]
async fn scheduled(_ev: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    if let Err(e) = cleanup(&env).await {
        console_error!("cleanup: {e}");
    }
}

async fn cleanup(env: &Env) -> Result<()> {
    let db = env.d1("DB")?;
    let now = now_ms();

    // 1. Payments past their QR expiry: ask Omise one last time (catches a
    //    lost webhook where the donor also closed the page), then give up.
    let stale = db
        .prepare(
            "SELECT id, amount, charge_id, expires_at FROM donations
             WHERE status = 'pending' AND COALESCE(expires_at, created_at + ?2) < ?1 LIMIT 200",
        )
        .bind(&[(now as f64).into(), (omise::PAY_WINDOW_S as f64 * 1000.0).into()])?
        .all()
        .await?
        .results::<PendingRow>()?;
    for r in &stale {
        let outcome = match settle(env, r).await {
            Ok(s) => s,
            Err(e) => {
                console_error!("cleanup settle {}: {e}", r.id);
                "pending"
            }
        };
        let deadline = r.expires_at.unwrap_or(0) + PENDING_GRACE_MS;
        if outcome == "pending" && (r.charge_id.is_none() || now > deadline) {
            discard_pending(env, &r.id).await;
        }
    }

    // 2. Voice clips expire in KV a few minutes after payment (expire_voice_soon);
    //    here we just clear the flag so /admin shows the clip is gone.
    let cutoff = now - voice_keep_secs(env) as i64 * 1000;
    let old = db
        .prepare("SELECT id FROM donations WHERE status = 'paid' AND has_voice = 1 AND paid_at < ?1 LIMIT 500")
        .bind(&[(cutoff as f64).into()])?
        .all()
        .await?
        .results::<IdRow>()?;
    for r in &old {
        db.prepare("UPDATE donations SET has_voice = 0 WHERE id = ?1")
            .bind(&[r.id.clone().into()])?
            .run()
            .await?;
    }

    // 3. Forget expired rows after 30 days.
    db.prepare("DELETE FROM donations WHERE status = 'expired' AND created_at < ?1")
        .bind(&[((now - 30 * 24 * 60 * 60 * 1000) as f64).into()])?
        .run()
        .await?;
    Ok(())
}
