# Stream Donate — live-stream donation alerts (Rust on Cloudflare Workers)

A self-hosted donation page for Thai live streamers (TikTok / YouTube via OBS).
Viewers pay with **PromptPay**, **TrueMoney Wallet** or **Mobile Banking**, attach a **text or voice message**,
and the alert pops up on stream — with confetti and a natural Thai read-out — only after the
payment is verified.

> เว็บรับโดเนทสำหรับสตรีมเมอร์ไทย: ผู้ชมจ่ายผ่านพร้อมเพย์ / TrueMoney / Mobile Banking พร้อมข้อความหรือข้อความเสียง
> แล้วการ์ดแจ้งเตือนขึ้นจอ OBS ทันทีที่ระบบยืนยันว่าเงินเข้าจริง — คู่มือติดตั้งภาษาไทยอยู่[ด้านล่าง](#คู่มือติดตั้ง-ภาษาไทย)

## Highlights

- **Backend in Rust** compiled to WebAssembly ([workers-rs](https://github.com/cloudflare/workers-rs)), running on Cloudflare's edge — no servers to manage, fits in the free tier.
- **Payments via Omise (Opn Payments)**: PromptPay QR, TrueMoney QR (desktop), TrueMoney app hand-off (mobile) and Mobile Banking for Krungthai, KBank and SCB (phone only: the donor confirms in their bank app; redirect targets are allow-listed on server and client). The QR is rendered on our own page, which polls for the result and flips to "thank you" by itself.
- **Payment verification never trusts the client or the webhook** — the Worker re-reads every charge from the payment API with its secret key before an alert can fire (details below).
- **Real-time OBS overlay** over WebSocket through a Durable Object (hibernation API): dark "liquid glass" card, animated rainbow rim, canvas confetti that scales with the amount, adjustable size/position.
- **Thai text-to-speech that OBS can actually capture**: alerts are synthesized server-side with Google Cloud TTS (Chirp3-HD voices), cached in Workers KV, and played through a normal `<audio>` element. Falls back to the browser's voice if not configured.
- **Voice messages** recorded in the browser (MediaRecorder), validated by magic bytes, limited to 5 seconds, stored privately in Workers KV and deleted 10 minutes after payment (`expiration_ttl`), once it has played on stream.
- Text *or* voice (not both), dark mode, mobile-friendly layout, admin page (replay / skip an alert / test the overlay, and change the profile picture, stream name, minimum donation, banned words and voice-message on/off without redeploying).

## How it works

```
Viewer ─ /  (form + recorder + Turnstile)
   │  POST /api/donate ─► validate, store voice in KV, insert "pending" row in D1
   ▼
Omise creates a PromptPay / TrueMoney / Mobile Banking charge ─► QR on our page (mobile: TrueMoney or bank app opens)
   │  POST /webhook/omise  (just a hint)   +   page polls /api/donation/<id>/status
   ▼
Worker GETs the charge from api.omise.co with the secret key ─► all checks pass?
   ─► atomic UPDATE … SET status='paid' … RETURNING ─► Durable Object ─► WebSocket ─► OBS /overlay
                                                                     └► /api/tts/<id> (MP3, cached in KV)
```

| Piece | Cloudflare product | Purpose |
|---|---|---|
| Worker (Rust → WASM) | Workers | API, pages, payment verification |
| `DB` | D1 (SQLite) | donations |
| `VOICE` | Workers KV | voice clips + generated TTS audio (auto-expiring via `expiration_ttl`) |
| `OVERLAY` | Durable Objects | fan-out of alerts to OBS over WebSocket |
| Turnstile | Turnstile | bot protection on the donate form |
| Cron (`*/30`) | Cron Triggers | re-check stale payments, retention cleanup |

## Security design

- **Server-side payment verification.** Webhooks and browser polls are only *signals*. The Worker fetches `GET /charges/<id>` itself and requires: status `successful` and `paid`, the charge id stored at creation, matching `metadata.donation_id`, exact amount, currency THB. Forged webhooks or someone else's charge id do nothing.
- **Exactly-once alerts.** A single atomic `UPDATE … WHERE status IN ('pending','expired') … RETURNING` decides who broadcasts, so a webhook and a poll racing each other can't double-alert. Late-but-genuine payments still alert instead of silently disappearing.
- **Rate limiting**: per-IP limits in the Worker (Rate Limiting API) on donations, the webhook and every key check; payment look-ups at most 1 per 3 s per donation (webhook replays included; only `charge.complete` is acted on). Turnstile verified server-side, CSRF protection via strict `Origin` check.
- **No secrets in URLs.** The OBS overlay takes its key after `#` (never sent to the server) and trades it for a 6-hour HMAC token; only the token appears in WebSocket / audio URLs, so request logs never hold the key.
- **XSS-proof rendering.** Strict per-page CSP with no inline scripts; donor text is inserted with `textContent` only; control, bidi-override and zero-width characters are stripped so messages can't spoof the screen.
- **Private media.** Voice clips and TTS audio require the overlay or admin key and exist only for paid donations; uploads are checked by magic bytes, not `Content-Type`. The profile picture accepts PNG / JPEG / WebP only (never SVG) and is re-encoded in the browser, which strips EXIF location data.
- **Secrets** live only in Cloudflare secrets / a git-ignored `.dev.vars`; comparisons are constant-time; a missing secret fails closed. IDs are 128-bit CSPRNG values.
- **Hardening headers**: HSTS, `Referrer-Policy: no-referrer` (keeps the overlay key out of referrers), `frame-ancestors 'none'`, `nosniff`, Permissions-Policy (microphone only on the donate page).
- **Privacy & cost control**: voice clips are deleted `VOICE_KEEP_MINUTES` after payment and generated speech after `TTS_RETENTION_DAYS`; unpaid rows are cleaned up; each donation is synthesized at most once per voice.

## Testing

- `cargo test --lib` — unit tests for the payment verdict logic, id validation, text sanitizing, audio sniffing, base64 and TTS text building.
- `node scripts/e2e.mjs` — 91 end-to-end checks against a local Worker and the Omise **test mode** API: paid via poll, paid via webhook only, forged webhook, someone else's charge, wrong amount, failed payment, payment after QR expiry, TrueMoney and Mobile Banking flows, CSRF, minimum amount, text+voice rejection, voice access control, overlay socket auth, admin endpoints, admin settings (validation, avatar type and size limits, banned-word masking incl. replays, voice switch), overlay tokens, webhook event filter / replay burst / metadata fallback, admin re-check, per-IP rate limits, video files posing as voice.

## Tech stack

Rust · WebAssembly · Cloudflare Workers / D1 / KV / Durable Objects / Turnstile · Omise (Opn Payments) · Google Cloud Text-to-Speech · vanilla JS/CSS (no framework, no build step) · Canvas API · MediaRecorder · WebSocket

---

## คู่มือติดตั้ง (ภาษาไทย)

### ช่องทางชำระเงิน: Omise (Opn Payments)

รับ **พร้อมเพย์**, **TrueMoney Wallet** และ **Mobile Banking** (ไม่รับบัตร จึงไม่มีปัญหา chargeback) ยอดขั้นต่ำ ฿20 (ขั้นต่ำของ Omise)

| ช่องทาง | ผู้ชมจ่ายยังไง |
|---|---|
| พร้อมเพย์ | สแกน QR ด้วยแอปธนาคารใดก็ได้ (บนมือถือกด "บันทึกรูป QR" แล้วเลือกรูปจากแอปธนาคาร) |
| TrueMoney (มือถือ) | กดแล้วเปิดแอป TrueMoney ให้อัตโนมัติ |
| TrueMoney (คอม) | สแกน QR ด้วยแอป TrueMoney |
| Mobile Banking (มือถือเท่านั้น) | เลือกธนาคาร (กรุงไทย, กสิกร, ไทยพาณิชย์) แล้วเปิดแอปธนาคารให้กดยืนยัน บนคอมจะกดไม่ได้ ให้ใช้พร้อมเพย์แทน |

ค่าธรรมเนียมและเงื่อนไขให้เช็คที่ omise.co/pricing และสอบถาม Omise ก่อนเปิดใช้จริง

### 0. เตรียมเครื่องมือ build บน Windows (ทำครั้งเดียว)
ติดตั้ง Rust + llvm-mingw ไว้ในโฟลเดอร์ `.tools\` ของโปรเจกต์ (ประมาณ 3 GB ไม่ต้องใช้สิทธิ์ admin และไม่ต้องลง Visual Studio)
```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\setup-windows.ps1
```
ทุกครั้งที่เปิดหน้าต่าง PowerShell ใหม่ ให้รันคำสั่งนี้ก่อนใช้ `cargo` / `npx wrangler`:
```powershell
. .\scripts\env.ps1
```
(ถ้าสคริปต์ถูกบล็อก ให้รัน `Set-ExecutionPolicy -Scope Process Bypass` ก่อน) หรือจะให้ GitHub Actions build ให้ผ่าน `.github/workflows/deploy.yml` ก็ได้

### 1. เตรียมบัญชี
1. Cloudflare account (ฟรี) + โดเมน (หรือใช้ `*.workers.dev`)
2. Omise account → ยืนยันตัวตน + ผูกบัญชีธนาคาร → ขอ Omise เปิด PromptPay, TrueMoney Wallet และ Mobile Banking (ขอแยกทีละธนาคาร)
3. Cloudflare Dashboard → **Turnstile → Add widget** ใส่โดเมนของคุณ จะได้ *Site key* และ *Secret key*
4. (ไม่บังคับ) Google Cloud → เปิด **Cloud Text-to-Speech API** สำหรับเสียงอ่านใน OBS (ดูข้อ 4)

### 2. สร้าง resource บน Cloudflare
```powershell
npx wrangler login
```
```powershell
npx wrangler d1 create stream-donate
```
นำ `database_id` ที่ได้ไปใส่ใน `wrangler.toml`
```powershell
npx wrangler kv namespace create stream-donate-voice
```
นำ `id` ที่ได้ไปใส่ใน `[[kv_namespaces]]` ของ `wrangler.toml`
```powershell
npx wrangler d1 migrations apply stream-donate --remote
```

### 3. ตั้งค่าใน `wrangler.toml` → `[vars]`
จำนวนเงินขั้นต่ำ/สูงสุด, ปุ่มจำนวนเงิน, ความยาวเสียง, `TTS_VOICE` ฯลฯ

ค่าเฉพาะของแต่ละเว็บ `PUBLIC_URL` (โดเมนจริง ไม่มี `/` ท้าย), `STREAMER_NAME`, `STREAMER_TAGLINE`, `TURNSTILE_SITE_KEY` ใส่ด้วย `npx wrangler secret put <ชื่อ>` แบบเดียวกับข้อ 4

### 4. ใส่ secrets (ไม่อยู่ในโค้ด ไม่อยู่ใน git)
สร้าง key สุ่มที่ปลอดภัย (รัน 2 ครั้ง ได้ OVERLAY_KEY และ ADMIN_KEY):
```powershell
$b = New-Object byte[] 32; [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b); -join ($b | ForEach-Object { $_.ToString('x2') })
```
```powershell
npx wrangler secret put OVERLAY_KEY
```
```powershell
npx wrangler secret put ADMIN_KEY
```
```powershell
npx wrangler secret put TURNSTILE_SECRET
```
```powershell
npx wrangler secret put OMISE_SECRET_KEY
```
ใช้ secret key แบบ **Live** ตอนเปิดใช้จริง และแบบ **Test** ตอนทดสอบ (ใช้แค่ secret key ตัวเดียว เพราะ QR สร้างฝั่งเซิร์ฟเวอร์)

**เสียงอ่านใน OBS (Google Cloud TTS)** — OBS จับเสียงอ่านของ Windows ไม่ได้ ระบบจึงสร้างไฟล์ MP3 ด้วย Google (เสียง Chirp3-HD ภาษาไทย มีโควตาฟรีรายเดือน):
1. Google Cloud Console → เปิดใช้ **Cloud Text-to-Speech API**
2. APIs & Services → Credentials → **Create credentials → API key** → API restrictions: เลือกเฉพาะ **Cloud Text-to-Speech API**
3. แนะนำตั้ง Budget alert ใน Billing ไว้ กันเผลอเกินโควตา
```powershell
npx wrangler secret put GOOGLE_TTS_KEY
```
ไม่ใส่ก็ได้ ระบบจะใช้เสียงของเบราว์เซอร์แทน (แต่ OBS จะไม่ได้ยิน)

### 5. Deploy
- **ผ่าน GitHub:** ใส่ repo secrets `CLOUDFLARE_API_TOKEN` และ `CLOUDFLARE_ACCOUNT_ID` แล้ว push เข้า `main`
- **จากเครื่องตัวเอง:** `. .\scripts\env.ps1` แล้วตามด้วย `npx wrangler deploy`

### 6. ตั้ง Omise webhook
Omise Dashboard → **Webhooks** → ใส่ URL `https://<โดเมน>/webhook/omise` (ตั้งทั้งโหมด Test และ Live)

ไม่ต้องใช้ webhook secret เพราะระบบไม่เชื่อข้อมูลใน webhook เลย ทุกครั้งจะถามสถานะจาก Omise เองด้วย secret key ถ้า webhook หาย หน้าเว็บของผู้ชมกับ cron จะตรวจซ้ำให้

### 7. ตั้งค่า OBS (หรือ TikTok LIVE Studio → Add source → Link)
**Sources → + → Browser**
- URL: `https://<โดเมน>/overlay#key=<OVERLAY_KEY>` — **key อยู่หลังเครื่องหมาย `#`** ส่วนนี้เบราว์เซอร์ไม่ส่งไปที่ server จึงไม่ถูกบันทึกใน log (ตัวเลือกอื่นใส่ก่อน `#` เช่น `/overlay?pos=center&scale=0.8#key=...`)
- หลังอัปเดตเวอร์ชันใหม่ ให้คลิกขวาที่ source → **Refresh cache of current page**
- Width 1920, Height 1080
- ติ๊ก **Control audio via OBS** (เพื่อให้เสียงโดเนทเข้าไลฟ์) และเปิด Audio Monitoring ถ้าอยากได้ยินเอง

ตัวเลือกเพิ่มเติมใน URL:

| ตัวเลือก | ความหมาย |
|---|---|
| `&pos=top\|center\|bottom` | ตำแหน่งการ์ด (ค่าเริ่มต้น top) |
| `&scale=0.8` | ขนาดการ์ด 0.5–2.5 (ค่าเริ่มต้น 1) |
| `&confetti=0` | ปิดคอนเฟตติ (ค่าเริ่มต้นเปิด จำนวนชิ้นเพิ่มตามยอดเงิน) |
| `&tts=0` | ปิดเสียงอ่านชื่อ/ยอด/ข้อความ (ค่าเริ่มต้นเปิด) |
| `&voice=Aoede` | เสียงอ่าน Google Chirp3-HD (เช่น Aoede, Kore, Leda, Zephyr หญิง / Charon, Puck, Orus ชาย) ค่าเริ่มต้นตาม `TTS_VOICE` |
| `&rate=1.2` | ความเร็วเสียงอ่าน 0.6–1.6 |
| `&demo=1` | แสดงการ์ดตัวอย่างทุก 12 วินาที ไว้จัดขนาด/ตำแหน่ง (ไม่ต้องมี key) — เอาออกก่อนไลฟ์ |
| `&debug=1` | แสดงสถานะการเชื่อมต่อ ใช้ตอนตั้งค่าเท่านั้น |

หมายเหตุ: OBS เบลอภาพที่อยู่ข้างหลัง browser source ไม่ได้ ความเป็นกระจกของการ์ดจึงมาจากความโปร่งแสง ขอบเรืองแสง และแสงสะท้อน
**ห้ามโชว์ URL overlay บนจอ** ถ้าหลุดให้เปลี่ยน `OVERLAY_KEY` แล้วอัปเดต OBS

### 8. หน้าจัดการ
`https://<โดเมน>/admin` ใส่ ADMIN_KEY → ดูรายการโดเนทแยกแท็บ จ่ายแล้ว / รอจ่าย / ไม่สำเร็จ (มีปุ่ม **ตรวจกับ Omise** สำหรับกรณีผู้ชมบอกว่าโอนแล้วแต่ไม่ขึ้นจอ และปุ่มโหลดเพิ่ม), ฟังเสียงก่อน, แสดงซ้ำ, **ข้ามข้อความที่กำลังแสดง**, ปุ่ม "ส่งแจ้งเตือนทดสอบ" และ **ตั้งค่าหน้าโดเนท**: เปลี่ยนรูปโปรไฟล์ ชื่อสตรีม ยอดโดเนทขั้นต่ำ (ไม่ต่ำกว่า ฿20), **คำต้องห้าม** (ซ่อนเป็น *** บนจอและไม่อ่านออกเสียง จับได้แม้มีเว้นวรรคหรือจุดคั่น) และ **เปิด/ปิดรับข้อความเสียง** มีผลทันทีโดยไม่ต้อง deploy ใหม่

### แนะนำเพิ่มเติม (ตั้งใน Cloudflare Dashboard)
1. **Cloudflare Access** ครอบ `/admin*` และ `/api/admin/*` เป็นชั้นที่ 2
2. ในโค้ดจำกัดจำนวนคำขอต่อ IP ไว้แล้ว (donate 10/นาที, webhook 60/นาที, การใส่ key 40/นาที) ถ้าโดนยิงหนักจริงค่อยเพิ่ม **WAF → Rate limiting rule** ใน Dashboard
4. เก็บ `.prod-keys.txt` ไว้ใน Password Manager แทนโฟลเดอร์โปรเจกต์ ถ้าทำได้
3. ทดสอบด้วย Omise **Test mode** ก่อนเปิดใช้จริง

### พัฒนาบนเครื่อง
```powershell
. .\scripts\env.ps1
```
```powershell
Copy-Item .dev.vars.example .dev.vars
```
```powershell
npx wrangler d1 migrations apply stream-donate --local
```
```powershell
npx wrangler dev
```
- Unit tests: `cargo test --lib`
- End-to-end (ต้องรัน `wrangler dev` และใส่ Omise **test** key ใน `.dev.vars`): `node scripts/e2e.mjs`
- จำลองการสแกนจ่าย (test key เท่านั้น): `node scripts/test-pay.mjs <ยอดเงินบาท>`

## Project structure
```
src/lib.rs      routes, donate, payment settlement, webhook, TTS endpoint, admin, cron
src/omise.rs    Omise client: create charge, fetch charge, verdict() (pure, unit-tested)
src/tts.rs      Google Cloud TTS client + alert text building
src/hub.rs      Durable Object: WebSocket hub for OBS overlays (hibernation)
src/assets.rs   pages + per-page Content-Security-Policy
src/util.rs     ids, text sanitizing, audio sniffing, security headers
public/         donate page (+ QR view), overlay, admin, thanks page, dark mode
migrations/     D1 schema
scripts/        Windows toolchain setup, e2e tests, test-payment helper
```
