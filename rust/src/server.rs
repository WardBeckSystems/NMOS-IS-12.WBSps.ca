// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The transmitters: one TCP port (:9014) that answers the IS-04 Node API (v1.3, GET) and takes IS-12 WebSockets
//! at /x-nmos/ncp/v1.0/<module>; the registrar (registry, heartbeats, peer-to-peer fallback); the sessions, their
//! subscriptions and the property-changed notifications.

use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};
use wbs_plugin::Reply;

use crate::model::{self, Device, Host};
use crate::{port, quiet, state};

pub const NCP: &str = "urn:x-nmos:control:ncp/v1.0";
const NODE_TYPE: &str = "_nmos-node._tcp.local.";
const REGISTRY_TYPES: [&str; 2] = ["_nmos-register._tcp.local.", "_nmos-registration._tcp.local."];
const HEARTBEAT: Duration = Duration::from_secs(5);

// ---- the Tap as the devices' host ----

fn reply_json(r: Result<Reply, String>) -> Result<Value, String> {
    match r? {
        Reply::Json(s, b) => {
            let v: Value = serde_json::from_slice(&b).map_err(|e| e.to_string())?;
            if s >= 400 {
                Err(v["error"].as_str().map(String::from).unwrap_or_else(|| format!("HTTP {s}")))
            } else {
                Ok(v)
            }
        }
        Reply::Empty(s) => Ok(json!({"status": s})),
        Reply::Html(_) => Ok(json!("text/html")),
        Reply::Raw(s, _, b) => {
            let t = String::from_utf8_lossy(&b);
            Ok(json!({"status": s, "body": t.chars().take(4096).collect::<String>()}))
        }
    }
}

pub struct TapHost;

impl Host for TapHost {
    fn get(&self, path: &str) -> Option<Result<Value, String>> {
        wbs_plugin::route_get(path, "").map(reply_json)
    }
    fn post(&self, path: &str, body: &Value) -> Option<Result<Value, String>> {
        wbs_plugin::route_post(path, &body.to_string()).map(reply_json)
    }
    fn control(&self) -> bool {
        state().control
    }
    fn param_value(&self, path: &str) -> Value {
        wbs_plugin::params::value(path)
    }
    fn param_set(&self, path: &str, value: &Value) -> Result<Value, String> {
        wbs_plugin::params::set(path, value)
    }
    fn monitor(&self, key: &str) -> Value {
        // percent-encoded (qs_first decodes)
        let enc: String = key.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.:".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
        let q = format!("key={enc}");
        match wbs_plugin::route_get("/api/bcp008/monitor", &q).map(reply_json) {
            Some(Ok(v)) => v,
            _ => Value::Null,
        }
    }
    fn monitor_set(&self, key: &str, prop: &str, value: &Value) -> Result<Value, String> {
        self.post("/api/bcp008", &json!({"set": {"key": key, "id": prop, "value": value}})).unwrap_or_else(|| Err("no BCP-008 module".into()))
    }
    fn monitor_call(&self, key: &str, method: &str) -> Result<Value, String> {
        self.post("/api/bcp008", &json!({"call": {"key": key, "method": method}})).unwrap_or_else(|| Err("no BCP-008 module".into()))
            .map(|v| v.get("value").cloned().unwrap_or(Value::Null))
    }
}

/// The Tap for one frame of commands: a BCP-008 monitor read once however many of its properties are asked
/// (a controller's walk reads them all in one frame).
#[derive(Default)]
struct FrameHost {
    monitors: std::cell::RefCell<HashMap<String, Value>>,
}

