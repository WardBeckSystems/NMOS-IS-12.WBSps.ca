// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! The receivers: every IS-12 control out there, and a controller for the one the page opens.
//!
//! Finding them: NMOS nodes on Bonjour (_nmos-node._tcp) and query APIs (_nmos-query._tcp), the Tap's own node, and
//! URLs added by hand (ws:// an IS-12 endpoint; http:// a node or a query API). Every device's controls of type
//! urn:x-nmos:control:ncp… are its IS-12 endpoints. Looked for every 10 s, only while the page asks (lazy).
//!
//! Opening one: WebSocket, GetMemberDescriptors(recurse) on the root, GetControlClass(includeInherited) for every
//! class it uses (the standard's own descriptors when the device has no class manager), Get on every property,
//! a subscription to every object, then property-changed notifications kept in the tree. Closed 20 s after the page
//! stops asking.

use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

use crate::model;
use crate::server::NCP;

const KEEP_OPEN: Duration = Duration::from_secs(20);
const LOOK_EVERY: Duration = Duration::from_secs(10);
const BIG: usize = 4000;

/// One IS-12 control heard.
#[derive(Clone, Debug)]
struct Endpoint {
    href: String,
    label: String,
    device_id: String,
    node: String,
    via: String,
    mine: bool,
    seen: f64,
}

fn endpoints() -> MutexGuard<'static, BTreeMap<String, Endpoint>> {
    static E: OnceLock<Mutex<BTreeMap<String, Endpoint>>> = OnceLock::new();
    E.get_or_init(|| Mutex::new(BTreeMap::new())).lock().unwrap_or_else(|e| e.into_inner())
}

