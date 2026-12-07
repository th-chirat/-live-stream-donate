"use strict";
// OBS overlay. URL: /overlay?key=OVERLAY_KEY[&options]
//   pos=top|center|bottom   where the card sits (default top)
//   scale=0.5..2.5          card size (default 1)
//   confetti=0              turn the confetti burst off (default on)
//   tts=0                   don't read alerts aloud (default on)
//   voice=Kore              Google Chirp3-HD voice for the read-out (Kore, Aoede, Charon, Puck, ...)
//   rate=0.6..1.6           reading speed (default 1)
//   demo=1                  show a sample alert every 12 s, for sizing/positioning in OBS
//                           (works without a key; silent unless tts=1)
//   debug=1                 show connection status in the corner
// tts reads "<name> สนับสนุน <amount> บาท" and the text message. The server makes an MP3
// (Google TTS, /api/tts/<id>) so OBS captures it; if that fails it falls back to the
// computer's Thai voice (which OBS does NOT capture). Voice donations play their clip after.
(() => {
  const params = new URLSearchParams(location.search);
  const key = params.get("key") || "";
  const demo = params.get("demo") === "1";
  const tts = demo ? params.get("tts") === "1" : params.get("tts") !== "0";
  const voiceName = /^[A-Za-z]{2,24}$/.test(params.get("voice") || "") ? params.get("voice") : "";
  const rate = Math.min(1.6, Math.max(0.6, Number(params.get("rate")) || 1));
  const scale = Math.min(2.5, Math.max(0.5, Number(params.get("scale")) || 1));
  const confettiOn = params.get("confetti") !== "0";
  const debug = params.get("debug") === "1";
  const pos = ["top", "center", "bottom"].includes(params.get("pos")) ? params.get("pos") : "top";

  const $ = (id) => document.getElementById(id);
  const card = $("alert");
  const statusEl = $("status");
  $("stage").classList.add("pos-" + pos);
  document.documentElement.style.setProperty("--scale", String(scale));

  const MIN_SHOW_MS = 5000; // card stays at least this long
  const MAX_VOICE_MS = 30000;
  const queue = [];
  let busy = false;
  let current = null; // { audio, skip() }

  function status(text) {
    if (!debug) return;
    statusEl.hidden = !text;
    statusEl.textContent = text;
  }

  if (demo) {
    const samples = [
      { name: "ตัวอย่าง ผู้สนับสนุน", amount: 20, message: "สู้ๆ นะครับ ไลฟ์สนุกมาก!" },
      { name: "แฟนคลับตัวจริง", amount: 100, message: "" },
      { name: "สายเปย์", amount: 1000, message: "ข้อความยาวๆ ไว้ทดสอบการตัดบรรทัด ว่าการ์ดยังสวยอยู่ไหมเมื่อมีหลายบรรทัด" },
    ];
    let i = 0;
    const loop = () => {
      if (!busy) enqueue({ ...samples[i++ % samples.length], id: "demo" });
      setTimeout(loop, 12000);
    };
    setTimeout(loop, 600);
    status("โหมดตัวอย่าง (demo)");
  }

  if (!key && !demo) status("ไม่มี key ใน URL");

  // ---------------------------------------------------------- websocket
  let ws = null;
  let backoff = 1000;
  let pingTimer = null;

  function connect() {
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    ws = new WebSocket(`${proto}//${location.host}/ws?key=${encodeURIComponent(key)}`);
    ws.onopen = () => {
      backoff = 1000;
      status("เชื่อมต่อแล้ว");
      clearInterval(pingTimer);
      pingTimer = setInterval(() => ws.readyState === 1 && ws.send("ping"), 30000);
    };
    ws.onmessage = (ev) => {
      if (ev.data === "pong") return;
      let msg;
      try { msg = JSON.parse(ev.data); } catch { return; }
      if (msg.type === "donation") enqueue(msg);
      else if (msg.type === "skip") skipCurrent();
    };
    ws.onclose = () => {
      clearInterval(pingTimer);
      status("หลุดการเชื่อมต่อ กำลังเชื่อมใหม่…");
      setTimeout(connect, backoff);
      backoff = Math.min(backoff * 2, 30000);
    };
    ws.onerror = () => ws.close();
  }
  if (key) connect();

  // ---------------------------------------------------------- queue
  function enqueue(d) {
    if (typeof d.name !== "string" || typeof d.amount !== "number") return;
    queue.push(d);
    if (!busy) next();
  }

  async function next() {
    const d = queue.shift();
    if (!d) { busy = false; return; }
    busy = true;
    await present(d);
    await sleep(900);
    next();
  }

  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  function present(d) {
    return new Promise((resolve) => {
      let finished = false;
      const timers = [];
      let audio = null;
      let ttsAudio = null;

      // Text goes in via textContent only: donor input can never become HTML.
      $("a-amount").textContent = "฿" + Number(d.amount).toLocaleString("th-TH");
      $("a-name").textContent = d.name;
      $("a-message").textContent = d.message || "";
      $("a-voice").hidden = !d.voice;
      card.classList.remove("hide", "show");
      void card.offsetWidth; // restart the entrance + sheen animations
      card.classList.add("show");
      if (confettiOn) setTimeout(() => confetti(d.amount), 180);

      const finish = () => {
        if (finished) return;
        finished = true;
        timers.forEach(clearTimeout);
        for (const a of [audio, ttsAudio]) if (a) { a.pause(); a.removeAttribute("src"); a.load(); }
        if (window.speechSynthesis) speechSynthesis.cancel();
        card.classList.remove("show");
        card.classList.add("hide");
        current = null;
        setTimeout(resolve, 350);
      };
      current = { skip: finish };

      const started = Date.now();
      const endAfterMin = () => {
        if (finished) return;
        const left = Math.max(0, MIN_SHOW_MS - (Date.now() - started));
        timers.push(setTimeout(finish, left + 500));
      };
      // Hard cap so one alert can never block the queue.
      timers.push(setTimeout(finish, MAX_VOICE_MS + 30000));

      // Start downloading the spoken alert now so it's ready when the chime ends.
      const ttsUrl = tts && key && /^([0-9a-f]{32}|test)$/.test(d.id || "")
        ? `/api/tts/${d.id}?key=${encodeURIComponent(key)}${voiceName ? "&voice=" + voiceName : ""}`
        : "";
      if (ttsUrl) {
        ttsAudio = new Audio();
        ttsAudio.preload = "auto";
        ttsAudio.src = ttsUrl;
      }

      (demo && !tts ? sleep(300) : chime()).then(async () => {
        if (finished) return;
        let readMessage = false;
        if (tts) {
          const ok = ttsAudio && (await playToEnd(ttsAudio, MAX_VOICE_MS));
          if (finished) return;
          if (ok) {
            readMessage = true; // the MP3 already includes the text message
            status("เสียงอ่าน: Google TTS");
          } else {
            if (ttsAudio) status("เสียงอ่านจาก server ไม่สำเร็จ ใช้เสียงในเครื่องแทน (OBS จะไม่ได้ยิน)");
            await speak(`${d.name} สนับสนุน ${Number(d.amount).toLocaleString("th-TH")} บาท`);
          }
        }
        if (finished) return;
        if (d.voice && /^[0-9a-f]{32}$/.test(d.id)) {
          audio = new Audio(`/api/voice/${d.id}?key=${encodeURIComponent(key)}`);
          audio.onended = endAfterMin;
          audio.onerror = endAfterMin;
          audio.play().catch(endAfterMin);
          timers.push(setTimeout(finish, MAX_VOICE_MS + MIN_SHOW_MS));
        } else if (readMessage) {
          endAfterMin();
        } else if (tts && d.message) {
          await sleep(250);
          if (!finished) await speak(d.message);
          endAfterMin();
        } else {
          // long messages get a little extra reading time (none under ~40 chars)
          const extra = Math.min(4000, Math.max(0, (d.message || "").length - 40) * 40);
          timers.push(setTimeout(finish, MIN_SHOW_MS + extra));
        }
      });
    });
  }

  /** Play an <audio> to the end. Resolves true if it played, false if it failed to load/play. */
  function playToEnd(a, maxMs) {
    return new Promise((resolve) => {
      let done = false;
      const end = (ok) => { if (done) return; done = true; clearTimeout(t); resolve(ok); };
      const t = setTimeout(() => { a.pause(); end(true); }, maxMs);
      a.onended = () => end(true);
      a.onerror = () => end(false);
      a.play().catch(() => end(false));
    });
  }

  function skipCurrent() {
    if (current) current.skip();
  }

  // ---------------------------------------------------------- text to speech
  let thaiVoice = null;
  function pickVoice() {
    const voices = speechSynthesis.getVoices();
    thaiVoice = voices.find((v) => /^th(-|_|$)/i.test(v.lang)) || null;
    if (voices.length && !thaiVoice) {
      status("ไม่พบเสียงภาษาไทยในเครื่อง: Windows Settings > Time & language > Speech > Add voices > ไทย");
    }
  }
  if (tts && "speechSynthesis" in window) {
    pickVoice();
    speechSynthesis.addEventListener?.("voiceschanged", pickVoice);
  }

  /** Speak and resolve when done (or after a safety timeout: Chrome sometimes never fires onend). */
  function speak(text) {
    return new Promise((resolve) => {
      if (!("speechSynthesis" in window)) return resolve();
      if (!thaiVoice) pickVoice();
      if (!thaiVoice || !text) return resolve(); // an English voice reading Thai is gibberish
      const u = new SpeechSynthesisUtterance(text);
      u.voice = thaiVoice;
      u.lang = thaiVoice.lang;
      u.rate = rate;
      const done = () => { clearTimeout(t); resolve(); };
      const t = setTimeout(done, Math.min(25000, 2000 + text.length * 150 / rate));
      u.onend = done;
      u.onerror = done;
      speechSynthesis.speak(u);
    });
  }

  // ---------------------------------------------------------- confetti
  // Pieces burst outward from the card's edges, then fall and fade (~2.5 s).
  const fx = $("fx");
  const fxCtx = fx.getContext("2d");
  const COLORS = ["#ffe58a", "#ffb340", "#ff7eb6", "#8fb3ff", "#7ff0d0", "#ffffff", "#c59bff"];
  let pieces = [];
  let fxRaf = 0;
  let dpr = 1;

  function sizeCanvas() {
    dpr = Math.min(2, window.devicePixelRatio || 1);
    fx.width = Math.round(innerWidth * dpr);
    fx.height = Math.round(innerHeight * dpr);
  }
  sizeCanvas();
  addEventListener("resize", sizeCanvas);

  function confetti(amount) {
    const r = card.getBoundingClientRect();
    if (!r.width) return;
    const count = Math.round(Math.min(260, 60 + Math.sqrt(Math.max(0, amount)) * 10));
    const perim = 2 * (r.width + r.height);
    for (let i = 0; i < count; i++) {
      // pick a point on the card's outline and the outward direction there
      let p = Math.random() * perim, x, y, nx, ny;
      if (p < r.width) { x = r.left + p; y = r.top; nx = 0; ny = -1; }
      else if ((p -= r.width) < r.height) { x = r.right; y = r.top + p; nx = 1; ny = 0; }
      else if ((p -= r.height) < r.width) { x = r.right - p; y = r.bottom; nx = 0; ny = 1; }
      else { p -= r.width; x = r.left; y = r.bottom - p; nx = -1; ny = 0; }
      const speed = (4 + Math.random() * 7) * scale;
      const spread = (Math.random() - 0.5) * 1.4;
      pieces.push({
        x, y,
        vx: (nx + spread * ny) * speed + (Math.random() - 0.5) * 2,
        vy: (ny - spread * nx) * speed - (2 + Math.random() * 4) * scale, // a bit of upward pop
        w: (6 + Math.random() * 6) * scale,
        h: (3 + Math.random() * 5) * scale,
        round: Math.random() < 0.25,
        rot: Math.random() * Math.PI * 2,
        vr: (Math.random() - 0.5) * 0.35,
        tilt: Math.random() * Math.PI * 2,
        color: COLORS[(Math.random() * COLORS.length) | 0],
        born: performance.now() + Math.random() * 120,
        life: 1900 + Math.random() * 900,
      });
    }
    if (!fxRaf) fxRaf = requestAnimationFrame(tick);
  }

  let last = 0;
  function tick(now) {
    const dt = Math.min(2.5, last ? (now - last) / 16.67 : 1); // in 60 fps frames
    last = now;
    fxCtx.setTransform(dpr, 0, 0, dpr, 0, 0);
    fxCtx.clearRect(0, 0, innerWidth, innerHeight);
    pieces = pieces.filter((c) => now - c.born < c.life);
    for (const c of pieces) {
      const age = now - c.born;
      if (age < 0) continue;
      c.vx *= Math.pow(0.97, dt);
      c.vy = c.vy * Math.pow(0.97, dt) + 0.28 * scale * dt; // drag + gravity
      c.x += c.vx * dt;
      c.y += c.vy * dt;
      c.rot += c.vr * dt;
      c.tilt += 0.12 * dt;
      const t = age / c.life;
      fxCtx.globalAlpha = t > 0.65 ? (1 - t) / 0.35 : 1;
      fxCtx.fillStyle = c.color;
      fxCtx.save();
      fxCtx.translate(c.x, c.y);
      fxCtx.rotate(c.rot);
      if (c.round) {
        fxCtx.beginPath();
        fxCtx.arc(0, 0, c.h * 0.7, 0, Math.PI * 2);
        fxCtx.fill();
      } else {
        fxCtx.scale(1, Math.cos(c.tilt)); // flutter: the strip turns edge-on and back
        fxCtx.fillRect(-c.w / 2, -c.h / 2, c.w, c.h);
      }
      fxCtx.restore();
    }
    fxCtx.globalAlpha = 1;
    if (pieces.length) {
      fxRaf = requestAnimationFrame(tick);
    } else {
      fxCtx.clearRect(0, 0, innerWidth, innerHeight);
      fxRaf = 0;
      last = 0;
    }
  }

  // Short two-note chime synthesized locally (no external audio files).
  function chime() {
    try {
      const ctx = new AudioContext();
      const notes = [[880, 0], [1318.5, 0.14]];
      for (const [freq, t] of notes) {
        const o = ctx.createOscillator();
        const g = ctx.createGain();
        o.type = "sine";
        o.frequency.value = freq;
        g.gain.setValueAtTime(0.0001, ctx.currentTime + t);
        g.gain.exponentialRampToValueAtTime(0.25, ctx.currentTime + t + 0.02);
        g.gain.exponentialRampToValueAtTime(0.0001, ctx.currentTime + t + 0.5);
        o.connect(g).connect(ctx.destination);
        o.start(ctx.currentTime + t);
        o.stop(ctx.currentTime + t + 0.55);
      }
      return sleep(700).then(() => ctx.close());
    } catch {
      return Promise.resolve();
    }
  }
})();