impl Host for FrameHost {
    fn get(&self, path: &str) -> Option<Result<Value, String>> {
        TapHost.get(path)
    }
    fn post(&self, path: &str, body: &Value) -> Option<Result<Value, String>> {
        TapHost.post(path, body)
    }
    fn control(&self) -> bool {
        TapHost.control()
    }
    fn param_value(&self, path: &str) -> Value {
        TapHost.param_value(path)
    }
    fn param_set(&self, path: &str, value: &Value) -> Result<Value, String> {
        TapHost.param_set(path, value)
    }
    fn monitor(&self, key: &str) -> Value {
        if let Some(v) = self.monitors.borrow().get(key) {
            return v.clone();
        }
        // the first ask of a frame: every monitor at once (one walk reads them all)
        if self.monitors.borrow().is_empty() {
            if let Some(Ok(all)) = wbs_plugin::route_get("/api/bcp008/monitors", "").map(reply_json) {
                let mut m = self.monitors.borrow_mut();
                for x in all.as_array().into_iter().flatten() {
                    if let Some(k) = x["key"].as_str() {
                        m.insert(k.to_string(), json!({"props": x["props"], "touchpoints": x["touchpoints"]}));
                    }
                }
                if let Some(v) = m.get(key) {
                    return v.clone();
                }
            }
        }
        let v = TapHost.monitor(key);
        self.monitors.borrow_mut().insert(key.to_string(), v.clone());
        v
    }
    fn monitor_set(&self, key: &str, prop: &str, value: &Value) -> Result<Value, String> {
        self.monitors.borrow_mut().remove(key);
        TapHost.monitor_set(key, prop, value)
    }
    fn monitor_call(&self, key: &str, method: &str) -> Result<Value, String> {
        self.monitors.borrow_mut().remove(key);
        TapHost.monitor_call(key, method)
    }
}

// ---- BCP-008: the bcp008 module's status monitors in its device ----

/// The bcp008 module's monitors as objects of its device now: the blocks whose members changed (notified to whoever
/// subscribed), and every monitor's properties (for the changes since the last look).
fn sync_monitors() -> Vec<(u32, BTreeMap<String, Value>)> {
    let module = model::MONITORS_MODULE;
    if !devices().contains_key(module) {
        return Vec::new();
    }
    let Some(Ok(v)) = wbs_plugin::route_get("/api/bcp008/monitors", "").map(reply_json) else { return Vec::new() };
    let list = v.as_array().cloned().unwrap_or_default();
    let (changed, keys, members) = {
        let mut all = devices();
        let Some(d) = all.get_mut(module) else { return Vec::new() };
        let changed = d.sync_monitors(&list);
        let members: Vec<(u32, Value)> = changed.iter().filter_map(|b| d.get(*b, (2, 2), &TapHost).ok().map(|m| (*b, m))).collect();
        (changed, d.monitor_keys(), members)
    };
    if !changed.is_empty() {
        notify(module, &members.into_iter().map(|(b, m)| (b, (2, 2), m)).collect::<Vec<_>>());
    }
    let by_key: HashMap<&str, &Value> = list.iter().filter_map(|m| Some((m["key"].as_str()?, &m["props"]))).collect();
    keys.into_iter()
        .filter_map(|(oid, k)| by_key.get(k.as_str()).and_then(|p| p.as_object()).map(|p| (oid, p.iter().map(|(a, b)| (a.clone(), b.clone())).collect())))
        .collect()
}

// ---- identity ----

/// A stable UUID (version 5 layout) from a name.
pub fn uuid(name: &str) -> String {
    let h = |seed: u64| name.bytes().fold(seed, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3));
    let (a, b) = (h(0xcbf2_9ce4_8422_2325), h(0x8422_2325_cbf2_9ce4 ^ 0x5bd1_e995));
    let mut x = [0u8; 16];
    x[..8].copy_from_slice(&a.to_be_bytes());
    x[8..].copy_from_slice(&b.to_be_bytes());
    x[6] = (x[6] & 0x0f) | 0x50;
    x[8] = (x[8] & 0x3f) | 0x80;
    let s: String = x.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &s[0..8], &s[8..12], &s[12..16], &s[16..20], &s[20..32])
}

fn host() -> Ipv4Addr {
    wbs_net::host_v4()
}

fn host_name() -> String {
    crate::sdp::host_name()
}

fn node_id() -> String {
    uuid(&format!("wbs-is12-node:{}", host_name()))
}

fn device_id(module: &str) -> String {
    uuid(&format!("wbs-is12-device:{}:{module}", host_name()))
}

fn started() -> f64 {
    static T: OnceLock<f64> = OnceLock::new();
    *T.get_or_init(wbs_common::now_f64)
}

fn version() -> String {
    let t = started();
    format!("{}:{}", t.trunc() as u64, (t.fract() * 1e9) as u64)
}

pub fn href(module: &str) -> String {
    format!("ws://{}:{}/x-nmos/ncp/v1.0/{module}", host(), port())
}