/// NMOS APIs heard on Bonjour: full name → ("node" | "query", base url, name).
fn apis() -> MutexGuard<'static, BTreeMap<String, (&'static str, String, String)>> {
    static A: OnceLock<Mutex<BTreeMap<String, (&'static str, String, String)>>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(BTreeMap::new())).lock().unwrap_or_else(|e| e.into_inner())
}

static ASKED: Mutex<Option<Instant>> = Mutex::new(None);
static SOON: AtomicBool = AtomicBool::new(true);

pub fn refresh_soon() {
    SOON.store(true, Ordering::Relaxed);
}

fn asked_lately() -> bool {
    ASKED.lock().unwrap().map(|t| t.elapsed() < Duration::from_secs(30)).unwrap_or(false)
}

// ---- finding ----

fn browse(ty: &'static str, kind: &'static str) {
    let Some(d) = crate::server::mdns() else { return };
    let Ok(rx) = d.browse(ty) else { return };
    while let Ok(ev) = rx.recv() {
        match ev {
            mdns_sd::ServiceEvent::ServiceResolved(info) => {
                let addrs = info.get_addresses_v4();
                let Some(ip) = addrs.iter().find(|a| !a.is_loopback()).or(addrs.iter().next()) else { continue };
                let full = info.get_fullname().to_string();
                let name = full.split("._").next().unwrap_or(&full).replace("\\032", " ");
                apis().insert(full, (kind, format!("http://{ip}:{}", info.get_port()), name));
                refresh_soon();
            }
            mdns_sd::ServiceEvent::ServiceRemoved(_, full) => {
                apis().remove(&full);
            }
            _ => {}
        }
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(2)).build()
}

fn get_json(a: &ureq::Agent, url: &str) -> Option<Value> {
    serde_json::from_str(&a.get(url).call().ok()?.into_string().ok()?).ok()
}

/// The newest v1.x a versioned API lists ("v1.3/" …).
fn newest(a: &ureq::Agent, url: &str) -> Option<String> {
    let v = get_json(a, url)?;
    let mut vs: Vec<String> = v.as_array()?.iter().filter_map(|x| x.as_str()).map(|s| s.trim_end_matches('/').to_string()).filter(|s| s.starts_with("v1.")).collect();
    vs.sort_by_key(|s| s[3..].parse::<u32>().unwrap_or(0));
    vs.pop()
}

/// The IS-12 endpoints of a device list.
fn from_devices(devs: &Value, node: &str, via: &str, out: &mut Vec<Endpoint>) {
    let me = crate::server::uuid(&format!("wbs-is12-node:{}", crate::sdp::host_name()));
    for d in devs.as_array().into_iter().flatten() {
        for c in d["controls"].as_array().into_iter().flatten() {
            let (Some(t), Some(h)) = (c["type"].as_str(), c["href"].as_str()) else { continue };
            if t.starts_with("urn:x-nmos:control:ncp") {
                out.push(Endpoint {
                    href: h.to_string(),
                    label: d["label"].as_str().unwrap_or("").to_string(),
                    device_id: d["id"].as_str().unwrap_or("").to_string(),
                    node: node.to_string(),
                    via: via.to_string(),
                    mine: d["node_id"].as_str() == Some(me.as_str()),
                    seen: wbs_common::now_f64(),
                });
            }
        }
    }
}

fn look() {
    let a = agent();
    let mut found: Vec<Endpoint> = Vec::new();
    let mut bases: Vec<(&'static str, String, String)> = apis().values().cloned().collect();
    bases.push(("node", format!("http://127.0.0.1:{}", crate::port()), "this Tap".into()));
    let manual = crate::state().manual.clone();
    for m in &manual {
        if m.starts_with("ws://") || m.starts_with("wss://") {
            found.push(Endpoint { href: m.clone(), label: m.clone(), device_id: String::new(), node: "added by hand".into(), via: "manual".into(), mine: false, seen: wbs_common::now_f64() });
        } else {
            let b = m.trim_end_matches('/').to_string();
            bases.push(("node", b.clone(), b.clone()));
            bases.push(("query", b.clone(), b));
        }
    }
    let mut done = HashSet::new();
    for (kind, base, name) in bases {
        if !done.insert((kind, base.clone())) {
            continue;
        }
        let Some(v) = newest(&a, &format!("{base}/x-nmos/{kind}/")) else { continue };
        let Some(devs) = get_json(&a, &format!("{base}/x-nmos/{kind}/{v}/devices")) else { continue };
        let node = if kind == "node" {
            get_json(&a, &format!("{base}/x-nmos/node/{v}/self")).and_then(|n| n["label"].as_str().map(String::from)).unwrap_or(name)
        } else {
            format!("registry {name}")
        };
        from_devices(&devs, &node, kind, &mut found);
    }
    let mut e = endpoints();
    let now = wbs_common::now_f64();
    let fresh: HashSet<String> = found.iter().map(|f| f.href.clone()).collect();
    for f in found {
        let new = !e.contains_key(&f.href);
        if new {
            crate::event(format!("IS-12 found: {} ({})", f.label, f.href));
        }
        e.insert(f.href.clone(), f);
    }
    // gone: not heard for a minute
    e.retain(|h, x| fresh.contains(h) || now - x.seen < 60.0);
}

fn finder() {
    let mut last = Instant::now() - LOOK_EVERY;
    while !wbs_common::is_shutting_down() {
        std::thread::sleep(Duration::from_millis(250));
        if !asked_lately() {
            continue;
        }
        if SOON.swap(false, Ordering::Relaxed) || last.elapsed() >= LOOK_EVERY {
            last = Instant::now();
            look();
        }
    }
}

pub fn start() {
    std::thread::Builder::new().name("is12-find-nodes".into()).spawn(|| browse("_nmos-node._tcp.local.", "node")).ok();
    std::thread::Builder::new().name("is12-find-query".into()).spawn(|| browse("_nmos-query._tcp.local.", "query")).ok();
    std::thread::Builder::new().name("is12-finder".into()).spawn(finder).ok();
}

// ---- the controller ----

struct Cmd {
    oid: u32,
    method: Value,
    args: Value,
    reply: Sender<Value>,
}

#[derive(Default)]
struct Tree {
    state: String,
    error: Option<String>,
    /// oid → {oid, owner, role, path, depth, classId, className, props: [..], methods: [..]}
    objects: BTreeMap<u32, Value>,
    order: Vec<u32>,
    notifications: u64,
}

struct Open {
    wanted: Instant,
    tree: Arc<Mutex<Tree>>,
    tx: Sender<Cmd>,
    started: Instant,
}

fn open() -> MutexGuard<'static, HashMap<String, Open>> {
    static O: OnceLock<Mutex<HashMap<String, Open>>> = OnceLock::new();
    O.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner())
}

