// End-to-end test against `wrangler dev` (http://127.0.0.1:8787) using Omise TEST mode.
// Payments are simulated with Omise's test-only mark_as_paid / mark_as_failed endpoints.
// Usage: node scripts/e2e.mjs
import fs from "node:fs";
import { execSync } from "node:child_process";

const BASE = "http://127.0.0.1:8787";
const vars = Object.fromEntries(
  fs.readFileSync(new URL("../.dev.vars", import.meta.url), "utf8")
    .split(/\r?\n/).filter((l) => l && !l.startsWith("#") && l.includes("="))
    .map((l) => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1).trim()]),
);
if (!vars.OMISE_SECRET_KEY?.startsWith("skey_test_")) throw new Error("e2e needs an Omise TEST secret key");

// Each request gets its own test IP (CF-Connecting-IP; Cloudflare overwrites it
// in production), so the per-IP rate limits don't trip mid-run. Tests that are
// about rate limiting pass a fixed IP themselves.
const realFetch = globalThis.fetch;
globalThis.fetch = (url, opts = {}) => {
  if (String(url).startsWith(BASE)) {
    const h = new Headers(opts.headers || {});
    if (!h.has("CF-Connecting-IP")) h.set("CF-Connecting-IP", `198.51.${Math.floor(Math.random() * 250)}.${1 + Math.floor(Math.random() * 250)}`);
    opts = { ...opts, headers: h };
  }
  return realFetch(url, opts);
};

let pass = 0, fail = 0;
const check = (name, cond, extra = "") => {
  cond ? pass++ : fail++;
  console.log(`${cond ? "PASS" : "FAIL"}  ${name}${extra ? "  — " + extra : ""}`);
};
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

// ---- Omise test API (plays the role of the donor's bank app)
const OH = { Authorization: "Basic " + Buffer.from(vars.OMISE_SECRET_KEY + ":").toString("base64"), "Omise-Version": "2019-05-29" };
const omise = async (method, path, form) => (await fetch("https://api.omise.co" + path, {
  method, headers: { ...OH, ...(form ? { "Content-Type": "application/x-www-form-urlencoded" } : {}) },
  body: form ? new URLSearchParams(form) : undefined,
})).json();
async function chargeFor(donationId) {
  const list = await omise("GET", "/charges?limit=30&order=reverse_chronological");
  return list.data.find((c) => c.metadata?.donation_id === donationId);
}

// ---- pages & headers
{
  const r = await fetch(BASE + "/");
  const csp = r.headers.get("content-security-policy") || "";
  const html = await r.text();
  check("GET / returns donate page", r.status === 200 && html.includes("donate-form") && html.includes("TrueMoney"));
  check("no card option on page", !html.includes('value="card"'));
  check("donate page CSP forbids inline script", csp.includes("script-src 'self' https://challenges.cloudflare.com") && !csp.includes("unsafe-inline"));
  check("HSTS + no-referrer set", !!r.headers.get("strict-transport-security") && r.headers.get("referrer-policy") === "no-referrer");
  const t = await fetch(BASE + "/thanks?d=x");
  check("thanks page allows only own script", (t.headers.get("content-security-policy") || "").includes("script-src 'self';"));
}

// ---- donate endpoint guards
// Minimal WebM/Opus header (EBML DocType "webm", audio codec only).
const webm = new Uint8Array([0x1a, 0x45, 0xdf, 0xa3, 0x9f, 0x42, 0x82, 0x84, ...Buffer.from("webm"), 0x86, 0x86, ...Buffer.from("A_OPUS"), ...new Array(200).fill(7)]);
const webmVideo = new Uint8Array([0x1a, 0x45, 0xdf, 0xa3, 0x9f, 0x42, 0x82, 0x84, ...Buffer.from("webm"), 0x86, 0x85, ...Buffer.from("V_VP8"), ...new Array(200).fill(7)]);
function donateForm(opts = {}) {
  const fd = new FormData();
  fd.append("amount", opts.amount ?? "100");
  fd.append("name", opts.name ?? "ทดสอบ‮evil");
  fd.append("message", opts.message ?? (opts.voice ? "" : "สวัสดี <img src=x onerror=alert(1)>"));
  fd.append("method", opts.method ?? "promptpay");
  fd.append("mobile", opts.mobile ? "1" : "0");
  fd.append("cf-turnstile-response", "XXXX.DUMMY.TOKEN.XXXX");
  if (opts.voice) fd.append("voice", new Blob([opts.voice], { type: "audio/webm" }), "voice");
  return fd;
}
const post = (fd, origin = vars.PUBLIC_URL) =>
  fetch(BASE + "/api/donate", { method: "POST", body: fd, headers: origin ? { Origin: origin } : {} });