fn iface() -> Option<(String, String)> {
    let out = wbs_common::run_cmd(&["ip", "-o", "-4", "addr", "show"], Duration::from_secs(3))?;
    let want = host().to_string();
    let name = out.lines().find_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        let i = w.iter().position(|x| *x == "inet")?;
        (w.get(i + 1)?.split('/').next()? == want).then(|| w.get(1).map(|n| n.trim_end_matches(':').to_string()))?
    })?;
    let mac = std::fs::read_to_string(format!("/sys/class/net/{name}/address")).ok().map(|m| m.trim().replace(':', "-").to_lowercase())?;
    Some((name, mac))
}

fn iface_cached() -> Option<(String, String)> {
    static I: OnceLock<Option<(String, String)>> = OnceLock::new();
    I.get_or_init(iface).clone()
}

// ---- the devices ----

fn devices() -> MutexGuard<'static, BTreeMap<String, Device>> {
    static D: OnceLock<Mutex<BTreeMap<String, Device>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(BTreeMap::new())).lock().unwrap_or_else(|e| e.into_inner())
}

/// One device per plugged-in plugin, its API blocks from the plugin's own endpoint catalogue.
fn build_devices() {
    let ver = env!("CARGO_PKG_VERSION");
    let labels = state().labels.clone();
    let mut d = devices();
    for p in wbs_plugin::plugins() {
        let name = p.name();
        // the parameter registry's own routes are no module: its parameters are in their modules' devices
        if name.contains(['/', '.', ' ']) || name == "params" {
            continue;
        }
        // the plugin's own endpoint catalogue (Plugin::endpoints): nobody reads another module's sources
        let eps = p.endpoints();
        let paths: Vec<(&str, bool, bool)> = eps.iter().map(|e| (e.path.as_str(), e.get, e.post)).collect();
        let mut dev = Device::new(name, &device_id(name), &format!("{}-{name}", host_name()), ver, &paths);
        let params: Vec<wbs_plugin::params::Param> = wbs_plugin::params::all().into_iter().map(|e| e.param).filter(|p| p.module == name).collect();
        dev.add_params(&params);
        for (oid, l) in labels.get(name).into_iter().flatten() {
            if let Some(o) = dev.objs.get_mut(oid) {
                o.user_label = Some(l.clone());
            }
        }
        d.insert(name.to_string(), dev);
    }
}

fn node_json() -> Value {
    json!({
        "id": node_id(), "version": version(), "label": format!("Ward-Beck Tap {} · IS-12", host_name()),
        "description": "Ward-Beck Audio Tap: every module's API blocks as NMOS IS-12 devices", "tags": {},
        "href": format!("http://{}:{}/", host(), port()), "hostname": host_name(),
        "api": {"versions": ["v1.3"], "endpoints": [{"host": host().to_string(), "port": port(), "protocol": "http", "authorization": false}]},
        "caps": {}, "services": [], "clocks": [{"name": "clk0", "ref_type": "internal"}],
        "interfaces": iface_cached().map(|(n, m)| vec![json!({"chassis_id": null, "port_id": m, "name": n})]).unwrap_or_default(),
    })
}

fn device_json(d: &Device) -> Value {
    json!({
        "id": d.uuid, "version": version(), "label": format!("{} · {}", d.module.to_uppercase(), host_name()),
        "description": format!("Ward-Beck Audio Tap module {}: {} API block(s), {} parameter(s)", d.module, d.live_oids().len(), d.param_oids().len()),
        "tags": {"urn:x-wbs:module": [d.module]}, "type": "urn:x-nmos:device:generic", "node_id": node_id(),
        "senders": [], "receivers": [],
        "controls": [{"type": NCP, "href": href(&d.module), "authorization": false}],
    })
}

