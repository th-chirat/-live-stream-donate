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
    $("icon-wait").hidden = state !== "pending";
    if (ok) {
      $("title").textContent = "ได้รับการสนับสนุนแล้ว ขอบคุณมาก!";
      $("text").textContent = "ข้อความของคุณกำลังขึ้นบนจอสตรีม";
    } else if (state === "expired") {
      $("title").textContent = "ชำระเงินไม่สำเร็จ";
      $("text").textContent = "รายการถูกยกเลิกหรือหมดเวลา ยังไม่มีการตัดเงิน";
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
    if (Date.now() - started > 3 * 60 * 1000) return render("unknown");
    setTimeout(check, 3000);
  }
  check();
})();