const donate = async (opts) => { const r = await post(donateForm(opts)); return { status: r.status, body: await r.json() }; };
async function status(id) {
  for (let i = 0; ; i++) {
    try { return (await (await fetch(`${BASE}/api/donation/${id}/status`)).json()).status; }
    catch (e) { if (i >= 5) throw e; await wait(1500); } // dev server hiccup after `d1 execute`
  }
}
async function waitStatus(id, want, ms = 12000) {
  const end = Date.now() + ms;
  let s;
  while (Date.now() < end) { s = await status(id); if (s === want) return s; await wait(1000); }
  return s;
}

check("donate rejects foreign Origin (CSRF)", (await post(donateForm(), "https://evil.example")).status === 403);
check("donate rejects amount below minimum", (await post(donateForm({ amount: "5" }))).status === 400);
check("donate rejects ฿10 (Omise minimum is ฿20)", (await post(donateForm({ amount: "10" }))).status === 400);
check("donate rejects text AND voice together", (await post(donateForm({ voice: webm, message: "hello" }))).status === 400);
{
  const cfg = await (await fetch(BASE + "/api/config")).json();
  check("config minimum is ฿20", cfg.min_amount === 20);
}
check("donate rejects non-audio voice file", (await post(donateForm({ voice: new TextEncoder().encode("<html><script>alert(1)</script></html>") }))).status === 400);
check("donate rejects a video file posing as voice", (await post(donateForm({ voice: webmVideo }))).status === 400);
check("donate rejects oversized voice", (await post(donateForm({ voice: new Uint8Array(700_000).fill(1) }))).status === 413);

// ---- overlay token + websocket (the key itself never goes in a URL)
const getToken = (k) => fetch(BASE + "/api/overlay/token", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ key: k }) });
const TOKEN = (await (await getToken(vars.OVERLAY_KEY)).json()).token || "";
const wsUrl = (q) => BASE.replace("http", "ws") + "/ws?" + q;
const opens = (url) => new Promise((res) => {
  const s = new WebSocket(url);
  s.onopen = () => { s.close(); res("open"); };
  s.onerror = () => res("error");
});
check("overlay token issued for the right key", /^\d+\.[0-9a-f]{64}$/.test(TOKEN));
check("overlay token refused for a wrong key", (await getToken("wrong-key")).status === 401);
check("overlay socket rejects a bad token", (await opens(wsUrl("t=123.abc"))) === "error");
check("overlay socket no longer takes the key in the URL", (await opens(wsUrl("key=" + encodeURIComponent(vars.OVERLAY_KEY)))) === "error");
{
  const [exp, mac] = TOKEN.split(".");
  check("overlay socket rejects a token with an edited expiry", (await opens(wsUrl(`t=${Number(exp) + 1}.${mac}`))) === "error");
}
const ws = new WebSocket(wsUrl("t=" + encodeURIComponent(TOKEN)));
const inbox = [];
ws.onmessage = (e) => inbox.push(JSON.parse(e.data));
await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
check("overlay socket accepts correct key", true);
const alerts = () => inbox.filter((m) => m.type === "donation");

