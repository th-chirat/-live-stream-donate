"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const STORE = "donate-admin-key";
  let key = "";
  let refreshTimer = null;
  let playing = null;

  try { key = sessionStorage.getItem(STORE) || ""; } catch { /* private mode */ }

  async function api(path, opts = {}) {
    const r = await fetch(path, {
      ...opts,
      headers: { Authorization: "Bearer " + key, ...(opts.body ? { "Content-Type": "application/json" } : {}) },
    });
    if (r.status === 401) { logout("รหัสไม่ถูกต้อง"); throw new Error("unauthorized"); }
    if (!r.ok) throw new Error("HTTP " + r.status);
    return r;
  }

  function setStatus(t) { $("status").textContent = t; }

  // ---------------------------------------------------------- login
  $("login").addEventListener("submit", async (e) => {
    e.preventDefault();
    key = $("key").value.trim();
    $("key").value = "";
    await start();
  });

  async function start() {
    if (!key) return;
    try {
      await load();
      try { sessionStorage.setItem(STORE, key); } catch {}
      $("login").hidden = true;
      $("panel").hidden = false;
      clearInterval(refreshTimer);
      refreshTimer = setInterval(() => load().catch(() => {}), 15000);
    } catch { /* handled in api() */ }
  }

  function logout(msg) {
    key = "";
    try { sessionStorage.removeItem(STORE); } catch {}
    clearInterval(refreshTimer);
    $("panel").hidden = true;
    $("login").hidden = false;
    $("login-status").textContent = msg || "";
  }
  $("btn-logout").addEventListener("click", () => logout());

  // ---------------------------------------------------------- list
  async function load() {
    const r = await api("/api/admin/donations");
    const { donations } = await r.json();
    render(donations);
  }

  function render(rows) {
    const list = $("list");
    list.replaceChildren();
    if (!rows.length) {
      const p = document.createElement("p");
      p.className = "empty";
      p.textContent = "ยังไม่มีโดเนท";
      list.appendChild(p);
      return;
    }
    for (const d of rows) {
      const row = el("div", "row");
      const main = el("div", "row-main");
      const top = el("div", "row-top");
      top.append(
        el("span", "row-name", d.name),
        el("span", "row-amount", "฿" + Number(d.amount).toLocaleString("th-TH")),
        el("span", "row-time", new Date(d.paid_at).toLocaleString("th-TH")),
      );
      main.append(top);
      if (d.message) main.append(el("p", "row-msg", d.message));

      const actions = el("div", "row-actions");
      if (d.has_voice) {
        const listen = el("button", "btn", "ฟัง");
        listen.type = "button";
        listen.addEventListener("click", () => listenVoice(d.id, listen));
        actions.append(listen);
      }
      const replay = el("button", "btn", "แสดงซ้ำ");
      replay.type = "button";
      replay.addEventListener("click", async () => {
        await api("/api/admin/replay", { method: "POST", body: JSON.stringify({ id: d.id }) });
        setStatus("ส่งไปที่จอสตรีมแล้ว");
      });
      actions.append(replay);
      row.append(main, actions);
      list.appendChild(row);
    }
  }

  function el(tag, cls, text) {
    const n = document.createElement(tag);
    n.className = cls;
    if (text !== undefined) n.textContent = text;
    return n;
  }

  async function listenVoice(id, btn) {
    if (playing) { playing.pause(); URL.revokeObjectURL(playing.src); playing = null; }
    btn.disabled = true;
    try {
      const r = await api("/api/voice/" + id);
      const url = URL.createObjectURL(await r.blob());
      playing = new Audio(url);
      playing.onended = () => URL.revokeObjectURL(url);
      await playing.play();
    } catch {
      setStatus("เล่นเสียงไม่สำเร็จ (อาจถูกลบตามระยะเวลาเก็บข้อมูลแล้ว)");
    } finally {
      btn.disabled = false;
    }
  }

  // ---------------------------------------------------------- controls
  $("btn-test").addEventListener("click", async () => {
    const r = await api("/api/admin/test", { method: "POST" });
    const { overlays } = await r.json();
    setStatus(overlays ? `ส่งแจ้งเตือนทดสอบไปยัง ${overlays} overlay แล้ว` : "ไม่พบ overlay ที่เชื่อมต่ออยู่ — ตรวจสอบ Browser Source ใน OBS");
  });
  $("btn-skip").addEventListener("click", async () => {
    await api("/api/admin/skip", { method: "POST" });
    setStatus("ข้ามข้อความแล้ว");
  });

  start();
})();