fn node_answer(path: &str) -> Option<Value> {
    let p = path.split('?').next().unwrap_or("").trim_end_matches('/');
    let list = |v: &[&str]| Some(json!(v.iter().map(|s| format!("{s}/")).collect::<Vec<_>>()));
    match p {
        "" => list(&["x-nmos"]),
        "/x-nmos" => list(&["node"]),
        "/x-nmos/node" => list(&["v1.3"]),
        "/x-nmos/node/v1.3" => list(&["self", "sources", "flows", "devices", "senders", "receivers"]),
        "/x-nmos/node/v1.3/self" => Some(node_json()),
        "/x-nmos/node/v1.3/devices" => Some(json!(devices().values().map(device_json).collect::<Vec<_>>())),
        "/x-nmos/node/v1.3/sources" | "/x-nmos/node/v1.3/flows" | "/x-nmos/node/v1.3/senders" | "/x-nmos/node/v1.3/receivers" => Some(json!([])),
        _ => {
            let id = p.strip_prefix("/x-nmos/node/v1.3/devices/")?;
            devices().values().find(|d| d.uuid == id).map(device_json)
        }
    }
}

// ---- sessions ----

struct Session {
    id: u64,
    module: String,
    peer: String,
    subs: Arc<Mutex<HashSet<u32>>>,
    tx: Sender<String>,
    since: f64,
}

fn sessions() -> MutexGuard<'static, Vec<Session>> {
    static S: OnceLock<Mutex<Vec<Session>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap_or_else(|e| e.into_inner())
}

fn notification(oid: u32, id: (u32, u32), value: &Value) -> Value {
    json!({"oid": oid, "eventId": {"level": model::PROPERTY_CHANGED.0, "index": model::PROPERTY_CHANGED.1},
           "eventData": {"propertyId": {"level": id.0, "index": id.1}, "changeType": 0, "value": value, "sequenceItemIndex": null}})
}

/// Property-changed notifications to every session of `module` subscribed to the object.
fn notify(module: &str, changes: &[(u32, (u32, u32), Value)]) {
    if changes.is_empty() {
        return;
    }
    for s in sessions().iter().filter(|s| s.module == module) {
        let subs = s.subs.lock().unwrap();
        let n: Vec<Value> = changes.iter().filter(|c| subs.contains(&c.0)).map(|c| notification(c.0, c.1, &c.2)).collect();
        if !n.is_empty() {
            let _ = s.tx.send(json!({"messageType": 2, "notifications": n}).to_string());
        }
    }
}

fn proto_error(status: u16, msg: &str) -> String {
    json!({"messageType": 5, "status": status, "errorMessage": msg}).to_string()
}

/// One text frame in: the frames to send back.
fn handle_text(module: &str, text: &str, subs: &Arc<Mutex<HashSet<u32>>>) -> Vec<String> {
    let Ok(msg) = serde_json::from_str::<Value>(text) else { return vec![proto_error(400, "not JSON")] };
    match msg["messageType"].as_u64() {
        Some(0) => {
            let Some(cmds) = msg["commands"].as_array() else { return vec![proto_error(400, "commands missing")] };
            let mut responses = Vec::new();
            // a copy to work on, once a frame: a Get may call the Tap's own routes (this one included)
            let Some(mut dev) = devices().get(module).cloned() else { return vec![proto_error(404, "device gone")] };
            let host = FrameHost::default();
            for c in cmds {
                // a handle is 1 … 65535
                let Some(handle) = c["handle"].as_u64().filter(|h| (1..=65535).contains(h)) else {
                    return vec![proto_error(400, "a command handle must be a number 1 … 65535")];
                };
                let (Some(oid), Some(l), Some(i)) = (c["oid"].as_u64(), c["methodId"]["level"].as_u64(), c["methodId"]["index"].as_u64()) else {
                    responses.push(json!({"handle": handle, "result": {"status": 400, "errorMessage": "oid and methodId needed"}}));
                    continue;
                };
                let args = if c["arguments"].is_object() { c["arguments"].clone() } else { json!({}) };
                let (result, changes) = dev.invoke(oid as u32, (l as u32, i as u32), &args, &host);
                if !changes.is_empty() {
                    let mut all = devices();
                    if let Some(d) = all.get_mut(module) {
                        for (oid, _, _) in &changes {
                            if let Some(o) = dev.objs.get(oid) {
                                d.objs.insert(*oid, o.clone());
                            }
                        }
                    }
                    drop(all);
                    if changes.iter().any(|c| c.1 == (1, 6)) {
                        let mut st = state();
                        let m = st.labels.entry(module.to_string()).or_default();
                        for o in dev.objs.values() {
                            match &o.user_label {
                                Some(l) => m.insert(o.oid, l.clone()),
                                None => m.remove(&o.oid),
                            };
                        }
                        crate::save(&st);
                    }
                }
                responses.push(json!({"handle": handle, "result": result}));
                notify(module, &changes);
            }
            vec![json!({"messageType": 1, "responses": responses}).to_string()]
        }
        Some(3) => {
            let Some(list) = msg["subscriptions"].as_array() else { return vec![proto_error(400, "subscriptions missing")] };
            let oids: Vec<u32> = list.iter().filter_map(|v| v.as_u64()).map(|v| v as u32).collect();
            *subs.lock().unwrap() = oids.iter().copied().collect();
            vec![json!({"messageType": 4, "subscriptions": oids}).to_string()]
        }
        _ => vec![proto_error(400, "unknown messageType")],
    }
}