// ---- A: PromptPay with voice, confirmed by the donor's page polling
const A = await donate({ voice: webm });
check("PromptPay donation creates a QR payment", A.status === 200 && A.body.kind === "qr" && A.body.method === "promptpay", JSON.stringify(A.body));
const mins = (A.body.expires_at - Date.now()) / 60000;
check("QR expires in ~15 minutes", mins > 14 && mins <= 15.1, mins.toFixed(1) + " min");
{
  const q = await fetch(`${BASE}/api/donation/${A.body.id}/qr`);
  const buf = await q.arrayBuffer();
  check("QR image served from our own origin", q.status === 200 && q.headers.get("content-type") === "image/svg+xml" && buf.byteLength > 1000);
  check("QR response cannot run scripts", (q.headers.get("content-security-policy") || "").startsWith("default-src 'none'"));
}
check("new donation is pending", (await status(A.body.id)) === "pending");
const chargeA = await chargeFor(A.body.id);
check("Omise charge carries our donation id + amount", chargeA && chargeA.amount === 10000 && chargeA.status === "pending");

// Attacks before payment
await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.complete", data: { object: "charge", id: chargeA.id, status: "successful", paid: true } }) });
await wait(800);
check("forged 'successful' webhook for unpaid charge: no alert", alerts().length === 0 && (await status(A.body.id)) === "pending");

const rogue = await omise("POST", "/charges", { amount: "2000", currency: "thb", "source[type]": "promptpay", "metadata[donation_id]": A.body.id });
await omise("POST", `/charges/${rogue.id}/mark_as_paid`);
await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.complete", data: { object: "charge", id: rogue.id } }) });
await wait(800);
check("someone else's paid ฿20 charge claiming our donation id: no alert", alerts().length === 0 && (await status(A.body.id)) === "pending");

{
  const r = await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ data: { object: "charge", id: "chrg_test_../../account" } }) });
  check("webhook ignores malformed charge id", r.status === 200 && alerts().length === 0);
}

// Donor pays
await omise("POST", `/charges/${chargeA.id}/mark_as_paid`);
check("status flips to paid after payment (polling path)", (await waitStatus(A.body.id, "paid")) === "paid");
await wait(800);
const alertA = alerts().find((m) => m.id === A.body.id);
check("overlay received donation alert", !!alertA && alertA.amount === 100 && alertA.voice === true, JSON.stringify(alertA));
check("bidi override stripped from name", alertA && !alertA.name.includes("‮"));

await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.complete", data: { object: "charge", id: chargeA.id } }) });
await status(A.body.id);
await wait(800);
check("late webhook + extra polls don't alert twice", alerts().filter((m) => m.id === A.body.id).length === 1);
check("QR no longer served after payment", (await fetch(`${BASE}/api/donation/${A.body.id}/qr`)).status === 404);

// ---- B: confirmed by webhook only (donor closed the page)
const B = await donate({ name: "webhook-only" });
const chargeB = await chargeFor(B.body.id);
await omise("POST", `/charges/${chargeB.id}/mark_as_paid`);
{
  const r = await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.complete", data: { object: "charge", id: chargeB.id } }) });
  await wait(1000);
  check("webhook alone confirms payment", r.status === 200 && alerts().some((m) => m.id === B.body.id));
}

// ---- C: payment fails
const C = await donate({});
const chargeC = await chargeFor(C.body.id);
await omise("POST", `/charges/${chargeC.id}/mark_as_failed`);
check("failed payment -> expired, no alert", (await waitStatus(C.body.id, "expired")) === "expired" && !alerts().some((m) => m.id === C.body.id));

