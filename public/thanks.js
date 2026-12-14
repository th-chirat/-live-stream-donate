"use strict";
// Landing page after an app flow, TrueMoney or Mobile Banking (Omise redirects here with ?d=<donation id>).
// It only *shows* the status; the server decides by asking Omise directly.
(() => {
  const $ = (id) => document.getElementById(id);
  const id = new URLSearchParams(location.search).get("d") || "";
  const started = Date.now();

  function render(state) {
    const ok = state === "paid";
    $("icon-ok").hidden = !ok;
    $("icon-wait").hidden = state !== "pending" && state !== "slow";
    if (ok) {
      $("title").textContent = "ได้รับการสนับสนุนแล้ว ขอบคุณมาก!";
      $("text").textContent = "ข้อความของคุณกำลังขึ้นบนจอสตรีม";
    } else if (state === "expired") {
      $("title").textContent = "ชำระเงินไม่สำเร็จ";
      $("text").textContent = "รายการถูกยกเลิกหรือหมดเวลา ยังไม่มีการตัดเงิน";
    } else if (state === "slow") {
      $("title").textContent = "ยังรอการยืนยันจากธนาคาร…";
      $("text").textContent = "บางครั้งใช้เวลาหลายนาที เปิดหน้านี้ค้างไว้ได้ ถ้าชำระเงินแล้ว ข้อความจะขึ้นบนจออัตโนมัติ";
    } else if (state === "unknown") {
      $("title").textContent = "ยังไม่ได้รับการยืนยัน";
      $("text").textContent = "ถ้าชำระเงินแล้ว ข้อความจะขึ้นบนจออัตโนมัติเมื่อระบบได้รับการยืนยัน";
    }
  }

  if (!/^[0-9a-f]{32}$/.test(id)) return render("unknown");

  async function check() {
    try {
      const r = await fetch(`/api/donation/${id}/status`, { cache: "no-store" });
      if (r.status === 404) return render("unknown");
      const { status } = await r.json();
      if (status === "paid" || status === "expired") return render(status);
    } catch { /* retry */ }
    // Bank and TrueMoney apps can take a while (and the donor may come back
    // late): every 3 s for 3 minutes, then every 10 s up to 30 minutes.
    const waited = Date.now() - started;
    if (waited > 30 * 60 * 1000) return render("unknown");
    if (waited > 3 * 60 * 1000) render("slow");
    setTimeout(check, waited > 3 * 60 * 1000 ? 10000 : 3000);
  }
  check();
})();