fn ws_session(mut ws: WebSocket<TcpStream>, module: String, peer: String) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (tx, rx): (Sender<String>, Receiver<String>) = channel();
    let subs = Arc::new(Mutex::new(HashSet::new()));
    sessions().push(Session { id, module: module.clone(), peer: peer.clone(), subs: subs.clone(), tx, since: wbs_common::now_f64() });
    crate::event(format!("controller {peer} opened {module}"));
    let _ = ws.get_mut().set_read_timeout(Some(Duration::from_millis(50)));
    'run: while !wbs_common::is_shutting_down() {
        match ws.read() {
            Ok(Message::Text(t)) => {
                for out in handle_text(&module, t.as_str(), &subs) {
                    if ws.send(Message::text(out)).is_err() {
                        break 'run;
                    }
                }
            }
            Ok(Message::Binary(_)) => {
                let _ = ws.send(Message::text(proto_error(400, "text frames only (JSON)")));
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
        while let Ok(n) = rx.try_recv() {
            if ws.send(Message::text(n)).is_err() {
                break 'run;
            }
        }
    }
    let _ = ws.close(None);
    let _ = ws.flush();
    // the session's subscriptions go with it
    sessions().retain(|s| s.id != id);
    crate::event(format!("controller {peer} closed {module}"));
}

/// The value a subscribed endpoint last showed, so only a change is sent.
fn watcher() {
    let mut last: HashMap<(String, u32), String> = HashMap::new();
    let mut mon_last: HashMap<u32, BTreeMap<String, Value>> = HashMap::new();
    while !wbs_common::is_shutting_down() {
        std::thread::sleep(Duration::from_secs(1));
        let mut want: HashSet<(String, u32)> = HashSet::new();
        for s in sessions().iter() {
            for oid in s.subs.lock().unwrap().iter() {
                want.insert((s.module.clone(), *oid));
            }
        }
        last.retain(|k, _| want.contains(k));
        // BCP-008: while a controller has the monitors' device open, its list and values every second
        if sessions().iter().any(|s| s.module == model::MONITORS_MODULE) {
            let now = sync_monitors();
            let subs: HashSet<u32> = want.iter().filter(|(m, _)| m == model::MONITORS_MODULE).map(|(_, o)| *o).collect();
            let mut changes = Vec::new();
            for (oid, props) in &now {
                let seen = mon_last.insert(*oid, props.clone());
                if !subs.contains(oid) {
                    continue;
                }
                if let Some(old) = seen {
                    for (k, v) in props {
                        if old.get(k) != Some(v) {
                            if let Some((l, i)) = k.split_once('p').and_then(|(l, i)| Some((l.parse().ok()?, i.parse().ok()?))) {
                                changes.push((*oid, (l, i), v.clone()));
                            }
                        }
                    }
                }
            }
            mon_last.retain(|o, _| now.iter().any(|(n, _)| n == o));
            notify(model::MONITORS_MODULE, &changes);
        } else {
            mon_last.clear();
        }
        if !want.is_empty() {
            // a controller listens: the registry reads its modules at the quick rate
            wbs_plugin::params::want();
        }
        for (module, oid) in want {
            if module == model::MONITORS_MODULE && devices().get(&module).is_some_and(|d| d.monitor_keys().iter().any(|(o, _)| *o == oid)) {
                continue;
            }
            // a parameter: the registry's value, as it is
            let param = devices().get(&module).and_then(|d| d.param_oids().into_iter().find(|(o, _)| *o == oid).map(|(_, p)| p));
            if let Some(path) = param {
                let v = wbs_plugin::params::value(&path);
                let t = v.to_string();
                let key = (module.clone(), oid);
                let changed = last.get(&key).map(|old| *old != t).unwrap_or(false);
                last.insert(key, t);
                if changed {
                    notify(&module, &[(oid, (3, 3), v)]);
                }
                continue;
            }
            let path = devices().get(&module).and_then(|d| d.live_oids().into_iter().find(|(o, _)| *o == oid).map(|(_, p)| p));
            let Some(path) = path else { continue };
            let Some(Ok(v)) = TapHost.get(&path) else { continue };
            let t = v.to_string();
            let key = (module.clone(), oid);
            let changed = last.get(&key).map(|old| *old != t).unwrap_or(false);
            last.insert(key, t);
            if changed {
                notify(&module, &[(oid, (3, 3), json!(v.to_string()))]);
            }
        }
    }
}