// ---- TrueMoney
{
  const phone = await donate({ method: "truemoney", mobile: true });
  check("TrueMoney on phone -> redirect to Omise/TrueMoney app", phone.status === 200 && phone.body.kind === "redirect" && phone.body.url.startsWith("https://pay.omise.co/"), JSON.stringify(phone.body));
  const desk = await donate({ method: "truemoney" });
  check("TrueMoney on computer -> TrueMoney QR", desk.status === 200 && desk.body.kind === "qr" && desk.body.method === "truemoney");
  const qr = await fetch(`${BASE}/api/donation/${desk.body.id}/qr`);
  check("TrueMoney QR image served", qr.status === 200);
  // Omise keeps the TrueMoney app link payable for days, longer than our 15-min
  // timer. Simulate our cleanup expiring it, then a late genuine payment.
  const ch = await chargeFor(phone.body.id);
  execSync(`npx --yes wrangler@4 d1 execute stream-donate --local --command "UPDATE donations SET status='expired', has_voice=0 WHERE id='${phone.body.id}'"`,
    { cwd: new URL("..", import.meta.url), stdio: "ignore" });
  check("donation marked expired by our timer", (await status(phone.body.id)) === "expired");
  await omise("POST", `/charges/${ch.id}/mark_as_paid`);
  await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.complete", data: { object: "charge", id: ch.id } }) });
  await wait(1000);
  check("late genuine payment still reaches the screen", alerts().some((m) => m.id === phone.body.id) && (await status(phone.body.id)) === "paid");
}

// ---- Mobile Banking (phone only: Omise sends the donor into the bank's app)
{
  const fdFor = (bank, mobile) => { const fd = donateForm({ method: "mobile_banking", mobile }); if (bank) fd.append("bank", bank); return fd; };
  const desk = await post(fdFor("scb", false));
  check("Mobile Banking refused on computer", desk.status === 400);
  const nobank = await post(fdFor("", true));
  check("Mobile Banking needs a known bank", nobank.status === 400 && (await post(fdFor("evilbank", true))).status === 400
    && (await post(fdFor("bbl", true))).status === 400);
  for (const bank of ["kbank", "scb", "ktb"]) {
    const r = await post(fdFor(bank, true));
    const b = await r.json();
    const ch = r.status === 200 ? await chargeFor(b.id) : null;
    check(`Mobile Banking ${bank} -> redirect to bank app flow`, r.status === 200 && b.kind === "redirect" && b.url.startsWith("https://pay.omise.co/")
      && ch?.source?.type === `mobile_banking_${bank}`, JSON.stringify(b).slice(0, 100));
    if (bank === "kbank" && ch) {
      await omise("POST", `/charges/${ch.id}/mark_as_paid`);
      await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.complete", data: { object: "charge", id: ch.id } }) });
      await wait(1000);
      check("Mobile Banking payment reaches the screen", (await status(b.id)) === "paid" && alerts().some((m) => m.id === b.id));
    }
  }
}

// ---- voice access
{
  const ok = await fetch(`${BASE}/api/voice/${A.body.id}?t=${encodeURIComponent(TOKEN)}`);
  check("voice served to overlay token", ok.status === 200 && ok.headers.get("content-type") === "audio/webm");
  check("voice refused without token", (await fetch(`${BASE}/api/voice/${A.body.id}?t=nope`)).status === 401);
  check("voice refused with the raw key in the URL", (await fetch(`${BASE}/api/voice/${A.body.id}?key=${encodeURIComponent(vars.OVERLAY_KEY)}`)).status === 401);
}

// ---- admin
{
  check("admin list refuses without key", (await fetch(BASE + "/api/admin/donations")).status === 401);
  const auth = { Authorization: "Bearer " + vars.ADMIN_KEY };
  const list = await (await fetch(BASE + "/api/admin/donations", { headers: auth })).json();
  check("admin list shows paid donations only", list.donations.some((d) => d.id === A.body.id) && !list.donations.some((d) => d.id === C.body.id));
  const t = await (await fetch(BASE + "/api/admin/test", { method: "POST", headers: auth })).json();
  // >= 1: OBS (or another open overlay) may be connected alongside the test socket.
  await new Promise((r) => setTimeout(r, 500));
  check("admin test alert reaches the overlay", t.overlays >= 1 && inbox.some((m) => m.type === "donation" && m.id === "test"));
  await fetch(BASE + "/api/admin/skip", { method: "POST", headers: auth });
  await wait(500);
  check("skip message delivered", inbox.some((m) => m.type === "skip"));
}

// ---- bank logos
{
  const r = await fetch(BASE + "/static/banks/kbank.png");
  check("bank logo served as PNG", r.status === 200 && r.headers.get("content-type") === "image/png");
  check("removed banks have no logo", (await fetch(BASE + "/static/banks/bbl.png")).status === 404);
}

