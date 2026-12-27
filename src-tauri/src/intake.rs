//! Local link for a phone or tablet on the restaurant Wi-Fi. The POS listens
//! on the LAN; the other device opens the page and sends aggregator orders.
//! The tablet can also pull an order feed with its own internet connection and
//! relay the orders to the POS.

use std::io::Read;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tiny_http::{Header, Response, Server, StatusCode};

const MAX_BODY: usize = 512 * 1024;

pub struct IntakeServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    port: u16,
}

impl IntakeServer {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for IntakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub struct IntakeReply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

pub fn start<F>(port: u16, handler: F) -> Result<IntakeServer, String>
where
    F: Fn(&str, &str, &str) -> IntakeReply + Send + 'static,
{
    let server = Server::http(("0.0.0.0", port)).map_err(|err| {
        format!("cannot listen for tablets on port {port}: {err}")
    })?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = thread::spawn(move || {
        while !flag.load(Ordering::SeqCst) {
            match server.recv_timeout(Duration::from_millis(400)) {
                Ok(Some(mut request)) => {
                    let method = request.method().as_str().to_string();
                    let url = request.url().to_string();
                    let mut body = String::new();
                    let _ = request
                        .as_reader()
                        .take(MAX_BODY as u64)
                        .read_to_string(&mut body);
                    let reply = if method == "GET" || method == "POST" {
                        handler(&method, &url, &body)
                    } else {
                        IntakeReply {
                            status: 405,
                            content_type: "text/plain; charset=utf-8",
                            body: "Method not allowed".into(),
                        }
                    };
                    let mut response = Response::from_string(reply.body)
                        .with_status_code(StatusCode(reply.status));
                    if let Ok(header) = Header::from_bytes("Content-Type", reply.content_type) {
                        response.add_header(header);
                    }
                    let _ = request.respond(response);
                }
                Ok(None) => {}
                Err(_) => break,
            }
        }
    });
    Ok(IntakeServer {
        stop,
        thread: Some(thread),
        port,
    })
}

pub fn lan_addresses() -> Vec<String> {
    let mut found = Vec::new();
    for target in ["192.168.1.1:9", "10.0.0.1:9", "172.16.0.1:9", "8.8.8.8:9"] {
        let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
            continue;
        };
        if socket.connect(target).is_err() {
            continue;
        }
        let Ok(local) = socket.local_addr() else {
            continue;
        };
        let ip = local.ip();
        if ip.is_loopback() || ip.is_unspecified() {
            continue;
        }
        let text = ip.to_string();
        if !found.contains(&text) {
            found.push(text);
        }
    }
    found
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn tablet_page(channels: &[crate::db::AggregatorChannel]) -> String {
    let options: String = channels
        .iter()
        .filter(|c| c.enabled)
        .map(|c| format!("<option value=\"{}\">{}</option>", escape_html(&c.code), escape_html(&c.label)))
        .collect();
    TABLET_PAGE.replace("{{CHANNELS}}", &options)
}

const TABLET_PAGE: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Restaurent POS · Aggregator order</title>
  <style>
    body { font-family: system-ui, sans-serif; margin: 1rem; color: #1d2329; background: #f4f5f7; }
    main { max-width: 32rem; margin: 0 auto; background: #fff; padding: 1rem; border-radius: 8px; }
    label { display: block; margin-top: 0.7rem; color: #6a737d; }
    input, select, button { font: inherit; width: 100%; margin-top: 0.25rem; padding: 0.45rem; box-sizing: border-box; }
    button { margin-top: 1rem; background: #1f6feb; color: #fff; border: 0; border-radius: 4px; }
    .line { display: grid; grid-template-columns: 2fr 4rem 6rem; gap: 0.4rem; }
    .msg { margin-top: 0.8rem; }
    .bad { color: #cf222e; }
    .good { color: #1a7f37; }
  </style>
</head>
<body>
  <main>
    <h1>Aggregator order</h1>
    <p>Enter the order from Swiggy, Zomato, or another aggregator. It is sent to the POS on this Wi-Fi.</p>
    <form id="order">
      <label>Pairing code <input name="pairing_code" inputmode="numeric" maxlength="6" required></label>
      <label>Channel
        <select name="channel">{{CHANNELS}}</select>
      </label>
      <label>Order number <input name="external_order_id" required></label>
      <div id="lines"></div>
      <button type="button" id="add">Add item</button>
      <label>Food value (₹), if the ticket total is different <input name="food_value" inputmode="decimal"></label>
      <button type="submit">Send to POS</button>
    </form>
    <p id="msg" class="msg"></p>
    <details>
      <summary>Relay a live order feed</summary>
      <p>Use this when only this device has internet. It checks the feed every 30 seconds and sends new orders to the POS. Keep this page open. The feed address and API key stay on this device.</p>
      <label>Pairing code <input id="relay-code" inputmode="numeric" maxlength="6"></label>
      <label>Channel <select id="relay-channel">{{CHANNELS}}</select></label>
      <label>Feed address <input id="relay-url" inputmode="url" placeholder="https://"></label>
      <label>API key <input id="relay-key" type="password" autocomplete="off"></label>
      <button type="button" id="relay-toggle">Start relay</button>
      <p id="relay-msg" class="msg"></p>
    </details>
  </main>
  <script>
    const lines = document.getElementById("lines");
    function addLine() {
      const row = document.createElement("div");
      row.className = "line";
      row.innerHTML = '<input name="item" placeholder="Item" required><input name="qty" inputmode="numeric" value="1" required><input name="price" inputmode="decimal" placeholder="Price" required>';
      lines.append(row);
    }
    document.getElementById("add").onclick = addLine;
    addLine();
    document.getElementById("order").onsubmit = async (event) => {
      event.preventDefault();
      const form = event.target;
      const items = [...lines.children].map((row) => {
        const inputs = row.querySelectorAll("input");
        return { item_name: inputs[0].value, quantity: Number(inputs[1].value), price: inputs[2].value };
      });
      const msg = document.getElementById("msg");
      msg.className = "msg";
      try {
        const response = await fetch("/api/orders", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            pairing_code: form.pairing_code.value,
            channel: form.channel.value,
            external_order_id: form.external_order_id.value,
            food_value: form.food_value.value,
            lines: items,
          }),
        });
        const text = await response.text();
        msg.textContent = text;
        msg.className = response.ok ? "msg good" : "msg bad";
        if (response.ok) form.reset();
      } catch (err) {
        msg.textContent = String(err);
        msg.className = "msg bad";
      }
    };

    const byId = (id) => document.getElementById(id);
    const relayFields = ["relay-code", "relay-channel", "relay-url", "relay-key"];
    for (const id of relayFields) {
      const saved = sessionStorage.getItem(id);
      if (saved !== null) byId(id).value = saved;
    }
    let relayTimer = null;
    let relayBusy = false;
    async function relayOnce() {
      if (relayBusy) return;
      relayBusy = true;
      const msg = byId("relay-msg");
      try {
        const key = byId("relay-key").value.trim();
        const headers = { Accept: "application/json" };
        if (key) headers.Authorization = "Bearer " + key;
        const feed = await fetch(byId("relay-url").value.trim(), { headers, redirect: "error" });
        if (!feed.ok) throw new Error("The order feed answered with error " + feed.status);
        const orders = await feed.json();
        const response = await fetch("/api/feed", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            pairing_code: byId("relay-code").value,
            channel: byId("relay-channel").value,
            feed: orders,
          }),
        });
        msg.textContent = new Date().toLocaleTimeString() + ": " + (await response.text());
        msg.className = response.ok ? "msg good" : "msg bad";
      } catch (err) {
        msg.textContent = "Cannot relay orders: " + (err.message || err);
        msg.className = "msg bad";
      } finally {
        relayBusy = false;
      }
    }
    byId("relay-toggle").onclick = () => {
      if (relayTimer) {
        clearInterval(relayTimer);
        relayTimer = null;
        byId("relay-toggle").textContent = "Start relay";
        byId("relay-msg").textContent = "Relay stopped.";
        byId("relay-msg").className = "msg";
        return;
      }
      if (!byId("relay-url").value.trim().startsWith("https://")) {
        byId("relay-msg").textContent = "Enter an https:// address for the order feed.";
        byId("relay-msg").className = "msg bad";
        return;
      }
      for (const id of relayFields) sessionStorage.setItem(id, byId(id).value);
      byId("relay-toggle").textContent = "Stop relay";
      relayOnce();
      relayTimer = setInterval(relayOnce, 30000);
    };
  </script>
</body>
</html>
"#;