// ---- HTTP and the upgrade ----

fn respond(s: &mut TcpStream, code: u16, ctype: &str, body: &str) {
    let reason = match code {
        200 => "OK",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    };
    let _ = write!(
        s,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, OPTIONS\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn conn(mut s: TcpStream) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let peer = s.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    // the request head, peeked: an upgrade is handed to tungstenite unread
    let mut buf = vec![0u8; 16384];
    let start = Instant::now();
    let head = loop {
        let n = match s.peek(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if let Some(i) = buf[..n].windows(4).position(|w| w == b"\r\n\r\n") {
            break String::from_utf8_lossy(&buf[..i + 4]).to_string();
        }
        if n == buf.len() || start.elapsed() > Duration::from_secs(5) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut w = first.split_whitespace();
    let (method, path) = (w.next().unwrap_or(""), w.next().unwrap_or("/").to_string());
    let upgrade = lines.any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("upgrade:") && l.contains("websocket")
    });
    if upgrade {
        let module = path.split('?').next().unwrap_or("").trim_end_matches('/').strip_prefix("/x-nmos/ncp/v1.0/").map(String::from);
        let known = module.as_ref().map(|m| devices().contains_key(m)).unwrap_or(false);
        if !known {
            let _ = s.read(&mut buf[..head.len()]);
            respond(&mut s, 404, "application/json", &json!({"code": 404, "error": format!("no IS-12 device at {path}"), "debug": null}).to_string());
            return;
        }
        let _ = s.set_read_timeout(None);
        if module.as_deref() == Some(model::MONITORS_MODULE) {
            sync_monitors();
        }
        match tungstenite::accept(s) {
            Ok(ws) => ws_session(ws, module.unwrap(), peer),
            Err(e) => wbs_log::warn("IS-12", &format!("upgrade from {peer}: {e}")),
        }
        return;
    }
    // consume the head (GET has no body)
    let mut sink = vec![0u8; head.len()];
    let _ = s.read_exact(&mut sink);
    match method {
        "OPTIONS" => respond(&mut s, 200, "text/plain", ""),
        "GET" | "HEAD" => match node_answer(&path) {
            Some(v) => respond(&mut s, 200, "application/json", &v.to_string()),
            None => respond(&mut s, 404, "application/json", &json!({"code": 404, "error": "not found", "debug": null}).to_string()),
        },
        _ => respond(&mut s, 405, "application/json", &json!({"code": 405, "error": "read only", "debug": null}).to_string()),
    }
}

static SERVING: OnceLock<Option<u16>> = OnceLock::new();

pub fn start() {
    started();
    build_devices();
    let p = port();
    if crate::unserved() {
        wbs_log::info("IS-12", &format!("profile {}: no node on :{p} (it announces nothing)", wbs_common::profile::current().name()));
        let _ = SERVING.set(None);
        return;
    }
    let served = match TcpListener::bind(("0.0.0.0", p)) {
        Ok(l) => {
            std::thread::Builder::new()
                .name("is12-node".into())
                .spawn(move || {
                    for c in l.incoming().flatten() {
                        std::thread::Builder::new().name("is12-conn".into()).spawn(move || conn(c)).ok();
                    }
                })
                .ok();
            wbs_log::info("IS-12", &format!("node on :{p}: {} device(s), IS-12 at ws://{}:{p}/x-nmos/ncp/v1.0/<module>", devices().len(), host()));
            Some(p)
        }
        Err(e) => {
            wbs_log::warn("IS-12", &format!("IS-12 off: :{p}: {e}"));
            None
        }
    };
    let _ = SERVING.set(served);
    if served.is_none() {
        return;
    }
    std::thread::Builder::new().name("is12-watch".into()).spawn(watcher).ok();
    std::thread::Builder::new().name("is12-registrar".into()).spawn(registrar).ok();
    for ty in REGISTRY_TYPES {
        std::thread::Builder::new().name("is12-registries".into()).spawn(move || browse_registries(ty)).ok();
    }
}

// ---- registration ----

pub(crate) fn mdns() -> Option<&'static mdns_sd::ServiceDaemon> {
    static D: OnceLock<Option<mdns_sd::ServiceDaemon>> = OnceLock::new();
    D.get_or_init(|| match mdns_sd::ServiceDaemon::new() {
        Ok(d) => Some(d),
        Err(e) => {
            wbs_log::warn("IS-12", &format!("Bonjour off: {e}"));
            None
        }
    })
    .as_ref()
}

