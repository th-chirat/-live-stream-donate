-- Donations. Amounts are whole baht (THB). Times are Unix milliseconds.
CREATE TABLE IF NOT EXISTS donations (
  id          TEXT PRIMARY KEY,          -- 128-bit random hex, never guessable
  name        TEXT NOT NULL,
  message     TEXT NOT NULL DEFAULT '',
  amount      INTEGER NOT NULL,          -- baht
  has_voice   INTEGER NOT NULL DEFAULT 0,
  status      TEXT NOT NULL DEFAULT 'pending', -- pending | paid | expired
  method      TEXT,                      -- promptpay | truemoney
  charge_id   TEXT,                      -- Omise chrg_...
  qr_uri      TEXT,                      -- Omise QR download link (server-side only)
  expires_at  INTEGER,                   -- when the QR / payment link stops working
  checked_at  INTEGER,                   -- last time we asked Omise (rate limit)
  created_at  INTEGER NOT NULL,
  paid_at     INTEGER
);

CREATE INDEX IF NOT EXISTS idx_donations_status_created ON donations (status, created_at);
CREATE INDEX IF NOT EXISTS idx_donations_paid_at ON donations (paid_at);
CREATE UNIQUE INDEX IF NOT EXISTS idx_donations_charge ON donations (charge_id);
