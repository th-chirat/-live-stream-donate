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

    // Per-IP rate limits, before any work (or any guess at a key) is done.
    let limiter = match (&method, path.as_str()) {
        (Method::Post, "/api/donate") => Some("LIMIT_DONATE"),
        (Method::Post, "/webhook/omise") => Some("LIMIT_WEBHOOK"),
        (_, p) if p.starts_with("/api/admin/") || p == "/api/overlay/token" => Some("LIMIT_AUTH"),
        _ if req.headers().has("Authorization")? => Some("LIMIT_AUTH"),
        _ => None,
    };
    if let Some(binding) = limiter {
        if over_limit(env, binding, &req).await {
            return Ok(harden(json_error(429, "ส่งคำขอถี่เกินไป กรุณารอสักครู่แล้วลองใหม่")?, None));
        }
    }

    let resp = match (method, path.as_str()) {
        (Method::Get, "/api/config") => config(env).await?,
        (Method::Post, "/api/overlay/token") => overlay_token_issue(req, env).await?,
        (Method::Get, "/api/avatar") => avatar(env).await?,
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
        (Method::Get, "/api/admin/settings") => admin_get_settings(req, env).await?,
        (Method::Post, "/api/admin/settings") => admin_save_settings(req, env).await?,
        (Method::Put, "/api/admin/avatar") => admin_put_avatar(req, env).await?,
        (Method::Delete, "/api/admin/avatar") => admin_delete_avatar(req, env).await?,
        (Method::Post, "/api/admin/replay") => admin_replay(req, env).await?,
        (Method::Post, "/api/admin/recheck") => admin_recheck(req, env).await?,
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

async fn config(env: &Env) -> Result<Response> {
    let s = load_settings(env).await;
    // Quick-pick chips below the minimum would only produce an error.
    let mut presets: Vec<i64> = var_str(env, "PRESETS", "20,50,100,300,500")
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .filter(|p| *p >= s.min_amount && *p <= s.max_amount)
        .collect();
    if presets.is_empty() {
        presets.push(s.min_amount);
    }
    let mut resp = Response::from_json(&json!({
        "streamer_name": s.streamer_name,
        "avatar_url": s.avatar_url(),
        "tagline": var_str(env, "STREAMER_TAGLINE", ""),
        "min_amount": s.min_amount,
        "max_amount": s.max_amount,
        "presets": presets,
        "voice_enabled": s.voice_enabled,
        "max_voice_seconds": var_num(env, "MAX_VOICE_SECONDS", 5),
        "max_voice_bytes": var_num(env, "MAX_VOICE_BYTES", 150_000),
        "turnstile_site_key": var_str(env, "TURNSTILE_SITE_KEY", ""),
    }))?;
    // Short, so changes made in /admin show up on the donate page quickly.
    resp.headers_mut().set("Cache-Control", "public, max-age=15")?;
    Ok(resp)
}

async fn donate(mut req: Request, env: &Env) -> Result<Response> {
    let public_url = public_url(env);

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

    let settings = load_settings(env).await;
    let (min, max) = (settings.min_amount, settings.max_amount);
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
    if has_voice_file && !settings.voice_enabled {
        return json_error(400, "ตอนนี้สตรีมเมอร์ปิดรับข้อความเสียง กรุณาพิมพ์ข้อความแทน");
    }
    if has_voice_file && !message.is_empty() {
        return json_error(400, "เลือกได้อย่างเดียว: ข้อความหรือข้อความเสียง");
    }
    let method = match omise::Method::parse(&field("method"), &field("bank"), field("mobile") == "1") {
        Ok(m) => m,
        Err(msg) => return json_error(400, msg),
    };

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

    let description = format!("สนับสนุน {}", settings.streamer_name);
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

    // The donor only gets the QR / app link after this succeeds, so a failure
    // here can never leave money paid against a row we can't match. One retry
    // covers a transient D1 error; the webhook can also match by metadata.
    let save = || async {
        db.prepare("UPDATE donations SET charge_id = ?1, qr_uri = ?2, expires_at = ?3 WHERE id = ?4")
            .bind(&[
                charge.id.clone().into(),
                charge.qr_uri.clone().map(Into::into).unwrap_or(worker::wasm_bindgen::JsValue::NULL),
                (charge.expires_at_ms as f64).into(),
                id.clone().into(),
            ])?
            .run()
            .await
    };
    if let Err(e) = save().await {
        console_error!("save charge id (retrying): {e}");
        if let Err(e) = save().await {
            console_error!("save charge id: {e}");
            return json_error(502, "ระบบชำระเงินขัดข้อง กรุณาลองใหม่อีกครั้ง");
        }
    }

    // QR flows stay on our page; app flows (TrueMoney / bank) are redirected.
    let body = match (charge.qr_uri.is_some(), charge.authorize_uri) {
        (true, _) | (false, None) => json!({
            "id": id, "kind": "qr", "method": method.label(),
            "amount": amount, "expires_at": charge.expires_at_ms,
        }),
        (false, Some(url)) => json!({ "id": id, "kind": "redirect", "url": url, "method": method.label() }),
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
                let settings = load_settings(env).await;
                if let Err(e) = broadcast(env, &alert_json(paid, &settings)).await {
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

/// Omise webhook. The body is only a hint ("look at charge X"); we never trust
/// its contents and re-read the charge from Omise with our secret key. Only
/// `charge.complete` matters, and each donation is looked up at most once
/// every CHECK_INTERVAL_MS, so replaying a known charge id cannot be used to
/// hammer Omise's API (on top of the per-IP limit).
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
    if event["key"] != "charge.complete" || event["data"]["object"] != "charge" || !omise::is_charge_id(charge_id) {
        return json_response(200, &json!({ "ignored": true }));
    }

    let mut row = claim_check(env, "charge_id = ?2", charge_id).await?;
    if row.is_none() {
        // Checked a moment ago (or a flood of replays): wait one interval and
        // try once more, so a genuine event right after a poll isn't lost.
        if row_exists(env, "charge_id = ?1", charge_id).await? {
            Delay::from(std::time::Duration::from_millis(CHECK_INTERVAL_MS as u64 + 200)).await;
            row = claim_check(env, "charge_id = ?2", charge_id).await?;
        } else {
            // The charge id may not be saved yet: match by the donation id in
            // the charge's metadata, but only after Omise confirms it.
            return webhook_by_metadata(env, &event, charge_id).await;
        }
    }
    if let Some(row) = row {
        // An Omise outage returns 500 so Omise retries the webhook later.
        settle(env, &row).await?;
    }
    json_response(200, &json!({ "received": true }))
}

/// Take the right to ask Omise about one open donation (pending or expired),
/// at most once per CHECK_INTERVAL_MS. `cond` uses ?2 for `arg`.
async fn claim_check(env: &Env, cond: &str, arg: &str) -> Result<Option<PendingRow>> {
    let now = now_ms();
    env.d1("DB")?
        .prepare(format!(
            "UPDATE donations SET checked_at = ?1
             WHERE {cond} AND status IN ('pending', 'expired') AND charge_id IS NOT NULL
               AND (checked_at IS NULL OR checked_at < ?3)
             RETURNING id, amount, charge_id, expires_at"
        ))
        .bind(&[(now as f64).into(), arg.into(), ((now - CHECK_INTERVAL_MS) as f64).into()])?
        .first::<PendingRow>(None)
        .await
}

async fn row_exists(env: &Env, cond: &str, arg: &str) -> Result<bool> {
    Ok(env
        .d1("DB")?
        .prepare(format!("SELECT 1 AS ok FROM donations WHERE {cond} AND status IN ('pending', 'expired')"))
        .bind(&[arg.into()])?
        .first::<serde_json::Value>(None)
        .await?
        .is_some())
}

/// Webhook for a charge whose id we haven't stored yet (create_charge returned
/// but saving the id failed or hasn't happened). The donation id comes from the
/// untrusted body, so the charge is fetched from Omise and must name that
/// donation and amount before its id is attached.
async fn webhook_by_metadata(env: &Env, event: &serde_json::Value, charge_id: &str) -> Result<Response> {
    let ignored = json_response(200, &json!({ "ignored": true }));
    let donation_id = event["data"]["metadata"]["donation_id"].as_str().unwrap_or_default();
    if !is_valid_id(donation_id) {
        return ignored;
    }
    let now = now_ms();
    let db = env.d1("DB")?;
    let row = db
        .prepare(
            "UPDATE donations SET checked_at = ?1
             WHERE id = ?2 AND status = 'pending' AND charge_id IS NULL
               AND (checked_at IS NULL OR checked_at < ?3)
             RETURNING id, amount",
        )
        .bind(&[(now as f64).into(), donation_id.into(), ((now - CHECK_INTERVAL_MS) as f64).into()])?
        .first::<serde_json::Value>(None)
        .await?;
    let Some(row) = row else { return ignored };
    let amount = row["amount"].as_i64().unwrap_or(-1);
    let key = secret(env, "OMISE_SECRET_KEY")?;
    let charge = omise::get_charge(&key, charge_id).await?;
    if matches!(omise::verdict(&charge, donation_id, charge_id, amount), omise::Verdict::Reject) {
        return ignored;
    }
    db.prepare("UPDATE donations SET charge_id = ?1 WHERE id = ?2 AND charge_id IS NULL")
        .bind(&[charge_id.into(), donation_id.into()])?
        .run()
        .await?;
    let pending = PendingRow { id: donation_id.to_string(), amount, charge_id: Some(charge_id.to_string()), expires_at: None };
    settle(env, &pending).await?;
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

/// What the overlay shows. Banned words are hidden here, at display time, so
/// words added later also apply to replays; voice clips stay silent while the
/// streamer has voice messages switched off.
fn alert_json(row: &PaidRow, s: &Settings) -> serde_json::Value {
    json!({
        "type": "donation",
        "id": row.id,
        "name": s.shown(&row.name),
        "amount": row.amount,
        "message": s.shown(&row.message),
        "voice": row.has_voice == 1 && s.voice_enabled,
    })
}

// --------------------------------------------------------------- overlay side

/// The overlay trades OVERLAY_KEY (in a POST body, never a URL) for a token
/// that expires, and uses only the token in URLs.
async fn overlay_token_issue(mut req: Request, env: &Env) -> Result<Response> {
    #[derive(Deserialize)]
    struct Body {
        key: String,
    }
    let given = req.json::<Body>().await.map(|b| b.key).unwrap_or_default();
    if !secret_eq(&given, &secret(env, "OVERLAY_KEY")?) {
        return json_error(401, "unauthorized");
    }
    let exp = now_ms() + OVERLAY_TOKEN_TTL_MS;
    let mut resp = json_response(200, &json!({ "token": overlay_token(&given, exp), "expires_at": exp }))?;
    resp.headers_mut().set("Cache-Control", "no-store")?;
    Ok(resp)
}

fn overlay_ok(req: &Request, env: &Env) -> bool {
    let token = query_param(req, "t").unwrap_or_default();
    overlay_token_ok(&secret(env, "OVERLAY_KEY").unwrap_or_default(), &token, now_ms())
}

async fn overlay_socket(req: Request, env: &Env) -> Result<Response> {
    if !overlay_ok(&req, env) {
        return Response::error("unauthorized", 401);
    }
    let upgrade = req.headers().get("Upgrade")?.unwrap_or_default();
    if !upgrade.eq_ignore_ascii_case("websocket") {
        return Response::error("expected websocket", 426);
    }
    hub_stub(env)?.fetch_with_request(req).await
}

/// Voice clips are private: overlay token (query, for <audio>) or admin bearer.
async fn voice(req: Request, env: &Env) -> Result<Response> {
    let id = req.path().trim_start_matches("/api/voice/").to_string();
    if !is_valid_id(&id) {
        return json_error(404, "not found");
    }
    let overlay_ok = overlay_ok(&req, env);
    let admin_ok = bearer(&req)
        .map(|k| secret_eq(&k, &secret(env, "ADMIN_KEY").unwrap_or_default()))
        .unwrap_or(false);
    if !overlay_ok && !admin_ok {
        return json_error(401, "unauthorized");
    }
    if !admin_ok && !load_settings(env).await.voice_enabled {
        return json_error(404, "not found");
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
    if !overlay_ok(&req, env) {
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
        let s = load_settings(env).await;
        let mut name = s.spoken(&r.name);
        if name.trim().is_empty() {
            name = ANONYMOUS.to_string();
        }
        tts::alert_text(&name, r.amount, &s.spoken(&r.message), r.has_voice != 1)
    };

    let kv = env.kv("VOICE")?;
    let ck = tts::cache_key(&id, &voice, &text);
    let cached = kv.get(&ck).bytes().await?;
    let bytes = match cached {
        Some(b) => b,
        None => {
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

/// `?status=paid|pending|expired` (default paid), newest first, 50 per page;
/// `?before=<ms>` continues from the previous page's `next`.
async fn admin_list(req: Request, env: &Env) -> Result<Response> {
    if !is_admin(&req, env)? {
        return json_error(401, "unauthorized");
    }
    const PAGE: usize = 50;
    let status = match query_param(&req, "status").as_deref() {
        Some("pending") => "pending",
        Some("expired") => "expired",
        _ => "paid",
    };
    let before: f64 = query_param(&req, "before").and_then(|v| v.parse().ok()).unwrap_or(f64::MAX);
    let rows = env
        .d1("DB")?
        .prepare(format!(
            "SELECT id, name, message, amount, has_voice, status, method, created_at, paid_at,
                    COALESCE(paid_at, created_at) AS at
             FROM donations WHERE status = '{status}' AND COALESCE(paid_at, created_at) < ?1
             ORDER BY at DESC LIMIT {}",
            PAGE + 1
        ))
        .bind(&[before.into()])?
        .all()
        .await?
        .results::<serde_json::Value>()?;
    let more = rows.len() > PAGE;
    let rows: Vec<_> = rows.into_iter().take(PAGE).collect();
    let next = if more { rows.last().map(|r| r["at"].clone()) } else { None };
    json_response(200, &json!({ "donations": rows, "next": next }))
}

/// "The viewer says they paid but nothing showed up": ask Omise now about a
/// pending or expired donation (same once-per-interval limit as polling).
async fn admin_recheck(mut req: Request, env: &Env) -> Result<Response> {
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
    match claim_check(env, "id = ?2", &body.id).await? {
        Some(row) => {
            settle(env, &row).await?;
        }
        None if row_exists(env, "id = ?1", &body.id).await? => {
            return json_error(429, "เพิ่งตรวจไปเมื่อครู่ รออีก 3 วินาทีแล้วลองใหม่");
        }
        None => {}
    }
    let status = env
        .d1("DB")?
        .prepare("SELECT status FROM donations WHERE id = ?1")
        .bind(&[body.id.into()])?
        .first::<String>(Some("status"))
        .await?;
    match status {
        Some(s) => json_response(200, &json!({ "status": s })),
        None => json_error(404, "not found"),
    }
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
            broadcast(env, &alert_json(&r, &load_settings(env).await)).await?;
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


// ------------------------------------------------------------------ settings

const MAX_STREAMER_NAME: usize = 40;
const MAX_AVATAR_BYTES: usize = 200 * 1024;
const MAX_BANNED_WORDS: usize = 300;
const MAX_BANNED_CHARS: usize = 50;

/// Streamer-editable settings (D1 `settings` table) over wrangler.toml defaults.
struct Settings {
    streamer_name: String,
    min_amount: i64,
    max_amount: i64,
    /// `updated_at` of the stored avatar, used to bust caches; None = no avatar.
    avatar_ver: Option<i64>,
    /// Donors may record a voice clip (the streamer can switch this off).
    voice_enabled: bool,
    /// Banned words as the streamer typed them (shown in /admin).
    banned_words: Vec<String>,
    /// The same words folded for matching (see util::fold_word).
    banned_folded: Vec<String>,
}

impl Settings {
    fn avatar_url(&self) -> Option<String> {
        self.avatar_ver.map(|v| format!("/api/avatar?v={v}"))
    }

    /// For the screen: banned words become ***.
    fn shown(&self, text: &str) -> String {
        mask_banned(text, &self.banned_folded, "***")
    }

    /// For the read-out: banned words are skipped entirely.
    fn spoken(&self, text: &str) -> String {
        mask_banned(text, &self.banned_folded, " ")
    }
}

#[derive(Deserialize)]
struct SettingRow {
    key: String,
    value: String,
    updated_at: f64,
}

/// Never fails: a D1 hiccup (or a missing migration) falls back to the defaults
/// instead of taking the donate page down.
async fn load_settings(env: &Env) -> Settings {
    let max = var_num(env, "MAX_AMOUNT", 20000).max(omise::MIN_BAHT);
    let mut s = Settings {
        streamer_name: var_str(env, "STREAMER_NAME", "Streamer"),
        min_amount: var_num(env, "MIN_AMOUNT", 20),
        max_amount: max,
        avatar_ver: None,
        voice_enabled: true,
        banned_words: Vec::new(),
        banned_folded: Vec::new(),
    };
    // The avatar's bytes are not needed here, only whether it exists and its version.
    let rows = async {
        env.d1("DB")?
            .prepare(
                "SELECT key, CASE WHEN key = 'avatar' THEN '' ELSE value END AS value, updated_at
                 FROM settings
                 WHERE key IN ('streamer_name', 'min_amount', 'avatar', 'voice_enabled', 'banned_words')",
            )
            .all()
            .await?
            .results::<SettingRow>()
    }
    .await;
    match rows {
        Ok(rows) => {
            for r in rows {
                match r.key.as_str() {
                    "streamer_name" if !r.value.is_empty() => s.streamer_name = r.value,
                    "min_amount" => s.min_amount = r.value.parse().unwrap_or(s.min_amount),
                    "avatar" => s.avatar_ver = Some(r.updated_at as i64),
                    "voice_enabled" => s.voice_enabled = r.value != "0",
                    "banned_words" => s.banned_words = serde_json::from_str(&r.value).unwrap_or_default(),
                    _ => {}
                }
            }
        }
        Err(e) => console_error!("settings: {e}"),
    }
    // Omise rejects PromptPay / TrueMoney charges under ฿20, so never go lower.
    s.min_amount = s.min_amount.clamp(omise::MIN_BAHT, max);
    s.banned_folded = s.banned_words.iter().map(|w| fold_word(w)).filter(|w| !w.is_empty()).collect();
    s
}

async fn put_setting(env: &Env, key: &str, value: String) -> Result<()> {
    env.d1("DB")?
        .prepare(
            "INSERT INTO settings (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(&[key.into(), value.into(), (now_ms() as f64).into()])?
        .run()
        .await?;
    Ok(())
}

/// Public: the streamer's profile picture. Re-sniffed on every read, so the
/// Content-Type can only ever be one of three image types.
async fn avatar(env: &Env) -> Result<Response> {
    let hex_data = env
        .d1("DB")?
        .prepare("SELECT value FROM settings WHERE key = 'avatar'")
        .first::<String>(Some("value"))
        .await?;
    let Some(bytes) = hex_data.and_then(|h| hex::decode(h).ok()) else {
        return json_error(404, "not found");
    };
    let Some(ct) = sniff_image(&bytes) else {
        return json_error(404, "not found");
    };
    let mut resp = Response::from_bytes(bytes)?;
    resp.headers_mut().set("Content-Type", ct)?;
    // The URL carries ?v=<updated_at>, so a new picture gets a new URL.
    resp.headers_mut().set("Cache-Control", "public, max-age=86400")?;
    Ok(resp)
}

async fn admin_get_settings(req: Request, env: &Env) -> Result<Response> {
    if !is_admin(&req, env)? {
        return json_error(401, "unauthorized");
    }
    let s = load_settings(env).await;
    json_response(
        200,
        &json!({
            "streamer_name": s.streamer_name,
            "min_amount": s.min_amount,
            "min_allowed": omise::MIN_BAHT,
            "max_amount": s.max_amount,
            "max_name_chars": MAX_STREAMER_NAME,
            "avatar_url": s.avatar_url(),
            "voice_enabled": s.voice_enabled,
            "banned_words": s.banned_words,
            "max_banned_words": MAX_BANNED_WORDS,
            "max_banned_chars": MAX_BANNED_CHARS,
        }),
    )
}

/// Every field is optional: each part of the admin page saves only its own.
#[derive(Deserialize)]
struct SettingsBody {
    streamer_name: Option<String>,
    min_amount: Option<i64>,
    voice_enabled: Option<bool>,
    banned_words: Option<Vec<String>>,
    /// Edit the current list instead of replacing it (two admin tabs can't
    /// overwrite each other's changes).
    banned_add: Option<Vec<String>>,
    banned_remove: Option<Vec<String>>,
}

async fn admin_save_settings(mut req: Request, env: &Env) -> Result<Response> {
    if !is_admin(&req, env)? {
        return json_error(401, "unauthorized");
    }
    let body: SettingsBody = match req.json().await {
        Ok(b) => b,
        Err(_) => return json_error(400, "ข้อมูลไม่ถูกต้อง"),
    };
    // Validate everything first, then write, so a bad field changes nothing.
    let mut writes: Vec<(&str, String)> = Vec::new();
    if let Some(n) = body.streamer_name {
        let name = clean_text(&n, MAX_STREAMER_NAME);
        if name.is_empty() {
            return json_error(400, "กรุณาใส่ชื่อสตรีม");
        }
        writes.push(("streamer_name", name));
    }
    if let Some(min) = body.min_amount {
        let max = var_num(env, "MAX_AMOUNT", 20000).max(omise::MIN_BAHT);
        if min < omise::MIN_BAHT || min > max {
            return json_error(400, &format!("ยอดขั้นต่ำต้องอยู่ระหว่าง ฿{} - ฿{max}", omise::MIN_BAHT));
        }
        writes.push(("min_amount", min.to_string()));
    }
    if let Some(on) = body.voice_enabled {
        writes.push(("voice_enabled", if on { "1" } else { "0" }.to_string()));
    }
    let banned = match (body.banned_words, body.banned_add, body.banned_remove) {
        (Some(list), _, _) => Some(list),
        (None, None, None) => None,
        (None, add, remove) => {
            let remove: Vec<String> = remove.unwrap_or_default().iter().map(|w| fold_word(w)).collect();
            let mut list: Vec<String> = load_settings(env)
                .await
                .banned_words
                .into_iter()
                .filter(|w| !remove.contains(&fold_word(w)))
                .collect();
            list.extend(add.unwrap_or_default());
            Some(list)
        }
    };
    if let Some(list) = banned {
        let mut words: Vec<String> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for w in list {
            let w = clean_text(&w, MAX_BANNED_CHARS);
            let f = fold_word(&w);
            if f.is_empty() || seen.contains(&f) {
                continue;
            }
            seen.push(f);
            words.push(w);
        }
        if words.len() > MAX_BANNED_WORDS {
            return json_error(400, &format!("ใส่คำต้องห้ามได้สูงสุด {MAX_BANNED_WORDS} คำ"));
        }
        writes.push(("banned_words", serde_json::to_string(&words)?));
    }
    for (k, v) in writes {
        put_setting(env, k, v).await?;
    }
    admin_get_settings(req, env).await
}

async fn admin_put_avatar(mut req: Request, env: &Env) -> Result<Response> {
    if !is_admin(&req, env)? {
        return json_error(401, "unauthorized");
    }
    let len: usize = match req.headers().get("Content-Length")?.and_then(|v| v.parse().ok()) {
        Some(n) => n,
        None => return json_error(411, "คำขอไม่ถูกต้อง"),
    };
    if len > MAX_AVATAR_BYTES {
        return json_error(413, "รูปใหญ่เกินไป (สูงสุด 200 KB)");
    }
    let bytes = req.bytes().await?;
    if bytes.len() > MAX_AVATAR_BYTES {
        return json_error(413, "รูปใหญ่เกินไป (สูงสุด 200 KB)");
    }
    if sniff_image(&bytes).is_none() {
        return json_error(400, "รองรับเฉพาะรูป PNG, JPEG หรือ WebP");
    }
    put_setting(env, "avatar", hex::encode(&bytes)).await?;
    admin_get_settings(req, env).await
}

async fn admin_delete_avatar(req: Request, env: &Env) -> Result<Response> {
    if !is_admin(&req, env)? {
        return json_error(401, "unauthorized");
    }
    env.d1("DB")?.prepare("DELETE FROM settings WHERE key = 'avatar'").run().await?;
    admin_get_settings(req, env).await
}

// -------------------------------------------------------------------- helpers

/// Per-IP limit via the Workers Rate Limiting API. Fails open if the limiter
/// itself errors, so a limiter outage never takes donations down.
async fn over_limit(env: &Env, binding: &str, req: &Request) -> bool {
    let ip = req.headers().get("CF-Connecting-IP").ok().flatten().unwrap_or_else(|| "unknown".to_string());
    match env.rate_limiter(binding) {
        Ok(limiter) => match limiter.limit(format!("{binding}:{ip}")).await {
            Ok(outcome) => !outcome.success,
            Err(e) => {
                console_error!("rate limit {binding}: {e}");
                false
            }
        },
        Err(e) => {
            console_error!("rate limit binding {binding}: {e}");
            false
        }
    }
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

#[event(scheduled)]
async fn scheduled(_ev: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    if let Err(e) = cleanup(&env).await {
        console_error!("cleanup: {e}");
    }
}

/// Omise look-ups per cron run. Each one is a subrequest (plus a possible
/// broadcast and KV write), and the Free plan allows 50 per invocation.
const CLEANUP_BATCH: usize = 12;

async fn cleanup(env: &Env) -> Result<()> {
    let db = env.d1("DB")?;
    let now = now_ms();

    // 1. Voice clips expire in KV a few minutes after payment (expire_voice_soon);
    //    here we just clear the flag so /admin shows the clip is gone.
    let cutoff = now - voice_keep_secs(env) as i64 * 1000;
    db.prepare("UPDATE donations SET has_voice = 0 WHERE status = 'paid' AND has_voice = 1 AND paid_at < ?1")
        .bind(&[(cutoff as f64).into()])?
        .run()
        .await?;

    // 2. Forget expired rows after 30 days.
    db.prepare("DELETE FROM donations WHERE status = 'expired' AND created_at < ?1")
        .bind(&[((now - 30 * 24 * 60 * 60 * 1000) as f64).into()])?
        .run()
        .await?;

    // 3. Payments past their QR expiry: ask Omise one last time (catches a
    //    lost webhook where the donor also closed the page), then give up.
    //    Rows without a charge never reached Omise and are dropped without a call.
    db.prepare(
        "UPDATE donations SET status = 'expired', has_voice = 0
         WHERE status = 'pending' AND charge_id IS NULL AND created_at < ?1",
    )
    .bind(&[((now - omise::PAY_WINDOW_S * 1000) as f64).into()])?
    .run()
    .await?;
    let stale = db
        .prepare(format!(
            "SELECT id, amount, charge_id, expires_at FROM donations
             WHERE status = 'pending' AND charge_id IS NOT NULL AND COALESCE(expires_at, created_at + ?2) < ?1
             ORDER BY created_at LIMIT {CLEANUP_BATCH}"
        ))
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
        if outcome == "pending" && now > deadline {
            discard_pending(env, &r.id).await;
        }
    }
    Ok(())
}
