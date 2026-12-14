"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const STORE = "donate-admin-key";
  let key = "";
  let refreshTimer = null;
  let playing = null;

  try { key = sessionStorage.getItem(STORE) || ""; } catch { /* private mode */ }

  // String bodies are JSON; Blob bodies (the avatar) carry their own type.
  async function api(path, opts = {}) {
    const type = typeof opts.body === "string" ? { "Content-Type": "application/json" }
      : opts.body instanceof Blob ? { "Content-Type": opts.body.type } : {};
    const r = await fetch(path, { ...opts, headers: { Authorization: "Bearer " + key, ...type } });
    if (r.status === 401) { logout("รหัสไม่ถูกต้อง"); throw new Error("unauthorized"); }
    if (!r.ok) {
      let msg = "";
      try { msg = (await r.json()).error || ""; } catch { /* not JSON */ }
      const err = new Error(msg || "HTTP " + r.status);
      err.userMessage = msg;
      throw err;
    }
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
      await loadSettings();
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
  // One tab per status; "โหลดเพิ่ม" pages back in time. The 15 s refresh only
  // reloads the first page, and leaves the list alone once you've paged back.
  let tab = "paid";
  let next = null;
  let paged = false;
  const METHOD = { promptpay: "พร้อมเพย์", truemoney_qr: "TrueMoney", truemoney_jumpapp: "TrueMoney",
    mobile_banking_ktb: "กรุงไทย", mobile_banking_kbank: "กสิกรไทย", mobile_banking_scb: "ไทยพาณิชย์" };

  async function load(more = false) {
    if (!more && paged) return;
    const q = new URLSearchParams({ status: tab });
    if (more && next != null) q.set("before", String(next));
    const r = await api("/api/admin/donations?" + q);
    const data = await r.json();
    next = data.next;
    if (more) paged = true;
    render(data.donations, more);
    $("btn-more").hidden = next == null;
  }

  for (const b of document.querySelectorAll(".tab")) {
    b.addEventListener("click", () => {
      tab = b.dataset.status;
      for (const x of document.querySelectorAll(".tab")) x.setAttribute("aria-selected", String(x === b));
      $("list-hint").hidden = tab === "paid";
      paged = false;
      next = null;
      load().catch(() => {});
    });
  }
  $("btn-more").addEventListener("click", () => load(true).catch(() => {}));

  function render(rows, append) {
    const list = $("list");
    if (!append) list.replaceChildren();
    if (!rows.length && !append) {
      const p = document.createElement("p");
      p.className = "empty";
      p.textContent = tab === "paid" ? "ยังไม่มีโดเนท" : tab === "pending" ? "ไม่มีรายการที่รอจ่าย" : "ไม่มีรายการที่ไม่สำเร็จ";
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
        el("span", "row-time", new Date(d.paid_at || d.created_at).toLocaleString("th-TH")),
        el("span", "row-status", METHOD[d.method] || d.method || ""),
      );
      main.append(top);
      if (d.message) main.append(el("p", "row-msg", d.message));

      const actions = el("div", "row-actions");
      if (d.status !== "paid") {
        const recheck = el("button", "btn", "ตรวจกับ Omise");
        recheck.type = "button";
        recheck.addEventListener("click", async () => {
          recheck.disabled = true;
          try {
            const r = await api("/api/admin/recheck", { method: "POST", body: JSON.stringify({ id: d.id }) });
            const { status } = await r.json();
            setStatus(status === "paid" ? `จ่ายแล้วจริง ส่งขึ้นจอแล้ว (${d.name})`
              : status === "pending" ? "Omise ยังบอกว่ารอจ่าย" : "Omise บอกว่าไม่สำเร็จหรือหมดเวลา ยังไม่มีการตัดเงิน");
            paged = false;
            await load();
          } catch (err) {
            if (err.message !== "unauthorized") setStatus(err.userMessage || "ตรวจไม่สำเร็จ ลองใหม่อีกครั้ง");
          } finally {
            recheck.disabled = false;
          }
        });
        actions.append(recheck);
        row.append(main, actions);
        list.appendChild(row);
        continue;
      }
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

  // ---------------------------------------------------------- settings
  const AVATAR_PX = 256;
  const setMsg = (t, where = "settings-status") => { $(where).textContent = t; };
  const failMsg = (e, fallback) => e.userMessage || fallback;

  async function loadSettings() {
    const s = await (await api("/api/admin/settings")).json();
    showSettings(s);
  }

  function showSettings(s) {
    $("set-name").value = s.streamer_name;
    $("set-name").maxLength = s.max_name_chars;
    $("set-min").value = s.min_amount;
    $("set-min").min = s.min_allowed;
    $("set-min").max = s.max_amount;
    $("set-min-hint").textContent = `ตั้งได้ ฿${s.min_allowed} - ฿${Number(s.max_amount).toLocaleString("th-TH")}`;
    showAvatar(s.avatar_url, s.streamer_name);
    $("set-voice").checked = !!s.voice_enabled;
    banned = Array.isArray(s.banned_words) ? s.banned_words : [];
    banLimits = { words: s.max_banned_words, chars: s.max_banned_chars };
    $("ban-input").maxLength = s.max_banned_chars;
    renderBanned();
  }

  // ---------------------------------------------------------- voice switch
  $("set-voice").addEventListener("change", async () => {
    const on = $("set-voice").checked;
    $("set-voice").disabled = true;
    try {
      const r = await api("/api/admin/settings", { method: "POST", body: JSON.stringify({ voice_enabled: on }) });
      showSettings(await r.json());
      setMsg(on ? "เปิดรับข้อความเสียงแล้ว" : "ปิดรับข้อความเสียงแล้ว", "voice-status");
    } catch (err) {
      $("set-voice").checked = !on;
      if (err.message !== "unauthorized") setMsg(failMsg(err, "บันทึกไม่สำเร็จ ลองใหม่อีกครั้ง"), "voice-status");
    } finally {
      $("set-voice").disabled = false;
    }
  });

  // ---------------------------------------------------------- banned words
  let banned = [];
  let banLimits = { words: 300, chars: 50 };

  function renderBanned() {
    const list = $("ban-list");
    list.replaceChildren();
    if (!banned.length) {
      list.append(el("span", "ban-empty", "ยังไม่มีคำต้องห้าม"));
      return;
    }
    for (const w of banned) {
      const chip = el("span", "ban-chip");
      const del = el("button", "", "×");
      del.type = "button";
      del.setAttribute("aria-label", "ลบคำ " + w);
      del.addEventListener("click", () => saveBanned({ banned_remove: [w] }, `ลบ "${w}" แล้ว`));
      chip.append(el("span", "", w), del);
      list.append(chip);
    }
  }

  // Sends only the change, so two open admin tabs can't undo each other's edits.
  async function saveBanned(change, done) {
    try {
      const r = await api("/api/admin/settings", { method: "POST", body: JSON.stringify(change) });
      showSettings(await r.json());
      setMsg(done, "ban-status");
      return true;
    } catch (err) {
      if (err.message !== "unauthorized") setMsg(failMsg(err, "บันทึกไม่สำเร็จ ลองใหม่อีกครั้ง"), "ban-status");
      return false;
    }
  }

  $("ban-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const words = $("ban-input").value.split(/[,\n]/).map((w) => w.trim()).filter(Boolean);
    if (!words.length) return;
    const fresh = words.filter((w) => !banned.includes(w));
    if (banned.length + fresh.length > banLimits.words) return setMsg(`ใส่คำต้องห้ามได้สูงสุด ${banLimits.words} คำ`, "ban-status");
    if (!fresh.length) { $("ban-input").value = ""; return setMsg("คำนี้มีอยู่แล้ว", "ban-status"); }
    if (await saveBanned({ banned_add: fresh }, `เพิ่มคำต้องห้ามแล้ว ${fresh.length} คำ`)) $("ban-input").value = "";
  });

  function showAvatar(url, name) {
    const box = $("set-avatar");
    box.textContent = (String(name || "").trim()[0] || "S").toUpperCase();
    $("set-avatar-remove").hidden = !url;
    // Only ever our own endpoint.
    if (url && url.startsWith("/api/avatar?")) {
      const img = new Image();
      img.alt = "";
      img.onload = () => box.replaceChildren(img);
      img.src = url;
    }
  }

  $("settings-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const name = $("set-name").value.trim();
    const min = Number($("set-min").value);
    if (!name) return setMsg("กรุณาใส่ชื่อสตรีม");
    if (!Number.isInteger(min) || min < Number($("set-min").min) || min > Number($("set-min").max)) {
      return setMsg("ยอดขั้นต่ำ" + $("set-min-hint").textContent.replace("ตั้งได้", " ต้องอยู่ระหว่าง"));
    }
    $("set-save").disabled = true;
    setMsg("กำลังบันทึก…");
    try {
      const r = await api("/api/admin/settings", {
        method: "POST", body: JSON.stringify({ streamer_name: name, min_amount: min }),
      });
      showSettings(await r.json());
      setMsg("บันทึกแล้ว หน้าโดเนทจะเปลี่ยนภายในไม่กี่วินาที");
    } catch (err) {
      if (err.message !== "unauthorized") setMsg(failMsg(err, "บันทึกไม่สำเร็จ ลองใหม่อีกครั้ง"));
    } finally {
      $("set-save").disabled = false;
    }
  });

  // Enter/Space on the label opens the file picker too (keyboard users).
  $("set-avatar-pick").addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") { e.preventDefault(); $("set-avatar-file").click(); }
  });

  $("set-avatar-file").addEventListener("change", async () => {
    const file = $("set-avatar-file").files[0];
    $("set-avatar-file").value = "";
    if (!file) return;
    if (!/^image\/(png|jpeg|webp)$/.test(file.type)) return setMsg("รองรับเฉพาะรูป PNG, JPEG หรือ WebP");
    setMsg("กำลังอัปโหลดรูป…");
    try {
      const blob = await squareImage(file, AVATAR_PX);
      const r = await api("/api/admin/avatar", { method: "PUT", body: blob });
      showSettings(await r.json());
      setMsg("เปลี่ยนรูปโปรไฟล์แล้ว");
    } catch (err) {
      if (err.message !== "unauthorized") setMsg(failMsg(err, "อัปโหลดรูปไม่สำเร็จ ลองใช้รูปอื่น"));
    }
  });

  $("set-avatar-remove").addEventListener("click", async () => {
    if (!confirm("ลบรูปโปรไฟล์? หน้าโดเนทจะกลับไปแสดงตัวอักษรแรกของชื่อแทน")) return;
    try {
      const r = await api("/api/admin/avatar", { method: "DELETE" });
      showSettings(await r.json());
      setMsg("ลบรูปแล้ว");
    } catch (err) {
      if (err.message !== "unauthorized") setMsg(failMsg(err, "ลบรูปไม่สำเร็จ"));
    }
  });

  // Centre-crop to a square and re-encode. Redrawing on a canvas also drops
  // EXIF data such as where the photo was taken.
  async function squareImage(file, px) {
    const url = URL.createObjectURL(file);
    try {
      const img = new Image();
      img.src = url;
      await img.decode();
      const side = Math.min(img.naturalWidth, img.naturalHeight);
      if (!side) throw new Error("empty image");
      const out = Math.min(px, side);
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = out;
      const ctx = canvas.getContext("2d");
      ctx.imageSmoothingQuality = "high";
      ctx.drawImage(img, (img.naturalWidth - side) / 2, (img.naturalHeight - side) / 2, side, side, 0, 0, out, out);
      const webp = await new Promise((res) => canvas.toBlob(res, "image/webp", 0.85));
      if (webp && webp.type === "image/webp" && webp.size <= 200 * 1024) return webp;
      // No WebP encoder (older Safari): JPEG has no transparency, so paint the
      // transparent parts white instead of letting them turn black.
      const flat = document.createElement("canvas");
      flat.width = flat.height = out;
      const fctx = flat.getContext("2d");
      fctx.fillStyle = "#fff";
      fctx.fillRect(0, 0, out, out);
      fctx.drawImage(canvas, 0, 0);
      const jpeg = await new Promise((res) => flat.toBlob(res, "image/jpeg", 0.85));
      if (jpeg && jpeg.type === "image/jpeg" && jpeg.size <= 200 * 1024) return jpeg;
      throw new Error("too big");
    } finally {
      URL.revokeObjectURL(url);
    }
  }

  start();
})();