#[derive(Clone)]
struct Registry {
    url: String,
    pri: i64,
}

fn registries() -> MutexGuard<'static, HashMap<String, Registry>> {
    static R: OnceLock<Mutex<HashMap<String, Registry>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner())
}

static REGISTERED: Mutex<Option<String>> = Mutex::new(None);
static NODE_MDNS: Mutex<Option<String>> = Mutex::new(None);

fn browse_registries(ty: &'static str) {
    let Some(d) = mdns() else { return };
    let Ok(rx) = d.browse(ty) else { return };
    while let Ok(ev) = rx.recv() {
        match ev {
            mdns_sd::ServiceEvent::ServiceResolved(info) => {
                let get = |k: &str| info.get_property_val_str(k).map(|v| v.to_string());
                let v13 = get("api_ver").map(|v| v.split(',').any(|x| x.trim() == "v1.3")).unwrap_or(false);
                let http = get("api_proto").map(|v| v == "http").unwrap_or(true);
                let Some(ip) = info.get_addresses_v4().into_iter().find(|a| !a.is_loopback()).or_else(|| info.get_addresses_v4().into_iter().next()) else { continue };
                if v13 && http {
                    let pri = get("pri").and_then(|p| p.parse().ok()).unwrap_or(100);
                    registries().insert(info.get_fullname().to_string(), Registry { url: format!("http://{ip}:{}", info.get_port()), pri });
                }
            }
            mdns_sd::ServiceEvent::ServiceRemoved(_, full) => {
                registries().remove(&full);
            }
            _ => {}
        }
    }
}

fn advertise(on: bool) {
    let Some(d) = mdns() else { return };
    let mut m = NODE_MDNS.lock().unwrap();
    if on && m.is_none() {
        let props = [("api_proto", "http"), ("api_ver", "v1.3"), ("api_auth", "false"), ("pri", "100")];
        let name = format!("Ward-Beck Tap {} IS-12", host_name());
        if let Ok(info) = mdns_sd::ServiceInfo::new(NODE_TYPE, &name, &crate::sdp::mdns_host(), host().to_string(), port(), &props[..]) {
            let full = info.get_fullname().to_string();
            if d.register(info).is_ok() {
                *m = Some(full);
            }
        }
    } else if !on {
        if let Some(full) = m.take() {
            if let Ok(rx) = d.unregister(&full) {
                let _ = rx.recv_timeout(Duration::from_millis(500));
            }
        }
    }
}

/// {"mode": "registered" | "peer-to-peer" | null, "registry": url}
fn mode() -> Value {
    let reg = REGISTERED.lock().unwrap().clone();
    let peer = NODE_MDNS.lock().unwrap().is_some();
    json!({"mode": if reg.is_some() { Some("registered") } else if peer { Some("peer-to-peer") } else { None }, "registry": reg})
}

fn resources() -> Vec<(&'static str, String, Value)> {
    let mut v = vec![("node", node_id(), node_json())];
    for d in devices().values() {
        v.push(("device", d.uuid.clone(), device_json(d)));
    }
    v
}

