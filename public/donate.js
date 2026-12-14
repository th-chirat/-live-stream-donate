"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const form = $("donate-form");
  const payBtn = $("pay");
  const errorBox = $("error");
  const amountInput = $("amount");
  const nameInput = $("name");
  const msgInput = $("message");

  let cfg = null;
  let amount = 0;
  let turnstileToken = "";
  let turnstileId = null;
  let voiceBlob = null;
  const baht = (n) => "฿" + Number(n).toLocaleString("th-TH");

  // ---------------------------------------------------------------- config
  fetch("/api/config")
    .then((r) => r.json())
    .then((c) => {
      cfg = c;
      document.title = "สนับสนุน " + c.streamer_name;
      $("streamer-name").textContent = c.streamer_name;
      $("avatar").textContent = (c.streamer_name.trim()[0] || "S").toUpperCase();
      if (c.avatar_url && c.avatar_url.startsWith("/api/avatar?")) {
        const img = new Image();
        img.alt = "";
        img.onload = () => $("avatar").replaceChildren(img);
        img.src = c.avatar_url;
      }
      $("tagline").textContent = c.tagline || "สนับสนุน " + c.streamer_name;
      $("amount-hint").textContent = `ขั้นต่ำ ${baht(c.min_amount)} · สูงสุด ${baht(c.max_amount)}`;
      $("rec-limit").textContent = `สูงสุด ${c.max_voice_seconds} วินาที`;
      // The streamer can switch voice messages off from /admin.
      if (c.voice_enabled === false) {
        document.querySelector(".seg").hidden = true;
        voiceBlob = null;
        setMode("text");
      }
      buildChips(c.presets);
      setAmount(c.presets[Math.min(2, c.presets.length - 1)] || c.min_amount);
      loadTurnstile(c.turnstile_site_key);
    })
    .catch(() => showError("โหลดหน้าไม่สำเร็จ กรุณารีเฟรช"));

  // ---------------------------------------------------------------- amount
  function buildChips(presets) {
    const wrap = $("chips");
    for (const p of presets) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "chip";
      b.setAttribute("role", "radio");
      b.dataset.value = String(p);
      b.textContent = baht(p);
      b.addEventListener("click", () => { amountInput.value = ""; setAmount(p); });
      wrap.appendChild(b);
    }
  }

  function setAmount(n) {
    amount = Number.isFinite(n) ? Math.floor(n) : 0;
    for (const c of document.querySelectorAll(".chip")) {
      c.setAttribute("aria-checked", String(Number(c.dataset.value) === amount && !amountInput.value));
    }
    $("total").textContent = baht(amount);
    $("pv-amount").textContent = baht(amount);
    payBtn.textContent = amount > 0 ? `สนับสนุน ${baht(amount)}` : "สนับสนุน";
    validate();
  }

  amountInput.addEventListener("input", () => {
    amountInput.value = amountInput.value.replace(/\D/g, "").slice(0, 7);
    setAmount(amountInput.value ? parseInt(amountInput.value, 10) : 0);
  });

  function amountOk() {
    return cfg && amount >= cfg.min_amount && amount <= cfg.max_amount;
  }

  function validate() {
    const hint = $("amount-hint");
    if (cfg && amount && !amountOk()) {
      hint.classList.add("error-text");
    } else {
      hint.classList.remove("error-text");
    }
    payBtn.disabled = !(amountOk() && turnstileToken);
  }

  // ---------------------------------------------------------------- payment method
  // Mobile Banking opens the bank's app, so it only works on the phone itself.
  // On a computer it is shown disabled; PromptPay's QR works with any bank app.
  const mbInput = form.querySelector("input[value=mobile_banking]");
  if (!isMobile()) {
    mbInput.disabled = true;
    $("mb-note").hidden = false;
    $("method-mb").title = "ใช้ได้บนมือถือ บนคอมพิวเตอร์เลือกพร้อมเพย์แล้วสแกนด้วยแอปธนาคาร";
  }
  const methodValue = () => form.querySelector("input[name=method]:checked").value;
  const bankValue = () => form.querySelector("input[name=bank]:checked")?.value || "";
  form.querySelectorAll("input[name=method]").forEach((el) =>
    el.addEventListener("change", () => { $("banks").hidden = methodValue() !== "mobile_banking"; }));

  // ---------------------------------------------------------------- text OR voice
  // A donation carries either a typed message or a voice clip, never both.
  let mode = "text";
  for (const b of document.querySelectorAll(".seg-btn")) {
    b.addEventListener("click", () => setMode(b.dataset.mode));
  }
  function setMode(m) {
    mode = m === "voice" ? "voice" : "text";
    for (const b of document.querySelectorAll(".seg-btn")) {
      b.setAttribute("aria-checked", String(b.dataset.mode === mode));
    }
    $("text-panel").hidden = mode !== "text";
    $("voice-panel").hidden = mode !== "voice";
    renderPreview();
  }

  // ---------------------------------------------------------------- preview
  function renderPreview() {
    const n = nameInput.value.trim();
    const m = mode === "text" ? msgInput.value.trim() : "";
    $("pv-name").textContent = n || "ผู้ไม่ประสงค์ออกนาม";
    const pm = $("pv-msg");
    pm.hidden = mode === "voice";
    pm.textContent = m || "ข้อความของคุณจะแสดงตรงนี้";
    pm.classList.toggle("placeholder", !m);
    $("pv-voice").hidden = !(mode === "voice" && voiceBlob);
    $("count").textContent = String([...msgInput.value].length);
  }
  nameInput.addEventListener("input", renderPreview);
  msgInput.addEventListener("input", renderPreview);
  renderPreview();

  // ---------------------------------------------------------------- turnstile
  function loadTurnstile(siteKey) {
    if (!siteKey) return showError("ยังไม่ได้ตั้งค่า Turnstile");
    window.onTurnstileLoad = () => renderTurnstile(siteKey);
    // Re-draw the widget in the new colours when the viewer switches theme.
    document.addEventListener("themechange", () => {
      if (!window.turnstile || turnstileId === null) return;
      window.turnstile.remove(turnstileId);
      turnstileId = null;
      turnstileToken = "";
      validate();
      renderTurnstile(siteKey);
    });
    const blocked = () => {
      if (turnstileId !== null) return;
      showError("โหลดระบบยืนยันว่าไม่ใช่บอทไม่สำเร็จ ถ้าเปิดตัวบล็อกโฆษณาอยู่ ให้ปิดสำหรับเว็บนี้ แล้วรีเฟรชหน้า");
    };
    const s = document.createElement("script");
    s.src = "https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit&onload=onTurnstileLoad";
    s.async = true;
    s.onerror = blocked;
    document.head.appendChild(s);
    setTimeout(blocked, 15000); // loaded but never rendered (e.g. blocked mid-way)
  }

  function renderTurnstile(siteKey) {
    turnstileId = window.turnstile.render("#turnstile", {
      sitekey: siteKey,
      language: "th",
      theme: document.documentElement.dataset.theme === "dark" ? "dark" : "light",
      callback: (t) => { turnstileToken = t; validate(); },
      "expired-callback": () => { turnstileToken = ""; validate(); },
      "error-callback": () => {
        turnstileToken = "";
        validate();
        showError("ยืนยันว่าไม่ใช่บอทไม่สำเร็จ กรุณารีเฟรชหน้าแล้วลองใหม่");
      },
    });
  }

  // ---------------------------------------------------------------- recorder
  const recorderEl = $("recorder");
  const recHint = $("rec-hint");
  let mediaRecorder = null;
  let chunks = [];
  let timer = null;
  let startedAt = 0;
  let audioCtx = null;
  let previewAudio = null;
  let previewUrl = null;

  const fmt = (s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;

  function pickMime() {
    const options = ["audio/webm;codecs=opus", "audio/ogg;codecs=opus", "audio/mp4", "audio/webm"];
    return options.find((t) => window.MediaRecorder && MediaRecorder.isTypeSupported(t)) || "";
  }

  $("rec-start").addEventListener("click", async () => {
    recHint.textContent = "";
    recHint.classList.remove("error-text");
    if (!navigator.mediaDevices || !window.MediaRecorder) {
      recHint.textContent = "เบราว์เซอร์นี้ไม่รองรับการอัดเสียง";
      return;
    }
    let stream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({
        audio: { echoCancellation: true, noiseSuppression: true, channelCount: 1 },
      });
    } catch {
      recHint.textContent = "ไม่ได้รับอนุญาตให้ใช้ไมโครโฟน";
      recHint.classList.add("error-text");
      return;
    }
    const mime = pickMime();
    mediaRecorder = new MediaRecorder(stream, mime ? { mimeType: mime, audioBitsPerSecond: 48000 } : undefined);
    chunks = [];
    mediaRecorder.ondataavailable = (e) => e.data.size && chunks.push(e.data);
    mediaRecorder.onstop = () => finishRecording(stream);
    mediaRecorder.start(250);
    startedAt = performance.now();
    recorderEl.dataset.state = "recording";
    startMeter(stream);
    timer = setInterval(() => {
      const sec = (performance.now() - startedAt) / 1000;
      $("rec-time").textContent = fmt(sec);
      if (sec >= cfg.max_voice_seconds) stopRecording();
    }, 100);
  });

  function startMeter(stream) {
    try {
      audioCtx = new AudioContext();
      const src = audioCtx.createMediaStreamSource(stream);
      const an = audioCtx.createAnalyser();
      an.fftSize = 256;
      src.connect(an);
      const data = new Uint8Array(an.frequencyBinCount);
      const bar = $("rec-meter");
      const tick = () => {
        if (recorderEl.dataset.state !== "recording") return;
        an.getByteTimeDomainData(data);
        let peak = 0;
        for (const v of data) peak = Math.max(peak, Math.abs(v - 128));
        bar.style.width = Math.min(100, (peak / 128) * 160) + "%";
        requestAnimationFrame(tick);
      };
      tick();
    } catch { /* meter is cosmetic */ }
  }

  function stopRecording() {
    clearInterval(timer);
    if (mediaRecorder && mediaRecorder.state !== "inactive") mediaRecorder.stop();
  }
  $("rec-stop").addEventListener("click", stopRecording);

  function finishRecording(stream) {
    stream.getTracks().forEach((t) => t.stop());
    if (audioCtx) { audioCtx.close(); audioCtx = null; }
    const seconds = (performance.now() - startedAt) / 1000;
    const blob = new Blob(chunks, { type: mediaRecorder.mimeType || "audio/webm" });
    if (seconds < 0.7 || blob.size === 0) {
      return resetVoice("เสียงสั้นเกินไป ลองอัดใหม่");
    }
    if (blob.size > cfg.max_voice_bytes) {
      return resetVoice("ไฟล์เสียงใหญ่เกินไป ลองอัดให้สั้นลง");
    }
    voiceBlob = blob;
    if (previewUrl) URL.revokeObjectURL(previewUrl);
    previewUrl = URL.createObjectURL(blob);
    previewAudio = new Audio(previewUrl);
    previewAudio.onended = () => $("rec-play").classList.remove("playing");
    $("rec-len").textContent = fmt(Math.min(seconds, cfg.max_voice_seconds));
    recorderEl.dataset.state = "done";
    renderPreview();
  }

  function resetVoice(msg) {
    voiceBlob = null;
    if (previewAudio) previewAudio.pause();
    if (previewUrl) URL.revokeObjectURL(previewUrl);
    previewAudio = previewUrl = null;
    recorderEl.dataset.state = "idle";
    $("rec-play").classList.remove("playing");
    renderPreview();
    recHint.textContent = msg || "";
    recHint.classList.toggle("error-text", Boolean(msg));
  }

  $("rec-play").addEventListener("click", () => {
    if (!previewAudio) return;
    const btn = $("rec-play");
    if (previewAudio.paused) {
      previewAudio.currentTime = 0;
      previewAudio.play();
      btn.classList.add("playing");
    } else {
      previewAudio.pause();
      btn.classList.remove("playing");
    }
  });
  $("rec-delete").addEventListener("click", () => resetVoice());

  // ---------------------------------------------------------------- submit
  function showError(msg) {
    errorBox.textContent = msg;
    errorBox.hidden = !msg;
  }

  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    showError("");
    if (!amountOk()) return showError(`กรุณาระบุจำนวนเงิน ${baht(cfg.min_amount)} - ${baht(cfg.max_amount)}`);
    if (!turnstileToken) return showError("กรุณายืนยันว่าไม่ใช่บอท");

    const method = methodValue();
    if (method === "mobile_banking" && !bankValue()) return showError("กรุณาเลือกธนาคาร");
    const fd = new FormData();
    fd.append("amount", String(amount));
    fd.append("name", nameInput.value);
    if (mode === "voice" && !voiceBlob) return showError("กรุณาอัดเสียงก่อน หรือเปลี่ยนเป็นพิมพ์ข้อความ");
    fd.append("message", mode === "text" ? msgInput.value : "");
    fd.append("method", method);
    if (method === "mobile_banking") fd.append("bank", bankValue());
    fd.append("mobile", isMobile() ? "1" : "0");
    fd.append("cf-turnstile-response", turnstileToken);
    if (mode === "voice") fd.append("voice", voiceBlob, "voice");

    payBtn.disabled = true;
    payBtn.classList.add("loading");
    payBtn.textContent = "กำลังสร้างรายการ…";
    try {
      const r = await fetch("/api/donate", { method: "POST", body: fd, credentials: "same-origin" });
      const data = await r.json().catch(() => ({}));
      if (!r.ok || typeof data.id !== "string") throw new Error(data.error || "เกิดข้อผิดพลาด กรุณาลองใหม่");
      if (data.kind === "redirect") {
        if (!safeRedirect(data.url, method)) throw new Error("เกิดข้อผิดพลาด กรุณาลองใหม่");
        payBtn.textContent = method === "mobile_banking" ? "กำลังเปิดแอปธนาคาร…" : "กำลังเปิดแอป TrueMoney…";
        window.location.assign(data.url);
        return;
      }
      showPay(data);
    } catch (err) {
      showError(err.message);
    }
    payBtn.classList.remove("loading");
    setAmount(amount);
    // Turnstile tokens are single-use.
    turnstileToken = "";
    if (window.turnstile && turnstileId !== null) window.turnstile.reset(turnstileId);
    validate();
  });

  // Mirrors omise::safe_redirect on the server: Omise's page, or (Mobile
  // Banking only) a bank-app deep link such as scbeasy://… — never web/script URLs.
  function safeRedirect(url, method) {
    if (typeof url !== "string") return false;
    if (url.startsWith("https://pay.omise.co/")) return true;
    if (method !== "mobile_banking") return false;
    const m = /^([a-z][a-z0-9+.-]{1,39}):\/\/\S+$/i.exec(url);
    return !!m && !["http", "https", "javascript", "data", "file", "blob", "vbscript", "ftp", "ws", "wss"].includes(m[1].toLowerCase());
  }

  // A phone or tablet that can open a bank / TrueMoney app. Screen size and
  // touch alone are not enough: a touchscreen Windows laptop has no bank app.
  function isMobile() {
    if (navigator.userAgentData && typeof navigator.userAgentData.mobile === "boolean" &&
        navigator.userAgentData.mobile) return true;
    const ua = navigator.userAgent;
    if (/Android|iPhone|iPad|iPod/i.test(ua)) return true;
    // iPadOS reports itself as a Mac; a real Mac has no multi-touch screen.
    return /Macintosh/.test(ua) && navigator.maxTouchPoints > 1;
  }

  // ---------------------------------------------------------------- pay view
  const views = { form, pay: $("payview"), done: $("done-view"), expired: $("expired-view") };
  let poll = null;
  let tick = null;
  let current = null;

  function show(name) {
    for (const [k, el] of Object.entries(views)) el.hidden = k !== name;
    // On phones the summary sits above; jump straight to the QR / result.
    if (innerWidth < 860 && name !== "form") views[name].scrollIntoView({ behavior: "smooth", block: "start" });
    else window.scrollTo({ top: 0, behavior: "smooth" });
  }

  function showPay(d) {
    current = d;
    const tm = d.method === "truemoney";
    $("pay-title").textContent = tm ? "สแกนด้วยแอป TrueMoney" : "สแกนจ่ายด้วยพร้อมเพย์";
    $("pay-amount").textContent = baht(d.amount);
    $("pay-steps").textContent = tm
      ? "เปิดแอป TrueMoney Wallet กดสแกน แล้วสแกน QR นี้"
      : "เปิดแอปธนาคารใดก็ได้ เลือกสแกนจ่าย แล้วสแกน QR นี้ (บนมือถือ กดบันทึกรูป QR แล้วเลือกรูปจากแอปธนาคาร)";
    $("pay-status").textContent = "รอการชำระเงิน…";
    const img = $("qr");
    img.hidden = true;
    $("qr-loading").hidden = false;
    $("qr-loading").textContent = "กำลังโหลด QR…";
    img.onload = () => { img.hidden = false; $("qr-loading").hidden = true; };
    img.onerror = () => { $("qr-loading").textContent = "โหลด QR ไม่สำเร็จ กรุณากดยกเลิกแล้วลองใหม่"; };
    img.src = `/api/donation/${d.id}/qr`;
    show("pay");

    const left = () => Math.max(0, Math.round((d.expires_at - Date.now()) / 1000));
    const render = () => { $("countdown").textContent = fmt(left()); };
    render();
    clearInterval(tick);
    tick = setInterval(render, 1000);
    clearInterval(poll);
    poll = setInterval(check, 3000);
  }

  async function check() {
    if (!current || document.hidden) return;
    try {
      const r = await fetch(`/api/donation/${current.id}/status`, { cache: "no-store" });
      const { status } = await r.json();
      if (status === "paid") return finish("done");
      if (status === "expired") return finish("expired");
    } catch { /* keep polling */ }
    // A minute after expiry with no payment: stop waiting.
    if (Date.now() > current.expires_at + 60000) finish("expired");
  }

  function finish(view) {
    clearInterval(poll);
    clearInterval(tick);
    current = null;
    $("qr").removeAttribute("src");
    show(view);
  }

  document.addEventListener("visibilitychange", () => { if (!document.hidden) check(); });

  $("pay-cancel").addEventListener("click", async () => {
    if (!current) return show("form");
    if (!confirm("ยกเลิกรายการนี้?\nถ้าสแกนจ่ายไปแล้ว ไม่ต้องห่วง ข้อความจะยังขึ้นจอตามปกติ")) return;
    // One last look, in case the payment landed a moment ago.
    try {
      const r = await fetch(`/api/donation/${current.id}/status`, { cache: "no-store" });
      if ((await r.json()).status === "paid") return finish("done");
    } catch { /* treat as unpaid */ }
    // The unpaid QR simply expires; nothing is charged.
    clearInterval(poll);
    clearInterval(tick);
    current = null;
    $("qr").removeAttribute("src");
    show("form");
  });

  const restart = () => { showError(""); show("form"); };
  $("retry").addEventListener("click", restart);
  $("again").addEventListener("click", () => {
    msgInput.value = "";
    resetVoice();
    renderPreview();
    restart();
  });

  // Bank apps import QR codes from the photo gallery, which needs a PNG.
  $("qr-save").addEventListener("click", () => {
    const img = $("qr");
    if (!img.naturalWidth) return;
    const w = 720;
    const h = Math.round((w * img.naturalHeight) / img.naturalWidth);
    const c = document.createElement("canvas");
    c.width = w;
    c.height = h;
    const ctx = c.getContext("2d");
    ctx.fillStyle = "#fff";
    ctx.fillRect(0, 0, w, h);
    ctx.drawImage(img, 0, 0, w, h);
    const a = document.createElement("a");
    a.href = c.toDataURL("image/png");
    a.download = "qr-donate.png";
    document.body.appendChild(a);
    a.click();
    a.remove();
  });
})();
