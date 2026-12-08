//! Static pages compiled into the Worker, each served with its own strict CSP.
//! No inline scripts anywhere, so script-src never needs 'unsafe-inline'.

use crate::util::{harden, var_str};
use worker::*;

const TURNSTILE: &str = "https://challenges.cloudflare.com";

pub fn serve(method: &Method, path: &str, env: &Env) -> Result<Option<Response>> {
    if *method != Method::Get && *method != Method::Head {
        return Ok(None);
    }
    let page = |html: &'static str, csp: String, perms: Option<&str>| -> Result<Option<Response>> {
        let mut r = Response::from_html(html)?;
        if let Some(p) = perms {
            r.headers_mut().set("Permissions-Policy", p)?;
        }
        Ok(Some(harden(r, Some(&csp))))
    };
    let base = "base-uri 'none'; form-action 'none'; frame-ancestors 'none'; object-src 'none'";

    match path {
        "/" => page(
            include_str!("../public/index.html"),
            format!(
                "default-src 'none'; script-src 'self' {TURNSTILE}; frame-src {TURNSTILE}; \
                 style-src 'self'; img-src 'self' data:; connect-src 'self'; media-src blob:; {base}"
            ),
            Some("camera=(), microphone=(self), geolocation=(), payment=()"),
        ),
        "/thanks" => page(
            include_str!("../public/thanks.html"),
            format!("default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; {base}"),
            None,
        ),
        "/overlay" => {
            let public = var_str(env, "PUBLIC_URL", "");
            let ws = public.replacen("https://", "wss://", 1).replacen("http://", "ws://", 1);
            page(
                include_str!("../public/overlay.html"),
                format!(
                    "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
                     connect-src 'self' {ws}; media-src 'self'; {base}"
                ),
                None,
            )
        }
        "/admin" => page(
            include_str!("../public/admin.html"),
            format!(
                "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; \
                 connect-src 'self'; media-src blob:; {base}"
            ),
            None,
        ),
        "/static/app.css" => file(include_str!("../public/app.css"), "text/css; charset=utf-8"),
        "/static/overlay.css" => file(include_str!("../public/overlay.css"), "text/css; charset=utf-8"),
        "/static/donate.js" => file(include_str!("../public/donate.js"), "text/javascript; charset=utf-8"),
        "/static/theme.js" => file(include_str!("../public/theme.js"), "text/javascript; charset=utf-8"),
        "/static/thanks.js" => file(include_str!("../public/thanks.js"), "text/javascript; charset=utf-8"),
        "/static/overlay.js" => file(include_str!("../public/overlay.js"), "text/javascript; charset=utf-8"),
        "/static/admin.js" => file(include_str!("../public/admin.js"), "text/javascript; charset=utf-8"),
        "/favicon.svg" => file(include_str!("../public/favicon.svg"), "image/svg+xml"),
        "/static/banks/ktb.png" => image(include_bytes!("../public/banks/ktb.png")),
        "/static/banks/kbank.png" => image(include_bytes!("../public/banks/kbank.png")),
        "/static/banks/scb.png" => image(include_bytes!("../public/banks/scb.png")),
        _ => Ok(None),
    }
}

/// Bank logos: never change, so the browser may keep them for a day.
fn image(body: &'static [u8]) -> Result<Option<Response>> {
    let mut r = Response::from_bytes(body.to_vec())?;
    r.headers_mut().set("Content-Type", "image/png")?;
    r.headers_mut().set("Cache-Control", "public, max-age=86400")?;
    Ok(Some(harden(r, None)))
}

fn file(body: &'static str, content_type: &str) -> Result<Option<Response>> {
    let mut r = Response::ok(body)?;
    r.headers_mut().set("Content-Type", content_type)?;
    // no-cache = always revalidate: OBS's browser keeps old JS/CSS otherwise and
    // overlay updates silently don't apply. Files are tiny, so the cost is nil.
    r.headers_mut().set("Cache-Control", "no-cache")?;
    Ok(Some(harden(r, None)))
}
