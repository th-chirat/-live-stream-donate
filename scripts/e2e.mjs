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
const webm = new Uint8Array([0x1a, 0x45, 0xdf, 0xa3, ...new Array(200).fill(7)]);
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
check("donate rejects oversized voice", (await post(donateForm({ voice: new Uint8Array(700_000).fill(1) }))).status === 413);

// ---- overlay websocket
const wsUrl = (k) => BASE.replace("http", "ws") + "/ws?key=" + encodeURIComponent(k);
{
  const bad = await new Promise((res) => {
    const ws = new WebSocket(wsUrl("wrong-key"));
    ws.onopen = () => { ws.close(); res("open"); };
    ws.onerror = () => res("error");
  });
  check("overlay socket rejects wrong key", bad === "error");
}
const ws = new WebSocket(wsUrl(vars.OVERLAY_KEY));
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

// ---- voice access
{
  const ok = await fetch(`${BASE}/api/voice/${A.body.id}?key=${encodeURIComponent(vars.OVERLAY_KEY)}`);
  check("voice served to overlay key", ok.status === 200 && ok.headers.get("content-type") === "audio/webm");
  check("voice refused without key", (await fetch(`${BASE}/api/voice/${A.body.id}?key=nope`)).status === 401);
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

ws.close();
console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
