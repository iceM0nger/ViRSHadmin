//! Built-in web UI: a small HTTP server with a JSON API over the same
//! backend the desktop app uses, plus one embedded single-page app.
//!
//! Security model:
//! - listens on 127.0.0.1 unless LAN access is switched on
//! - no password set (first run): open to anyone who can reach the port
//! - password set: every API call needs a session cookie (HttpOnly, random,
//!   issued by /api/login, dropped when the server restarts or the password
//!   changes) or `Authorization: Bearer <password>` for scripts
//! - cookie is SameSite=Strict and state-changing calls must send JSON,
//!   so other sites can't drive it from a visitor's browser
//! - plain HTTP: for remote use put it behind an SSH tunnel or a TLS proxy

use std::collections::HashMap;
use std::io::Read;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::backend::{Action, Backend, VmState};
use crate::config::Conn;
use crate::domxml;

const INDEX: &str = include_str!("index.html");
const ICON: &str = include_str!("../../data/icons/io.github.icem0nger.ViRSHadmin.svg");
const COOKIE: &str = "virshadmin_session";
const MAX_BODY: usize = 64 * 1024;

pub struct WebOptions {
    pub port: u16,
    pub lan: bool,
    /// empty = no password
    pub password: String,
    pub connections: Vec<Conn>,
    pub uri: String,
}

struct State {
    password: String,
    /// cookie value handed out after a correct password; new every start
    session: String,
    connections: Vec<Conn>,
    uri: Mutex<String>,
    backend: Mutex<Option<Arc<Backend>>>,
    cpu: Mutex<HashMap<String, (u64, Instant, f64)>>,
}

/// A running server. Dropping it (or calling `stop`) shuts it down.
pub struct WebHandle {
    server: Arc<Server>,
    stopped: Arc<AtomicBool>,
    pub addr: SocketAddr,
    pub lan: bool,
}

impl WebHandle {
    pub fn stop(&self) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            self.server.unblock();
        }
    }

    pub fn base_url(&self) -> String {
        let host = if self.lan { local_ip().unwrap_or_else(|| "localhost".into()) } else { "127.0.0.1".into() };
        format!("http://{host}:{}", self.addr.port())
    }
}

impl Drop for WebHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Best guess at this machine's LAN address, for showing a usable link.
pub fn local_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?; // TEST-NET-1: no packet is sent, this only picks a route
    Some(s.local_addr().ok()?.ip().to_string())
}

pub fn start(opts: WebOptions) -> Result<WebHandle> {
    let ip = if opts.lan { "0.0.0.0" } else { "127.0.0.1" };
    let addr: SocketAddr = format!("{ip}:{}", opts.port).parse()?;
    let server = Arc::new(Server::http(addr).map_err(|e| anyhow!("can't listen on {addr}: {e}"))?);
    let addr = server.server_addr().to_ip().unwrap_or(addr);
    let state = Arc::new(State {
        password: opts.password,
        session: crate::config::new_token() + &crate::config::new_token(),
        connections: opts.connections,
        uri: Mutex::new(opts.uri),
        backend: Mutex::new(None),
        cpu: Mutex::new(HashMap::new()),
    });
    let stopped = Arc::new(AtomicBool::new(false));
    {
        let (server, stopped) = (server.clone(), stopped.clone());
        thread::Builder::new().name("web-accept".into()).spawn(move || {
            for req in server.incoming_requests() {
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                let st = state.clone();
                let _ = thread::Builder::new().name("web-req".into()).spawn(move || handle(&st, req));
            }
        })?;
    }
    Ok(WebHandle { server, stopped, addr, lan: opts.lan })
}

// ------------------------------------------------------------------ plumbing

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("header")
}

fn security_headers<R: Read>(r: Response<R>) -> Response<R> {
    r.with_header(header("X-Content-Type-Options", "nosniff"))
        .with_header(header("X-Frame-Options", "DENY"))
        .with_header(header("Referrer-Policy", "no-referrer"))
        .with_header(header("Cache-Control", "no-store"))
}

fn send_json(req: Request, status: u16, v: &Value) {
    let r = Response::from_string(v.to_string())
        .with_status_code(status)
        .with_header(header("Content-Type", "application/json; charset=utf-8"));
    let _ = req.respond(security_headers(r));
}

fn send_err(req: Request, status: u16, msg: &str) {
    send_json(req, status, &json!({ "error": msg }));
}

