// TEST MODE ONLY: pretend the donor scanned and paid the newest pending donation of a given amount.
// Usage: node scripts/test-pay.mjs <amount in baht>      e.g.  node scripts/test-pay.mjs 50
import fs from "node:fs";

const baht = Number(process.argv[2]);
if (!Number.isInteger(baht) || baht <= 0) {
  console.error("usage: node scripts/test-pay.mjs <amount in baht>");
  process.exit(1);
}
const vars = Object.fromEntries(fs.readFileSync(new URL("../.dev.vars", import.meta.url), "utf8").split(/\r?\n/)
  .filter((l) => l.includes("=") && !l.startsWith("#")).map((l) => [l.slice(0, l.indexOf("=")), l.slice(l.indexOf("=") + 1).trim()]));
if (!vars.OMISE_SECRET_KEY?.startsWith("skey_test_")) {
  console.error("refusing: OMISE_SECRET_KEY in .dev.vars is not a test key");
  process.exit(1);
}
const H = { Authorization: "Basic " + Buffer.from(vars.OMISE_SECRET_KEY + ":").toString("base64") };
const list = await (await fetch("https://api.omise.co/charges?limit=30&order=reverse_chronological", { headers: H })).json();
const c = list.data?.find((x) => x.status === "pending" && x.amount === baht * 100 && x.metadata?.donation_id);
if (!c) {
  console.error(`no pending ฿${baht} donation found`);
  process.exit(1);
}
const r = await (await fetch(`https://api.omise.co/charges/${c.id}/mark_as_paid`, { method: "POST", headers: H })).json();
console.log(`฿${baht} donation ${c.metadata.donation_id}: ${r.status}`);