/// The page wants `href` open.
/// The controller for GET /api/plugins: (controls heard, of them on other hosts, open now).
pub fn facts() -> (usize, usize, usize) {
    let (heard, others) = { let e = endpoints(); (e.len(), e.values().filter(|x| !x.mine).count()) };
    (heard, others, open().len())
}

pub fn want(href: &str) {
    let mut o = open();
    if let Some(x) = o.get_mut(href) {
        x.wanted = Instant::now();
        let dead = matches!(x.tree.lock().unwrap().state.as_str(), "closed" | "error");
        // a dropped one is tried again after 5 s
        if !(dead && x.started.elapsed() > Duration::from_secs(5)) {
            return;
        }
    }
    let (tx, rx) = channel();
    let tree = Arc::new(Mutex::new(Tree { state: "connecting".into(), ..Default::default() }));
    o.insert(href.to_string(), Open { wanted: Instant::now(), tree: tree.clone(), tx, started: Instant::now() });
    let h = href.to_string();
    std::thread::Builder::new()
        .name("is12-controller".into())
        .spawn(move || {
            let r = client(&h, &tree, rx);
            let mut t = tree.lock().unwrap();
            match r {
                Ok(()) => t.state = "closed".into(),
                Err(e) => {
                    t.state = "error".into();
                    t.error = Some(e.clone());
                    drop(t);
                    crate::event(format!("IS-12 {h}: {e}"));
                }
            }
        })
        .ok();
}

/// A command from the page to an open device: its result.
pub fn command(href: &str, oid: u32, method: Value, args: Value) -> Result<Value, String> {
    let tx = open().get(href).map(|o| o.tx.clone()).ok_or("not open: open the device first")?;
    let (rtx, rrx) = channel();
    tx.send(Cmd { oid, method, args, reply: rtx }).map_err(|_| "the connection is closed".to_string())?;
    rrx.recv_timeout(Duration::from_secs(5)).map_err(|_| "no answer in 5 s".to_string())
}

fn parse_ws(href: &str) -> Result<(String, u16), String> {
    if href.starts_with("wss://") {
        return Err("wss:// (TLS) is not supported by this controller".into());
    }
    let rest = href.strip_prefix("ws://").ok_or("not a ws:// URL")?;
    let hostport = rest.split('/').next().unwrap_or("");
    let (h, p) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.trim_matches(['[', ']']).to_string(), p.parse().map_err(|_| "bad port")?),
        None => (hostport.to_string(), 80),
    };
    Ok((h, p))
}

struct Conn {
    ws: WebSocket<TcpStream>,
    next: u64,
}

fn pid(v: &Value) -> Option<(u64, u64)> {
    Some((v["level"].as_u64()?, v["index"].as_u64()?))
}

