-- Site settings the streamer edits from /admin (falls back to wrangler.toml vars).
-- Keys: streamer_name, min_amount, avatar (hex-encoded PNG/JPEG/WebP, <= 200 KB).
CREATE TABLE IF NOT EXISTS settings (
  key         TEXT PRIMARY KEY,
  value       TEXT NOT NULL,
  updated_at  INTEGER NOT NULL   -- Unix ms; also the avatar's cache-busting version
);