/// Registers the node and its devices with the best registry heard, heartbeats; peer to peer with none.
fn registrar() {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();
    let mut sent: HashSet<String> = HashSet::new();
    let mut current: Option<String> = None;
    let mut failed: HashSet<String> = HashSet::new();
    let mut last_hb = Instant::now() - HEARTBEAT;
    let mut no_registry_since: Option<Instant> = None;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let quitting = wbs_common::is_shutting_down();
        let on = state().advertise && !quiet();
        if !on || quitting {
            if let Some(url) = current.take() {
                let _ = agent.delete(&format!("{url}/x-nmos/registration/v1.3/resource/nodes/{}", node_id())).call();
                crate::event(format!("node left {url}"));
            }
            sent.clear();
            *REGISTERED.lock().unwrap() = None;
            advertise(false);
            if quitting {
                return;
            }
            continue;
        }
        if current.is_none() {
            let mut regs: Vec<Registry> = registries().values().cloned().collect();
            if !regs.is_empty() && regs.iter().all(|r| failed.contains(&r.url)) {
                failed.clear();
            }
            regs.retain(|r| !failed.contains(&r.url));
            regs.sort_by_key(|r| r.pri);
            if let Some(r) = regs.first() {
                current = Some(r.url.clone());
                last_hb = Instant::now() - HEARTBEAT;
            }
        }
        let Some(url) = current.clone() else {
            *REGISTERED.lock().unwrap() = None;
            if no_registry_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(5) {
                advertise(true);
            }
            continue;
        };
        no_registry_since = None;
        advertise(false);
        let base = format!("{url}/x-nmos/registration/v1.3");
        let mut ok = true;
        for (t, id, data) in resources() {
            if sent.contains(&id) {
                continue;
            }
            match agent.post(&format!("{base}/resource")).set("Content-Type", "application/json").send_string(&json!({"type": t, "data": data}).to_string()) {
                Ok(_) => {
                    sent.insert(id);
                }
                Err(e) => {
                    wbs_log::warn("IS-12", &format!("register {t} at {url}: {e}"));
                    ok = false;
                    break;
                }
            }
        }
        if ok && last_hb.elapsed() >= HEARTBEAT {
            last_hb = Instant::now();
            match agent.post(&format!("{base}/health/nodes/{}", node_id())).send_bytes(&[]) {
                Ok(_) => {}
                Err(ureq::Error::Status(404, _)) => sent.clear(),
                Err(e) => {
                    wbs_log::warn("IS-12", &format!("heartbeat to {url}: {e}"));
                    ok = false;
                }
            }
        }
        if ok {
            failed.clear();
            if REGISTERED.lock().unwrap().as_deref() != Some(url.as_str()) {
                crate::event(format!("node registered with {url}"));
            }
            *REGISTERED.lock().unwrap() = Some(url);
        } else {
            failed.insert(url);
            current = None;
            sent.clear();
            *REGISTERED.lock().unwrap() = None;
        }
    }
}

/// The node for GET /api/plugins: (port served, on NMOS now, IS-04 devices, control sessions). No address lookup.
pub fn facts() -> (Option<u16>, bool, usize, usize) {
    let on_air = REGISTERED.lock().unwrap().is_some() || NODE_MDNS.lock().unwrap().is_some();
    let sessions = sessions().len();
    (SERVING.get().copied().flatten(), on_air, devices().len(), sessions)
}

/// The transmitters for GET /api/is12.
pub fn status(advertise: bool, control: bool) -> Value {
    let ss = sessions();
    let per: HashMap<String, Vec<Value>> = ss.iter().fold(HashMap::new(), |mut m, s| {
        m.entry(s.module.clone()).or_default().push(json!({"peer": s.peer, "since": s.since, "subscriptions": s.subs.lock().unwrap().len()}));
        m
    });
    drop(ss);
    let devs: Vec<Value> = devices()
        .values()
        .map(|d| {
            let mut m = d.summary();
            m.insert("href".into(), json!(href(&d.module)));
            m.insert("sessions".into(), json!(per.get(&d.module).cloned().unwrap_or_default()));
            Value::Object(m)
        })
        .collect();
    json!({
        "port": SERVING.get().copied().flatten(), "advertise": advertise, "control": control,
        "node_id": node_id(), "node": format!("http://{}:{}/x-nmos/node/v1.3/", host(), port()),
        "registration": mode(), "devices": devs,
    })
}