/// A notification into the tree.
fn apply(tree: &Arc<Mutex<Tree>>, msg: &Value) {
    let mut t = tree.lock().unwrap();
    for n in msg["notifications"].as_array().into_iter().flatten() {
        let Some(oid) = n["oid"].as_u64() else { continue };
        let Some(id) = pid(&n["eventData"]["propertyId"]) else { continue };
        let ct = n["eventData"]["changeType"].as_u64().unwrap_or(0);
        let value = n["eventData"]["value"].clone();
        let idx = n["eventData"]["sequenceItemIndex"].as_u64();
        t.notifications += 1;
        if let Some(o) = t.objects.get_mut(&(oid as u32)) {
            if let Some(p) = o["props"].as_array_mut().and_then(|a| a.iter_mut().find(|p| pid(&p["id"]) == Some(id))) {
                match (ct, idx) {
                    // ValueChanged
                    (0, _) => p["value"] = value,
                    // SequenceItemAdded / Changed / Removed
                    (1, _) => {
                        if let Some(a) = p["value"].as_array_mut() {
                            a.push(value)
                        }
                    }
                    (2, Some(i)) => {
                        if let Some(x) = p["value"].as_array_mut().and_then(|a| a.get_mut(i as usize)) {
                            *x = value
                        }
                    }
                    (3, Some(i)) => {
                        if let Some(a) = p["value"].as_array_mut() {
                            if (i as usize) < a.len() {
                                a.remove(i as usize);
                            }
                        }
                    }
                    _ => {}
                }
                p["changed"] = json!(wbs_common::now_f64());
            }
        }
    }
}

impl Conn {
    /// Send `cmds` (oid, methodId, arguments) in one frame and wait for every response (in order).
    fn call(&mut self, cmds: &[(u32, Value, Value)], tree: &Arc<Mutex<Tree>>) -> Result<Vec<Value>, String> {
        if cmds.is_empty() {
            return Ok(Vec::new());
        }
        // handles are 1 … 65535
        if self.next + cmds.len() as u64 > 65535 {
            self.next = 1;
        }
        let first = self.next;
        let list: Vec<Value> = cmds
            .iter()
            .enumerate()
            .map(|(i, (oid, m, a))| json!({"handle": first + i as u64, "oid": oid, "methodId": m, "arguments": a}))
            .collect();
        self.next += cmds.len() as u64;
        self.ws.send(Message::text(json!({"messageType": 0, "commands": list}).to_string())).map_err(|e| e.to_string())?;
        let mut got: HashMap<u64, Value> = HashMap::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while got.len() < cmds.len() {
            if Instant::now() > deadline {
                return Err("no answer in 10 s".into());
            }
            match self.read()? {
                Some(m) if m["messageType"] == 1 => {
                    for r in m["responses"].as_array().into_iter().flatten() {
                        if let Some(h) = r["handle"].as_u64() {
                            got.insert(h, r["result"].clone());
                        }
                    }
                }
                Some(m) if m["messageType"] == 2 => apply(tree, &m),
                Some(m) if m["messageType"] == 5 => return Err(format!("device error {}: {}", m["status"], m["errorMessage"].as_str().unwrap_or(""))),
                _ => {}
            }
        }
        Ok((0..cmds.len()).map(|i| got.remove(&(first + i as u64)).unwrap_or(Value::Null)).collect())
    }