// ---- admin settings (profile picture, stream name, minimum) — restored afterwards
{
  const auth = { Authorization: "Bearer " + vars.ADMIN_KEY };
  const json = { ...auth, "Content-Type": "application/json" };
  const cfg = async () => (await fetch(BASE + "/api/config")).json();
  const save = (body) => fetch(BASE + "/api/admin/settings", { method: "POST", headers: json, body: JSON.stringify(body) });
  const putAvatar = (bytes, type = "image/png") =>
    fetch(BASE + "/api/admin/avatar", { method: "PUT", headers: { ...auth, "Content-Type": type }, body: bytes });

  check("settings refuse without key",
    (await fetch(BASE + "/api/admin/settings")).status === 401
    && (await fetch(BASE + "/api/admin/settings", { method: "POST", body: "{}" })).status === 401
    && (await fetch(BASE + "/api/admin/avatar", { method: "PUT", body: new Uint8Array(20) })).status === 401
    && (await fetch(BASE + "/api/admin/avatar", { method: "DELETE" })).status === 401);

  const before = await (await fetch(BASE + "/api/admin/settings", { headers: auth })).json();
  const r1 = await save({ streamer_name: "  ช่องทดสอบ‮ ", min_amount: 50 });
  const c1 = await cfg();
  check("saved name and minimum show on the donate page", r1.status === 200 && c1.streamer_name === "ช่องทดสอบ" && c1.min_amount === 50,
    JSON.stringify([c1.streamer_name, c1.min_amount]));
  check("quick-pick amounts respect the new minimum", c1.presets.length > 0 && c1.presets.every((p) => p >= 50), String(c1.presets));
  const low = await post(donateForm({ amount: "30" }));
  check("donation below the new minimum refused", low.status === 400);
  check("minimum below Omise's ฿20 refused", (await save({ streamer_name: "x", min_amount: 5 })).status === 400);
  check("minimum above maximum refused", (await save({ streamer_name: "x", min_amount: 99_999_999 })).status === 400);
  check("empty stream name refused", (await save({ streamer_name: "   ", min_amount: 50 })).status === 400);
  check("non-number minimum refused", (await save({ streamer_name: "x", min_amount: "50; DROP" })).status === 400);

  const png = fs.readFileSync(new URL("../public/banks/scb.png", import.meta.url));
  check("SVG avatar refused", (await putAvatar(new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"/>'), "image/svg+xml")).status === 400);
  check("oversized avatar refused", (await putAvatar(new Uint8Array(300 * 1024))).status === 413);
  const up = await putAvatar(png);
  const c2 = await cfg();
  const img = c2.avatar_url ? await fetch(BASE + c2.avatar_url) : null;
  const got = img ? Buffer.from(await img.arrayBuffer()) : Buffer.alloc(0);
  check("avatar uploaded and served", up.status === 200 && img?.status === 200 && img.headers.get("content-type") === "image/png"
    && img.headers.get("x-content-type-options") === "nosniff" && got.equals(png));
  const del = await fetch(BASE + "/api/admin/avatar", { method: "DELETE", headers: auth });
  check("avatar removed", del.status === 200 && (await cfg()).avatar_url === null && (await fetch(BASE + "/api/avatar")).status === 404);

  await save({ streamer_name: before.streamer_name, min_amount: before.min_amount });
  if (before.avatar_url) console.log("note: an avatar existed before the test and was removed");

  // Banned words: hidden on screen (also on replay), kept in the admin list.
  const rb = await save({ banned_words: ["คำหยาบ", " Bad ", "bad", "  ", "x".repeat(80)] });
  const sb = await rb.json();
  check("banned words saved, trimmed and de-duplicated", rb.status === 200
    && JSON.stringify(sb.banned_words) === JSON.stringify(["คำหยาบ", "Bad", "x".repeat(50)]), JSON.stringify(sb.banned_words));
  check("too many banned words refused", (await save({ banned_words: Array.from({ length: 301 }, (_, i) => "w" + i) })).status === 400);
  const D = await donate({ name: "b a d guy", message: "นี่คือคำ หยาบ นะ", method: "promptpay" });
  const chD = await chargeFor(D.body.id);
  await omise("POST", `/charges/${chD.id}/mark_as_paid`);
  await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.complete", data: { object: "charge", id: chD.id } }) });
  await wait(1000);
  const aD = alerts().find((m) => m.id === D.body.id);
  check("banned words hidden on the stream alert", aD?.name === "*** guy" && aD?.message === "นี่คือ*** นะ", JSON.stringify([aD?.name, aD?.message]));
  const listD = await (await fetch(BASE + "/api/admin/donations", { headers: auth })).json();
  check("admin list keeps the original text", listD.donations.some((d) => d.id === D.body.id && d.message === "นี่คือคำ หยาบ นะ"));
  await save({ banned_words: [] });
  inbox.length = 0;
  await fetch(BASE + "/api/admin/replay", { method: "POST", headers: json, body: JSON.stringify({ id: D.body.id }) });
  await wait(500);
  check("replay uses the current list (word removed -> shown again)", alerts().some((m) => m.id === D.body.id && m.message === "นี่คือคำ หยาบ นะ"));
  await save({ banned_words: before.banned_words });

  // Voice messages switched off.
  await save({ voice_enabled: false });
  check("config tells the page voice is off", (await cfg()).voice_enabled === false);
  check("voice clip refused while voice is off", (await post(donateForm({ voice: webm }))).status === 400);
  check("text donation still works while voice is off", (await post(donateForm({ message: "hi" }))).status === 200);
  check("overlay can't fetch clips while voice is off",
    (await fetch(`${BASE}/api/voice/${A.body.id}?t=${encodeURIComponent(TOKEN)}`)).status === 404);
  inbox.length = 0;
  await fetch(BASE + "/api/admin/replay", { method: "POST", headers: json, body: JSON.stringify({ id: A.body.id }) });
  await wait(500);
  check("replayed voice donation plays without its clip", alerts().some((m) => m.id === A.body.id && m.voice === false));
  await save({ voice_enabled: before.voice_enabled });
  check("voice back on after test", (await cfg()).voice_enabled === before.voice_enabled);
}

// ---- webhook hardening
{
  // Only charge.complete is acted on.
  const E = await donate({ name: "event-filter" });
  const chE = await chargeFor(E.body.id);
  await omise("POST", `/charges/${chE.id}/mark_as_paid`);
  const r = await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.create", data: { object: "charge", id: chE.id } }) });
  check("webhook ignores events other than charge.complete", r.status === 200 && (await r.json()).ignored === true);

  // Replaying a known charge id: one Omise look-up per interval, not one per request.
  const t0 = Date.now();
  const burst = await Promise.all(Array.from({ length: 6 }, () =>
    fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.complete", data: { object: "charge", id: chE.id } }) })));
  const row = JSON.parse(execSync(`npx --yes wrangler@4 d1 execute stream-donate --local --json --command "SELECT status FROM donations WHERE id='${E.body.id}'"`,
    { cwd: new URL("..", import.meta.url), encoding: "utf8" }))[0].results[0];
  check("webhook burst for one charge still settles once", burst.every((x) => x.status === 200) && row.status === "paid"
    && alerts().filter((m) => m.id === E.body.id).length === 1, `${Date.now() - t0} ms`);

  // Charge id not saved yet (e.g. a D1 error right after create_charge): the
  // webhook matches by the donation id in the charge's metadata, after Omise confirms.
  const F = await donate({ name: "metadata-match" });
  const chF = await chargeFor(F.body.id);
  execSync(`npx --yes wrangler@4 d1 execute stream-donate --local --command "UPDATE donations SET charge_id=NULL WHERE id='${F.body.id}'"`,
    { cwd: new URL("..", import.meta.url), stdio: "ignore" });
  await omise("POST", `/charges/${chF.id}/mark_as_paid`);
  const forged = await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.complete", data: { object: "charge", id: chE.id, metadata: { donation_id: F.body.id } } }) });
  check("metadata fallback refuses another donation's charge", forged.status === 200 && (await status(F.body.id)) === "pending");
  await wait(3200);
  await fetch(BASE + "/webhook/omise", { method: "POST", body: JSON.stringify({ key: "charge.complete", data: { object: "charge", id: chF.id, metadata: { donation_id: F.body.id } } }) });
  await wait(800);
  check("webhook matches a charge whose id wasn't saved yet", (await status(F.body.id)) === "paid" && alerts().some((m) => m.id === F.body.id));
}

// ---- admin: lists by status, re-check with Omise
{
  const auth = { Authorization: "Bearer " + vars.ADMIN_KEY };
  const json = { ...auth, "Content-Type": "application/json" };
  const G = await donate({ name: "recheck-me" });
  const chG = await chargeFor(G.body.id);
  const pend = await (await fetch(BASE + "/api/admin/donations?status=pending", { headers: auth })).json();
  check("admin lists pending donations", pend.donations.some((d) => d.id === G.body.id) && pend.donations.every((d) => d.status === "pending"));
  const exp = await (await fetch(BASE + "/api/admin/donations?status=expired", { headers: auth })).json();
  check("admin lists failed/expired donations", exp.donations.some((d) => d.id === C.body.id) && exp.donations.every((d) => d.status === "expired"));
  const page1 = await (await fetch(BASE + "/api/admin/donations?status=paid", { headers: auth })).json();
  check("admin list has a paging cursor field", "next" in page1);
  await omise("POST", `/charges/${chG.id}/mark_as_paid`);
  await wait(3200); // the donate call's poll slot
  const rc = await fetch(BASE + "/api/admin/recheck", { method: "POST", headers: json, body: JSON.stringify({ id: G.body.id }) });
  const rcBody = await rc.json();
  await wait(500);
  check("admin re-check confirms a paid donation and alerts", rc.status === 200 && rcBody.status === "paid" && alerts().some((m) => m.id === G.body.id), JSON.stringify(rcBody));
  check("re-check refuses without key", (await fetch(BASE + "/api/admin/recheck", { method: "POST", body: JSON.stringify({ id: G.body.id }) })).status === 401);

  // Banned words: add/remove edit the list instead of replacing it.
  const before = (await (await fetch(BASE + "/api/admin/settings", { headers: auth })).json()).banned_words;
  const save = (b) => fetch(BASE + "/api/admin/settings", { method: "POST", headers: json, body: JSON.stringify(b) }).then((r) => r.json());
  await save({ banned_words: ["one"] });
  await Promise.all([save({ banned_add: ["two"] }), save({ banned_add: ["three"] })]);
  let now = (await save({})).banned_words;
  check("banned_add from two tabs keeps both words", ["one", "two", "three"].every((w) => now.includes(w)), JSON.stringify(now));
  now = (await save({ banned_remove: ["TWO"] })).banned_words;
  check("banned_remove removes only that word", !now.includes("two") && now.includes("one") && now.includes("three"), JSON.stringify(now));
  await save({ banned_words: before });
}

// ---- rate limits (fixed IP)
{
  const ip = { "CF-Connecting-IP": "203.0.113.77" };
  const codes = [];
  for (let i = 0; i < 12; i++) {
    const fd = donateForm({ amount: "1" });
    codes.push((await fetch(BASE + "/api/donate", { method: "POST", body: fd, headers: { ...ip, Origin: vars.PUBLIC_URL } })).status);
  }
  check("donate is rate limited per IP", codes.slice(0, 10).every((c) => c === 400) && codes.slice(10).every((c) => c === 429), codes.join(","));
  const tries = [];
  for (let i = 0; i < 42; i++) tries.push((await fetch(BASE + "/api/overlay/token", { method: "POST", headers: { ...ip, "Content-Type": "application/json" }, body: '{"key":"guess"}' })).status);
  check("key guessing is rate limited per IP", tries.includes(429) && tries.indexOf(429) >= 40, `first 429 at ${tries.indexOf(429)}`);
}

ws.close();
console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
