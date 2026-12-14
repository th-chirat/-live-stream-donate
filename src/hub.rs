//! OverlayHub: one Durable Object that holds the OBS overlay WebSockets and
//! fans out alerts. Uses the hibernation API so idle sockets cost nothing.
//! It is only reachable through the Worker, which authenticates first.

use worker::*;

const MAX_SOCKETS: usize = 10;

#[durable_object]
pub struct OverlayHub {
    state: State,
}

impl DurableObject for OverlayHub {
    fn new(state: State, _env: Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        match (req.method(), req.path().as_str()) {
            (Method::Get, "/ws") => {
                if self.state.get_websockets().len() >= MAX_SOCKETS {
                    return Response::error("too many overlay connections", 429);
                }
                let pair = WebSocketPair::new()?;
                self.state.accept_web_socket(&pair.server);
                Response::from_websocket(pair.client)
            }
            (Method::Post, "/broadcast") => {
                let body = req.text().await?;
                // Count only sockets that took the message; a dead one is closed.
                let mut delivered = 0;
                for ws in self.state.get_websockets() {
                    if ws.send_with_str(&body).is_ok() {
                        delivered += 1;
                    } else {
                        let _ = ws.close(Some(1011), Some("send failed"));
                    }
                }
                Response::from_json(&serde_json::json!({ "delivered": delivered }))
            }
            _ => Response::error("not found", 404),
        }
    }

    async fn websocket_message(&self, ws: WebSocket, message: WebSocketIncomingMessage) -> Result<()> {
        // The overlay only ever sends keep-alive pings; anything else is ignored.
        if let WebSocketIncomingMessage::String(s) = message {
            if s == "ping" {
                let _ = ws.send_with_str("pong");
            }
        }
        Ok(())
    }

    async fn websocket_close(&self, ws: WebSocket, code: usize, _reason: String, _clean: bool) -> Result<()> {
        let _ = ws.close(Some(close_code(code)), Some("bye"));
        Ok(())
    }

    async fn websocket_error(&self, _ws: WebSocket, _error: Error) -> Result<()> {
        Ok(())
    }
}

/// Echo the peer's close code only when it is one we may send; reserved codes
/// (1004-1006, 1015) and anything out of range would make close() throw.
fn close_code(code: usize) -> u16 {
    match code {
        1000..=1003 | 1007..=1014 | 3000..=4999 => code as u16,
        _ => 1000,
    }
}

#[cfg(test)]
mod tests {
    use super::close_code;

    #[test]
    fn close_codes() {
        assert_eq!(close_code(1001), 1001);
        assert_eq!(close_code(4000), 4000);
        for bad in [0, 999, 1004, 1005, 1006, 1015, 2000, 5000, 70000] {
            assert_eq!(close_code(bad), 1000, "{bad}");
        }
    }
}
