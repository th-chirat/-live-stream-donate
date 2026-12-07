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
                let sockets = self.state.get_websockets();
                for ws in &sockets {
                    let _ = ws.send_with_str(&body);
                }
                Response::from_json(&serde_json::json!({ "delivered": sockets.len() }))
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
        let code = if code == 1005 || code == 1006 { 1000 } else { code as u16 };
        let _ = ws.close(Some(code), Some("bye"));
        Ok(())
    }

    async fn websocket_error(&self, _ws: WebSocket, _error: Error) -> Result<()> {
        Ok(())
    }
}