fn hdr<'a>(req: &'a Request, name: &'static str) -> Option<&'a str> {
    req.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str())
}

/// Constant-time comparison so secrets can't be guessed byte by byte.
fn token_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn authed(st: &State, req: &Request) -> bool {
    if st.password.is_empty() {
        return true;
    }
    if let Some(b) = hdr(req, "Authorization").and_then(|v| v.strip_prefix("Bearer ")) {
        return token_eq(b.trim(), &st.password);
    }
    hdr(req, "Cookie")
        .into_iter()
        .flat_map(|c| c.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .any(|(k, v)| k == COOKIE && token_eq(v, &st.session))
}

fn body_json(req: &mut Request) -> Result<Value> {
    let ct = hdr(req, "Content-Type").unwrap_or("");
    if !ct.starts_with("application/json") {
        bail!("expected application/json");
    }
    let mut buf = Vec::new();
    req.as_reader().take(MAX_BODY as u64 + 1).read_to_end(&mut buf)?;
    if buf.len() > MAX_BODY {
        bail!("request too large");
    }
    if buf.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&buf).context("bad JSON")
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl State {
    fn backend(&self) -> Result<Arc<Backend>> {
        let mut g = self.backend.lock().unwrap();
        if let Some(b) = g.as_ref() {
            if b.conn.is_alive().unwrap_or(false) {
                return Ok(b.clone());
            }
        }
        let uri = self.uri.lock().unwrap().clone();
        let b = Arc::new(Backend::open(&uri)?);
        *g = Some(b.clone());
        Ok(b)
    }

    fn switch(&self, idx: usize) -> Result<()> {
        let c = self.connections.get(idx).ok_or_else(|| anyhow!("no such connection"))?;
        let b = Arc::new(Backend::open(&c.uri)?);
        *self.uri.lock().unwrap() = c.uri.clone();
        *self.backend.lock().unwrap() = Some(b);
        self.cpu.lock().unwrap().clear();
        Ok(())
    }
}

// ------------------------------------------------------------------ routes

fn handle(st: &State, mut req: Request) {
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("/").to_string();
    let method = req.method().clone();

    // public: the page shell, icon, login
    match (&method, path.as_str()) {
        (Method::Get, "/") | (Method::Get, "/login") | (Method::Get, "/index.html") => {
            let r = Response::from_string(INDEX)
                .with_header(header("Content-Type", "text/html; charset=utf-8"))
                .with_header(header(
                    "Content-Security-Policy",
                    "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'",
                ));
            let _ = req.respond(security_headers(r));
            return;
        }
        (Method::Get, "/icon.svg") => {
            let r = Response::from_string(ICON).with_header(header("Content-Type", "image/svg+xml"));
            let _ = req.respond(r);
            return;
        }
        (Method::Post, "/api/login") => {
            let pw = body_json(&mut req).ok().and_then(|v| v["password"].as_str().map(str::to_string)).unwrap_or_default();
            if st.password.is_empty() || token_eq(&pw, &st.password) {
                let cookie = format!("{COOKIE}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age=2592000", st.session);
                let r = Response::from_string(r#"{"ok":true}"#)
                    .with_header(header("Content-Type", "application/json"))
                    .with_header(header("Set-Cookie", &cookie));
                let _ = req.respond(security_headers(r));
            } else {
                thread::sleep(Duration::from_millis(800)); // slow down guessing
                send_err(req, 401, "wrong password");
            }
            return;
        }
        (Method::Post, "/api/logout") => {
            let r = Response::from_string(r#"{"ok":true}"#)
                .with_header(header("Content-Type", "application/json"))
                .with_header(header("Set-Cookie", &format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0")));
            let _ = req.respond(security_headers(r));
            return;
        }
        _ => {}
    }

    if !authed(st, &req) {
        return send_err(req, 401, "login required");
    }
    if method != Method::Get && !hdr(&req, "Content-Type").unwrap_or("").starts_with("application/json") {
        return send_err(req, 415, "expected application/json");
    }

    let parts: Vec<String> = path.trim_matches('/').split('/').map(pct_decode).collect();
    let p: Vec<&str> = parts.iter().map(|s| s.as_str()).collect();
    let body = if method == Method::Get { Ok(json!({})) } else { body_json(&mut req) };
    let body = match body {
        Ok(b) => b,
        Err(e) => return send_err(req, 400, &format!("{e:#}")),
    };

    let result = route(st, &method, &p, &body);
    match result {
        Ok(v) => send_json(req, 200, &v),
        Err(e) => {
            let msg = format!("{e:#}");
            // drop a dead connection so the next call reconnects
            if msg.contains("connection") || msg.contains("closed") {
                *st.backend.lock().unwrap() = None;
            }
            send_err(req, 500, &msg)
        }
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

fn route(st: &State, m: &Method, p: &[&str], body: &Value) -> Result<Value> {
    match (m, p) {
        (Method::Get, ["api", "state"]) => state_json(st),
        (Method::Post, ["api", "connect"]) => {
            st.switch(body["index"].as_u64().unwrap_or(0) as usize)?;
            state_json(st)
        }
        (Method::Get, ["api", "vm", name]) => vm_json(st, name),
        (Method::Get, ["api", "vm", name, "xml"]) => Ok(json!({ "xml": st.backend()?.xml(name)? })),
        (Method::Post, ["api", "vm", name, "action"]) => {
            let a = match s(body, "action") {
                "start" => Action::Start,
                "shutdown" => Action::Shutdown,
                "reboot" => Action::Reboot,
                "force-off" => Action::ForceOff,
                "reset" => Action::Reset,
                "pause" => Action::Pause,
                "resume" => Action::Resume,
                other => bail!("unknown action {other}"),
            };
            st.backend()?.action(name, a)?;
            Ok(json!({ "ok": true }))
        }
        (Method::Post, ["api", "vm", name, "autostart"]) => {
            st.backend()?.set_autostart(name, body["on"].as_bool().unwrap_or(false))?;
            Ok(json!({ "ok": true }))
        }
        (Method::Post, ["api", "vm", name, "config"]) => {
            let b = st.backend()?;
            let mut root = domxml::parse(&b.xml(name)?)?;
            let mut c = domxml::read(&root);
            if let Some(v) = body["vcpus"].as_u64() {
                c.vcpus = v as u32;
            }
            if let Some(v) = body["memory_mib"].as_u64() {
                c.memory_mib = v;
            }
            if let Some(v) = body["cpu_mode"].as_str() {
                c.cpu_mode = v.to_string();
            }
            if let Some(v) = body["title"].as_str() {
                c.title = v.trim().to_string();
            }
            if let Some(v) = body["boot"].as_str() {
                if !c.per_device_boot && c.boot_order.first().map(|x| x.as_str()) != Some(v) {
                    let mut order = vec![v.to_string()];
                    for d in c.boot_order.iter().chain(["hd".to_string()].iter()) {
                        if !order.contains(d) {
                            order.push(d.clone());
                        }
                    }
                    c.boot_order = order;
                }
            }
            if let Some(v) = body["boot_menu"].as_bool() {
                c.boot_menu = v;
            }
            domxml::apply(&mut root, &c)?;
            b.define(name, &domxml::to_string(&root))?;
            Ok(json!({ "ok": true }))
        }
        (Method::Post, ["api", "vm", name, "media"]) => {
            let live = st.backend()?.change_media(name, s(body, "target"), s(body, "path"))?;
            Ok(json!({ "ok": true, "live": live }))
        }
        (Method::Post, ["api", "vm", name, "snapshots"]) => {
            let n = s(body, "name").trim();
            if n.is_empty() {
                bail!("snapshot name required");
            }
            st.backend()?.snapshot_create(name, n, s(body, "description"))?;
            Ok(json!({ "ok": true }))
        }
        (Method::Post, ["api", "vm", name, "snapshots", snap, "revert"]) => {
            st.backend()?.snapshot_revert(name, snap)?;
            Ok(json!({ "ok": true }))
        }
        (Method::Delete, ["api", "vm", name, "snapshots", snap]) => {
            st.backend()?.snapshot_delete(name, snap)?;
            Ok(json!({ "ok": true }))
        }
        _ => Err(anyhow!("not found")),
    }
}

fn state_label(s: VmState) -> &'static str {
    match s {
        VmState::Running => "running",
        VmState::Paused | VmState::Suspended | VmState::ShuttingDown => "paused",
        VmState::Crashed => "crashed",
        _ => "off",
    }
}

fn state_json(st: &State) -> Result<Value> {
    let uri = st.uri.lock().unwrap().clone();
    let conns: Vec<Value> = st.connections.iter().map(|c| json!({ "name": c.name, "uri": c.uri })).collect();
    let b = match st.backend() {
        Ok(b) => b,
        Err(e) => return Ok(json!({ "connections": conns, "uri": uri, "auth": !st.password.is_empty(), "error": format!("{e:#}"), "vms": [] })),
    };
    let host = b.host().ok();
    let vms = b.list_vms()?;
    let now = Instant::now();
    let mut cpu = st.cpu.lock().unwrap();
    let list: Vec<Value> = vms
        .iter()
        .map(|v| {
            let pct = match cpu.get(&v.name) {
                Some(&(t, at, _)) if v.state == VmState::Running && v.cpu_time_ns >= t => {
                    let dt = now.duration_since(at).as_nanos().max(1) as f64;
                    ((v.cpu_time_ns - t) as f64 / dt / v.vcpus.max(1) as f64 * 100.0).clamp(0.0, 100.0)
                }
                Some(&(_, _, last)) if v.state == VmState::Running => last,
                _ => 0.0,
            };
            // keep the old sample if polls come too fast, so % stays meaningful
            let keep = cpu.get(&v.name).is_some_and(|&(_, at, _)| now.duration_since(at) < Duration::from_millis(900));
            if !keep {
                cpu.insert(v.name.clone(), (v.cpu_time_ns, now, pct));
            }
            json!({
                "name": v.name,
                "title": v.title,
                "state": state_label(v.state),
                "state_label": v.state.label(),
                "vcpus": v.vcpus,
                "mem_kib": v.mem_kib,
                "max_mem_kib": v.max_mem_kib,
                "cpu": (pct * 10.0).round() / 10.0,
                "autostart": v.autostart,
            })
        })
        .collect();
    Ok(json!({
        "connections": conns,
        "uri": uri,
        "auth": !st.password.is_empty(),
        "host": host.map(|h| json!({
            "hostname": h.hostname, "cpu_model": h.cpu_model, "cpus": h.cpus,
            "mem_kib": h.mem_kib, "free_kib": h.free_kib, "driver": h.driver, "libvirt": h.lib_version,
        })),
        "vms": list,
    }))
}

fn vm_json(st: &State, name: &str) -> Result<Value> {
    let b = st.backend()?;
    let c = domxml::read(&domxml::parse(&b.xml(name)?)?);
    let snaps: Vec<Value> = b
        .snapshots(name)
        .unwrap_or_default()
        .into_iter()
        .rev()
        .map(|s| json!({ "name": s.name, "description": s.description, "created": s.created, "state": s.state, "current": s.current }))
        .collect();
    Ok(json!({
        "name": c.name,
        "title": c.title,
        "description": c.description,
        "vcpus": c.vcpus,
        "threads": c.threads,
        "memory_mib": c.memory_mib,
        "cpu_mode": c.cpu_mode,
        "machine": c.machine,
        "arch": c.arch,
        "uefi": c.uefi,
        "secure_boot": c.secure_boot,
        "boot": c.boot_order.first().cloned().unwrap_or_else(|| "hd".into()),
        "per_device_boot": c.per_device_boot,
        "boot_menu": c.boot_menu,
        "graphics": c.graphics,
        "video": c.video,
        "tpm": c.has_tpm,
        "disks": c.disks.iter().map(|d| json!({ "device": d.device, "source": d.source, "target": d.target, "bus": d.bus, "format": d.format })).collect::<Vec<_>>(),
        "nics": c.nics.iter().map(|n| json!({ "kind": n.kind, "source": n.source, "model": n.model, "mac": n.mac })).collect::<Vec<_>>(),
        "hostdevs": c.hostdevs.iter().map(|h| json!({ "kind": h.kind, "address": h.address })).collect::<Vec<_>>(),
        "ips": b.ips(name),
        "snapshots": snaps,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode() {
        assert_eq!(pct_decode("win%2011"), "win 11");
        assert_eq!(pct_decode("a%2Fb"), "a/b");
        assert_eq!(pct_decode("plain"), "plain");
        assert_eq!(pct_decode("bad%2"), "bad%2");
    }

    #[test]
    fn token_compare() {
        assert!(token_eq("abc", "abc"));
        assert!(!token_eq("abc", "abd"));
        assert!(!token_eq("abc", "abcd"));
    }
}