    /// One message, or None after the read time-out.
    fn read(&mut self) -> Result<Option<Value>, String> {
        match self.ws.read() {
            Ok(Message::Text(t)) => Ok(serde_json::from_str(t.as_str()).ok()),
            Ok(Message::Close(_)) => Err("closed by the device".into()),
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
}

fn client(href: &str, tree: &Arc<Mutex<Tree>>, rx: Receiver<Cmd>) -> Result<(), String> {
    let (h, p) = parse_ws(href)?;
    let addr = (h.as_str(), p).to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no address")?;
    let s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|e| format!("connect: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let (ws, _) = tungstenite::client(href, s).map_err(|e| format!("WebSocket: {e}"))?;
    let mut c = Conn { ws, next: 1 };
    c.ws.get_mut().set_read_timeout(Some(Duration::from_millis(100))).ok();
    tree.lock().unwrap().state = "walking".into();

    // the tree
    let members = c.call(&[(1, json!({"level": 2, "index": 1}), json!({"recurse": true}))], tree)?.remove(0);
    if members["status"] != 200 {
        return Err(format!("GetMemberDescriptors: {} {}", members["status"], members["errorMessage"].as_str().unwrap_or("")));
    }
    let mut objs: Vec<Value> = vec![json!({"oid": 1, "role": "root", "classId": [1, 1], "owner": null, "userLabel": null, "description": "root block"})];
    objs.extend(members["value"].as_array().cloned().unwrap_or_default());
    // the classes: from the device's class manager, else the standard's
    let cm = objs.iter().find(|m| m["classId"] == json!([1, 3, 2])).and_then(|m| m["oid"].as_u64());
    let mut cids: Vec<Value> = Vec::new();
    for o in &objs {
        if !cids.contains(&o["classId"]) {
            cids.push(o["classId"].clone());
        }
    }
    let mut classes: HashMap<String, Value> = HashMap::new();
    if let Some(cm) = cm {
        let cmds: Vec<(u32, Value, Value)> = cids.iter().map(|c| (cm as u32, json!({"level": 3, "index": 1}), json!({"classId": c, "includeInherited": true}))).collect();
        for (c, r) in cids.iter().zip(c.call(&cmds, tree)?) {
            if r["status"] == 200 {
                classes.insert(c.to_string(), r["value"].clone());
            }
        }
    }
    for c in &cids {
        if !classes.contains_key(&c.to_string()) {
            // the nearest standard class
            let mut id: Vec<i64> = c.as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
            while !id.is_empty() {
                if let Some(d) = model::class_descriptor(&id, true) {
                    classes.insert(c.to_string(), d);
                    break;
                }
                id = model::parent(&id).unwrap_or_default();
            }
        }
    }
    // role paths and depth
    let by_oid: HashMap<u64, Value> = objs.iter().filter_map(|o| Some((o["oid"].as_u64()?, o.clone()))).collect();
    let path_of = |oid: u64| {
        let mut p = Vec::new();
        let mut at = by_oid.get(&oid);
        while let Some(o) = at {
            p.push(o["role"].as_str().unwrap_or("?").to_string());
            at = o["owner"].as_u64().filter(|w| *w != o["oid"].as_u64().unwrap_or(0)).and_then(|w| by_oid.get(&w));
        }
        p.reverse();
        p
    };
    // every property of every object
    let mut gets: Vec<(u32, Value, Value)> = Vec::new();
    let mut want: Vec<(u32, Value)> = Vec::new();
    for o in &objs {
        let oid = o["oid"].as_u64().unwrap_or(0) as u32;
        let cls = classes.get(&o["classId"].to_string());
        for p in cls.and_then(|c| c["properties"].as_array()).into_iter().flatten() {
            gets.push((oid, json!({"level": 1, "index": 1}), json!({"id": p["id"]})));
            want.push((oid, p.clone()));
        }
    }
    let mut values = Vec::new();
    for chunk in gets.chunks(100) {
        values.extend(c.call(chunk, tree)?);
    }
    {
        let mut t = tree.lock().unwrap();
        for o in &objs {
            let oid = o["oid"].as_u64().unwrap_or(0) as u32;
            let cls = classes.get(&o["classId"].to_string()).cloned().unwrap_or(Value::Null);
            let path = path_of(oid as u64);
            let props: Vec<Value> = want
                .iter()
                .zip(&values)
                .filter(|((w, _), _)| *w == oid)
                .map(|((_, p), r)| {
                    json!({"id": p["id"], "name": p["name"], "typeName": p["typeName"], "readOnly": p["isReadOnly"], "nullable": p["isNullable"],
                           "sequence": p["isSequence"], "status": r["status"], "value": r["value"], "error": r["errorMessage"]})
                })
                .collect();
            let methods: Vec<Value> = cls["methods"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| json!({"id": m["id"], "name": m["name"], "params": m["parameters"].as_array().map(|a| a.iter().map(|p| p["name"].clone()).collect::<Vec<_>>()).unwrap_or_default()}))
                .collect();
            t.objects.insert(oid, json!({
                "oid": oid, "owner": o["owner"], "role": o["role"], "path": path, "depth": path.len().saturating_sub(1),
                "classId": o["classId"], "className": cls["name"], "description": o["description"], "props": props, "methods": methods,
            }));
            t.order.push(oid);
        }
    }
    // every object subscribed
    let oids: Vec<u32> = tree.lock().unwrap().order.clone();
    c.ws.send(Message::text(json!({"messageType": 3, "subscriptions": oids}).to_string())).map_err(|e| e.to_string())?;
    tree.lock().unwrap().state = "live".into();

    // live: notifications in, the page's commands out
    let mut pending: HashMap<u64, (Cmd, u32)> = HashMap::new();
    loop {
        if wbs_common::is_shutting_down() {
            return Ok(());
        }
        let wanted = open().get(href).map(|o| o.wanted.elapsed() < KEEP_OPEN).unwrap_or(false);
        if !wanted {
            let _ = c.ws.close(None);
            open().remove(href);
            return Ok(());
        }
        while let Ok(cmd) = rx.try_recv() {
            let h = c.next;
            c.next = if c.next >= 65535 { 1 } else { c.next + 1 };
            let f = json!({"messageType": 0, "commands": [{"handle": h, "oid": cmd.oid, "methodId": cmd.method, "arguments": cmd.args}]});
            c.ws.send(Message::text(f.to_string())).map_err(|e| e.to_string())?;
            pending.insert(h, (cmd, 0));
        }
        match c.read()? {
            Some(m) if m["messageType"] == 2 => apply(tree, &m),
            Some(m) if m["messageType"] == 1 => {
                for r in m["responses"].as_array().into_iter().flatten() {
                    let Some((cmd, _)) = r["handle"].as_u64().and_then(|h| pending.remove(&h)) else { continue };
                    // a Set that worked: the value in the tree too (a device need not tell its own controller)
                    if cmd.method == json!({"level": 1, "index": 2}) && r["result"]["status"] == 200 {
                        let n = json!({"notifications": [{"oid": cmd.oid, "eventData": {"propertyId": cmd.args["id"], "changeType": 0, "value": cmd.args["value"]}}]});
                        apply(tree, &n);
                    }
                    let _ = cmd.reply.send(r["result"].clone());
                }
            }
            _ => {}
        }
    }
}

/// A value for the page: a big one is cut to a preview.
fn small(v: &Value) -> Value {
    let t = v.to_string();
    if t.len() <= BIG {
        v.clone()
    } else {
        json!({"_cut": true, "size": t.len(), "preview": t.chars().take(600).collect::<String>()})
    }
}

/// The receivers for GET /api/is12.
pub fn status(opened: Option<&str>) -> Value {
    *ASKED.lock().unwrap() = Some(Instant::now());
    let list: Vec<Value> = endpoints()
        .values()
        .map(|e| json!({"href": e.href, "label": e.label, "device_id": e.device_id, "node": e.node, "via": e.via, "mine": e.mine, "seen": e.seen}))
        .collect();
    let tree = opened.and_then(|h| open().get(h).map(|o| o.tree.clone())).map(|t| {
        let t = t.lock().unwrap();
        let objs: Vec<Value> = t
            .order
            .iter()
            .filter_map(|o| t.objects.get(o))
            .map(|o| {
                let mut o = o.clone();
                if let Some(ps) = o["props"].as_array_mut() {
                    for p in ps {
                        p["value"] = small(&p["value"]);
                    }
                }
                o
            })
            .collect();
        json!({"href": opened, "state": t.state, "error": t.error, "notifications": t.notifications, "objects": objs})
    });
    json!({"endpoints": list, "open": tree, "apis": apis().values().map(|(k, b, n)| json!({"kind": k, "base": b, "name": n})).collect::<Vec<_>>(),
           "manual": crate::state().manual.clone(), "control_type": NCP})
}
