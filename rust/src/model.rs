// Copyright (c) 2016 Tony Kuzub. All rights reserved. Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca). Distribution and reuse, in part or in any form, is strictly frowned upon; usage and permissions: 1@like.audio
//! The MS-05-02 device model of one Tap module, and the generic methods every object answers.
//!
//! A module's device: root block (oid 1, role "root"), NcDeviceManager (2), NcClassManager (3), then one
//! WbsApiEndpoint worker per /api path the module answers (4…). A WbsApiEndpoint (class [1, 2, 0, 1]: NcWorker, no
//! IEEE OUI so authority key 0) holds the path (3p1), its methods (3p2), what GET answers (3p3) and what the last Post
//! answered (3p4), both as JSON text (NcString: every property typed); Post (3m1) sends a body (JSON text, or a JSON
//! object) to the path, when the Tap allows control from the network.
//!
//! The class and datatype descriptors are the AMWA MS-05-02 models themselves (models/, bundled by build.rs), so a
//! controller sees exactly the standard's.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

mod generated {
    include!(concat!(env!("OUT_DIR"), "/generated.rs"));
}
pub use generated::API;

pub const NC_VERSION: &str = "v1.0.0";
pub const ENDPOINT_CLASS: [i64; 4] = [1, 2, 0, 1];
pub const PROPERTY_CHANGED: (u32, u32) = (1, 1);

/// NcMethodStatus
pub mod st {
    pub const OK: u16 = 200;
    pub const BAD_COMMAND: u16 = 400;
    pub const UNAUTHORIZED: u16 = 401;
    pub const BAD_OID: u16 = 404;
    pub const READONLY: u16 = 405;
    pub const INVALID: u16 = 406;
    pub const INDEX: u16 = 414;
    pub const PARAMETER: u16 = 417;
    pub const DEVICE_ERROR: u16 = 500;
    pub const METHOD_NI: u16 = 501;
    pub const PROPERTY_NI: u16 = 502;
}

// ---- class and datatype descriptors ----

struct Registry {
    classes: Vec<Value>,
    datatypes: Vec<Value>,
}

fn endpoint_class() -> Value {
    let prop = |i: u32, name: &str, ty: Value, seq: bool, nullable: bool, d: &str| {
        json!({"description": d, "id": {"level": 3, "index": i}, "name": name, "typeName": ty, "isReadOnly": true,
               "isNullable": nullable, "isSequence": seq, "isDeprecated": false, "constraints": null})
    };
    json!({
        "description": "A Ward-Beck Tap module's API block: one /api path. value is what GET answers; Post sends a body to it",
        "classId": ENDPOINT_CLASS, "name": "WbsApiEndpoint", "fixedRole": null,
        "properties": [
            prop(1, "path", json!("NcString"), false, false, "The Tap API path"),
            prop(2, "methods", json!("NcString"), true, false, "The HTTP methods the path answers (GET, POST)"),
            prop(3, "value", json!("NcString"), false, true, "What GET answers, as JSON text (null for a POST-only path)"),
            prop(4, "lastResult", json!("NcString"), false, true, "What the last Post answered, as JSON text"),
        ],
        "methods": [{
            "description": "POST a body to the path (only while the Tap allows control from the network)",
            "id": {"level": 3, "index": 1}, "name": "Post", "resultDatatype": "NcMethodResultPropertyValue",
            "parameters": [{"description": "The body, JSON text", "name": "body", "typeName": "NcString", "isNullable": true, "isSequence": false, "constraints": null}],
            "isDeprecated": false,
        }],
        "events": [],
    })
}

fn registry() -> &'static Registry {
    static R: OnceLock<Registry> = OnceLock::new();
    R.get_or_init(|| {
        let parse = |t: &&str| serde_json::from_str::<Value>(t).ok();
        let mut classes: Vec<Value> = generated::CLASSES.iter().filter_map(parse).collect();
        classes.push(endpoint_class());
        let mut datatypes: Vec<Value> = [
            ("NcBoolean", "Boolean primitive type"), ("NcInt16", "short"), ("NcInt32", "long"), ("NcInt64", "longlong"),
            ("NcUint16", "unsignedshort"), ("NcUint32", "unsignedlong"), ("NcUint64", "unsignedlonglong"),
            ("NcFloat32", "unrestrictedfloat"), ("NcFloat64", "unrestricteddouble"), ("NcString", "UTF-8 string"),
        ]
        .iter()
        .map(|(n, d)| json!({"description": d, "name": n, "type": 0, "constraints": null}))
        .collect();
        datatypes.extend(generated::DATATYPES.iter().filter_map(parse));
        Registry { classes, datatypes }
    })
}

fn ids(v: &Value) -> Vec<i64> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default()
}

/// The parent class: the last field dropped, and an authority key with it.
pub fn parent(id: &[i64]) -> Option<Vec<i64>> {
    if id.len() <= 1 {
        return None;
    }
    let mut p = id[..id.len() - 1].to_vec();
    while p.len() > 1 && *p.last().unwrap() <= 0 {
        p.pop();
    }
    Some(p)
}

/// The class level (its element ids' level): fields less authority keys.
pub fn level(id: &[i64]) -> usize {
    id.iter().enumerate().filter(|(i, x)| *i == 0 || **x > 0).count()
}

fn class_raw(id: &[i64]) -> Option<&'static Value> {
    registry().classes.iter().find(|c| ids(&c["classId"]) == id)
}

/// GetControlClass: the descriptor, with its ancestors' properties, methods and events when `inherited`.
pub fn class_descriptor(id: &[i64], inherited: bool) -> Option<Value> {
    let mut d = class_raw(id)?.clone();
    if inherited {
        let mut p = parent(id);
        while let Some(pid) = p {
            if let Some(b) = class_raw(&pid) {
                for k in ["properties", "methods", "events"] {
                    let extra = b[k].as_array().cloned().unwrap_or_default();
                    if let Some(a) = d[k].as_array_mut() {
                        a.extend(extra);
                    }
                }
            }
            p = parent(&pid);
        }
    }
    Some(d)
}

pub fn class_name(id: &[i64]) -> String {
    class_raw(id).and_then(|c| c["name"].as_str()).unwrap_or("?").to_string()
}

/// GetDatatype: the descriptor, a struct with its parent's fields when `inherited`.
pub fn datatype_descriptor(name: &str, inherited: bool) -> Option<Value> {
    let find = |n: &str| registry().datatypes.iter().find(|d| d["name"] == n);
    let mut d = find(name)?.clone();
    if inherited && d["type"] == 2 {
        let mut parent = d["parentType"].as_str().map(String::from);
        while let Some(pn) = parent {
            let Some(p) = find(&pn) else { break };
            let extra = p["fields"].as_array().cloned().unwrap_or_default();
            if let Some(a) = d["fields"].as_array_mut() {
                a.extend(extra);
            }
            parent = p["parentType"].as_str().map(String::from);
        }
    }
    Some(d)
}

/// The property descriptor of `class` (inherited included) for `id`.
fn property(class: &[i64], id: (u32, u32)) -> Option<Value> {
    let d = class_descriptor(class, true)?;
    d["properties"].as_array()?.iter().find(|p| p["id"]["level"] == id.0 && p["id"]["index"] == id.1).cloned()
}

// ---- the objects ----

#[derive(Clone, Debug)]
pub enum Kind {
    Block(Vec<u32>),
    DeviceManager,
    ClassManager,
    Endpoint { path: String, get: bool, post: bool },
}

#[derive(Clone, Debug)]
pub struct Obj {
    pub oid: u32,
    pub class_id: Vec<i64>,
    pub role: String,
    pub owner: Option<u32>,
    pub description: String,
    pub kind: Kind,
    pub user_label: Option<String>,
    pub enabled: bool,
    /// writable values set by controllers ("3p5" …)
    pub extra: BTreeMap<String, Value>,
    pub last_result: Value,
}

/// What the device model asks of the Tap.
pub trait Host {
    /// GET `path`: Some(answer) if a plugin owns it.
    fn get(&self, path: &str) -> Option<Result<Value, String>>;
    /// POST `body` to `path`.
    fn post(&self, path: &str, body: &Value) -> Option<Result<Value, String>>;
    /// Control from the network allowed (Post on an endpoint).
    fn control(&self) -> bool;
}

/// One module's device: its objects by oid.
#[derive(Clone, Debug)]
pub struct Device {
    pub module: String,
    pub uuid: String,
    pub serial: String,
    pub version: String,
    pub objs: BTreeMap<u32, Obj>,
}

/// A path's role: "/api/patchbay/route" → "patchbay-route" (no "." in a role: it splits role paths).
pub fn role_of(path: &str) -> String {
    let r = path.trim_start_matches("/api/").trim_matches('/').replace(['/', '.'], "-");
    if r.is_empty() { "api".into() } else { r }
}

impl Device {
    pub fn new(module: &str, uuid: &str, serial: &str, version: &str, paths: &[(&str, bool, bool)]) -> Device {
        let obj = |oid: u32, class: &[i64], role: &str, owner: Option<u32>, description: String, kind: Kind| Obj {
            oid, class_id: class.to_vec(), role: role.into(), owner, description, kind, user_label: None, enabled: true,
            extra: BTreeMap::new(), last_result: Value::Null,
        };
        let mut objs = BTreeMap::new();
        let mut members = vec![2, 3];
        let mut roles: Vec<String> = vec!["DeviceManager".into(), "ClassManager".into()];
        let mut oid = 4;
        for (p, g, po) in paths {
            let mut role = role_of(p);
            let mut n = 2;
            while roles.contains(&role) {
                role = format!("{}-{n}", role_of(p));
                n += 1;
            }
            roles.push(role.clone());
            objs.insert(oid, obj(oid, &ENDPOINT_CLASS, &role, Some(1), format!("{module} {p}"), Kind::Endpoint { path: p.to_string(), get: *g, post: *po }));
            members.push(oid);
            oid += 1;
        }
        objs.insert(1, obj(1, &[1, 1], "root", None, format!("{module}: a Ward-Beck Audio Tap module"), Kind::Block(members)));
        objs.insert(2, obj(2, &[1, 3, 1], "DeviceManager", Some(1), "Device manager".into(), Kind::DeviceManager));
        objs.insert(3, obj(3, &[1, 3, 2], "ClassManager", Some(1), "Class manager".into(), Kind::ClassManager));
        Device { module: module.into(), uuid: uuid.into(), serial: serial.into(), version: version.into(), objs }
    }

    fn member_descriptor(&self, o: &Obj) -> Value {
        json!({"description": o.description, "role": o.role, "oid": o.oid, "constantOid": true, "classId": o.class_id,
               "userLabel": o.user_label, "owner": o.owner.unwrap_or(0)})
    }

    fn members(&self, oid: u32) -> Vec<&Obj> {
        match self.objs.get(&oid).map(|o| &o.kind) {
            Some(Kind::Block(m)) => m.iter().filter_map(|i| self.objs.get(i)).collect(),
            _ => Vec::new(),
        }
    }

    /// Members of block `oid` (and of the blocks inside, when `recurse`) that `keep`.
    fn find(&self, oid: u32, recurse: bool, keep: &dyn Fn(&Obj) -> bool) -> Vec<Value> {
        let mut out = Vec::new();
        for m in self.members(oid) {
            if keep(m) {
                out.push(self.member_descriptor(m));
            }
            if recurse && matches!(m.kind, Kind::Block(_)) {
                out.extend(self.find(m.oid, true, keep));
            }
        }
        out
    }

    /// The value of property `id` of object `oid`: Ok(value) or Err((status, message)).
    pub fn get(&self, oid: u32, id: (u32, u32), host: &dyn Host) -> Result<Value, (u16, String)> {
        let o = self.objs.get(&oid).ok_or((st::BAD_OID, "no such oid".to_string()))?;
        let key = format!("{}p{}", id.0, id.1);
        if let Some(v) = o.extra.get(&key) {
            return Ok(v.clone());
        }
        let v = match (id, &o.kind) {
            ((1, 1), _) => json!(o.class_id),
            ((1, 2), _) => json!(o.oid),
            ((1, 3), _) => json!(true),
            ((1, 4), _) => json!(o.owner),
            ((1, 5), _) => json!(o.role),
            ((1, 6), _) => json!(o.user_label),
            ((1, 7), _) | ((1, 8), _) => Value::Null,
            ((2, 1), Kind::Block(_)) | ((2, 1), Kind::Endpoint { .. }) => json!(o.enabled),
            ((2, 2), Kind::Block(_)) => json!(self.members(oid).iter().map(|m| self.member_descriptor(m)).collect::<Vec<_>>()),
            ((3, 1), Kind::DeviceManager) => json!(NC_VERSION),
            ((3, 2), Kind::DeviceManager) => json!({"name": "Ward-Beck Systems", "organizationId": null, "website": "https://ward-beck.com"}),
            ((3, 3), Kind::DeviceManager) => json!({"name": format!("Ward-Beck Audio Tap · {}", self.module), "key": self.module, "revisionLevel": self.version,
                "brandName": "Ward-Beck Systems", "uuid": self.uuid, "description": "A module of the Ward-Beck Audio Tap, its API blocks as IS-12 objects"}),
            ((3, 4), Kind::DeviceManager) => json!(self.serial),
            ((3, 5), Kind::DeviceManager) | ((3, 6), Kind::DeviceManager) | ((3, 7), Kind::DeviceManager) | ((3, 10), Kind::DeviceManager) => Value::Null,
            ((3, 8), Kind::DeviceManager) => json!({"generic": 1, "deviceSpecificDetails": null}),
            ((3, 9), Kind::DeviceManager) => json!(1),
            ((3, 1), Kind::ClassManager) => json!(registry().classes.iter().filter_map(|c| class_descriptor(&ids(&c["classId"]), false)).collect::<Vec<_>>()),
            ((3, 2), Kind::ClassManager) => json!(registry().datatypes),
            ((3, 1), Kind::Endpoint { path, .. }) => json!(path),
            ((3, 2), Kind::Endpoint { get, post, .. }) => {
                json!([get.then_some("GET"), post.then_some("POST")].into_iter().flatten().collect::<Vec<_>>())
            }
            ((3, 3), Kind::Endpoint { path, get, .. }) => {
                if !*get {
                    Value::Null
                } else {
                    match host.get(path) {
                        Some(Ok(v)) => json!(v.to_string()),
                        Some(Err(e)) => return Err((st::DEVICE_ERROR, e)),
                        None => Value::Null,
                    }
                }
            }
            ((3, 4), Kind::Endpoint { .. }) => if o.last_result.is_null() { Value::Null } else { json!(o.last_result.to_string()) },
            _ => return Err((st::PROPERTY_NI, format!("no property {key} on {}", class_name(&o.class_id)))),
        };
        Ok(v)
    }

    /// Set property `id` of `oid`: Ok(changed) or Err((status, message)).
    pub fn set(&mut self, oid: u32, id: (u32, u32), value: &Value) -> Result<bool, (u16, String)> {
        let o = self.objs.get(&oid).ok_or((st::BAD_OID, "no such oid".to_string()))?;
        let p = property(&o.class_id, id).ok_or((st::PROPERTY_NI, format!("no property {}p{}", id.0, id.1)))?;
        if p["isReadOnly"] == true {
            return Err((st::READONLY, format!("{} is read only", p["name"].as_str().unwrap_or("?"))));
        }
        let nullable = p["isNullable"] == true;
        let ok = match p["typeName"].as_str() {
            Some("NcString") => value.is_string() || (nullable && value.is_null()),
            Some("NcBoolean") => value.is_boolean() || (nullable && value.is_null()),
            _ => true,
        };
        if !ok {
            return Err((st::PARAMETER, format!("{} wants {}", p["name"].as_str().unwrap_or("?"), p["typeName"])));
        }
        let o = self.objs.get_mut(&oid).unwrap();
        let changed = match id {
            (1, 6) => {
                let v = value.as_str().map(String::from);
                let c = o.user_label != v;
                o.user_label = v;
                c
            }
            (2, 1) => {
                let v = value.as_bool().unwrap_or(true);
                let c = o.enabled != v;
                o.enabled = v;
                c
            }
            _ => {
                let key = format!("{}p{}", id.0, id.1);
                o.extra.insert(key, value.clone()) != Some(value.clone())
            }
        };
        Ok(changed)
    }

    /// One command: Ok(result) — {"status", "value"?, "errorMessage"?} — plus the property changes it made
    /// ((oid, (level, index), value)) for the notifications.
    pub fn invoke(&mut self, oid: u32, method: (u32, u32), args: &Value, host: &dyn Host) -> (Value, Vec<(u32, (u32, u32), Value)>) {
        let err = |s: u16, m: String| (json!({"status": s, "errorMessage": m}), Vec::new());
        let ok = |v: Value| (json!({"status": st::OK, "value": v}), Vec::new());
        let Some(o) = self.objs.get(&oid).cloned() else { return err(st::BAD_OID, format!("oid {oid} not found")) };
        let a = |k: &str| args.get(k);
        let pid = |v: Option<&Value>| -> Option<(u32, u32)> {
            let v = v?;
            Some((v.get("level")?.as_u64()? as u32, v.get("index")?.as_u64()? as u32))
        };
        let need_id = || pid(a("id")).ok_or((st::INVALID, "invalid id argument".to_string()));
        let index = || a("index").and_then(|v| v.as_u64()).map(|v| v as usize).ok_or((st::INVALID, "invalid index argument".to_string()));
        let seq_value = |this: &Self, id: (u32, u32)| -> Result<Value, (u16, String)> {
            let p = property(&o.class_id, id).ok_or((st::PROPERTY_NI, format!("no property {}p{}", id.0, id.1)))?;
            if p["isSequence"] != true {
                return Err((st::INVALID, format!("{} is not a sequence", p["name"].as_str().unwrap_or("?"))));
            }
            Ok(this.get(oid, id, host)?)
        };
        let r: Result<Value, (u16, String)> = match method {
            (1, 1) => need_id().and_then(|id| self.get(oid, id, host)),
            (1, 2) => {
                let id = match need_id() {
                    Ok(id) => id,
                    Err(e) => return err(e.0, e.1),
                };
                let v = a("value").cloned().unwrap_or(Value::Null);
                return match self.set(oid, id, &v) {
                    Ok(changed) => (json!({"status": st::OK}), if changed { vec![(oid, id, v)] } else { Vec::new() }),
                    Err(e) => err(e.0, e.1),
                };
            }
            (1, 3) => need_id().and_then(|id| {
                let v = seq_value(self, id)?;
                let i = index()?;
                match v.as_array() {
                    Some(a) => a.get(i).cloned().ok_or((st::INDEX, format!("no item {i}"))),
                    None => Err((st::INDEX, "the sequence is null".into())),
                }
            }),
            (1, 4) | (1, 5) | (1, 6) => need_id().and_then(|id| {
                seq_value(self, id)?;
                Err((st::READONLY, "read-only sequence".into()))
            }),
            (1, 7) => need_id().and_then(|id| {
                let v = seq_value(self, id)?;
                Ok(v.as_array().map(|a| json!(a.len())).unwrap_or(Value::Null))
            }),
            (2, 1) if matches!(o.kind, Kind::Block(_)) => {
                let recurse = a("recurse").and_then(|v| v.as_bool()).unwrap_or(false);
                Ok(json!(self.find(oid, recurse, &|_| true)))
            }
            (2, 2) if matches!(o.kind, Kind::Block(_)) => match a("path").and_then(|v| v.as_array()) {
                Some(path) if !path.is_empty() => {
                    let mut at = oid;
                    let mut found = None;
                    for (i, r) in path.iter().enumerate() {
                        let Some(m) = self.members(at).into_iter().find(|m| Some(m.role.as_str()) == r.as_str()) else { found = None; break };
                        if i + 1 == path.len() {
                            found = Some(self.member_descriptor(m));
                        }
                        at = m.oid;
                    }
                    Ok(json!(found.into_iter().collect::<Vec<_>>()))
                }
                _ => Err((st::INVALID, "invalid path argument".into())),
            },
            (2, 3) if matches!(o.kind, Kind::Block(_)) => match a("role").and_then(|v| v.as_str()) {
                Some(role) if !role.is_empty() => {
                    let cs = a("caseSensitive").and_then(|v| v.as_bool()).unwrap_or(false);
                    let whole = a("matchWholeString").and_then(|v| v.as_bool()).unwrap_or(false);
                    let recurse = a("recurse").and_then(|v| v.as_bool()).unwrap_or(false);
                    let want = if cs { role.to_string() } else { role.to_lowercase() };
                    Ok(json!(self.find(oid, recurse, &|m| {
                        let r = if cs { m.role.clone() } else { m.role.to_lowercase() };
                        if whole { r == want } else { r.contains(&want) }
                    })))
                }
                _ => Err((st::INVALID, "invalid role argument".into())),
            },
            (2, 4) if matches!(o.kind, Kind::Block(_)) => match a("classId").map(ids) {
                Some(cid) if !cid.is_empty() => {
                    let derived = a("includeDerived").and_then(|v| v.as_bool()).unwrap_or(false);
                    let recurse = a("recurse").and_then(|v| v.as_bool()).unwrap_or(false);
                    Ok(json!(self.find(oid, recurse, &|m| if derived { m.class_id.starts_with(&cid) } else { m.class_id == cid })))
                }
                _ => Err((st::INVALID, "invalid classId argument".into())),
            },
            (3, 1) if matches!(o.kind, Kind::ClassManager) => {
                let inherited = a("includeInherited").and_then(|v| v.as_bool()).unwrap_or(false);
                match a("classId").map(ids) {
                    Some(c) if !c.is_empty() => class_descriptor(&c, inherited).ok_or((st::INVALID, format!("no class {c:?}"))),
                    _ => Err((st::INVALID, "invalid classId argument".into())),
                }
            }
            (3, 2) if matches!(o.kind, Kind::ClassManager) => {
                let inherited = a("includeInherited").and_then(|v| v.as_bool()).unwrap_or(false);
                match a("name").and_then(|v| v.as_str()) {
                    Some(n) => datatype_descriptor(n, inherited).ok_or((st::INVALID, format!("no datatype {n}"))),
                    None => Err((st::INVALID, "invalid name argument".into())),
                }
            }
            (3, 1) => {
                let Kind::Endpoint { path, post, .. } = &o.kind else { return err(st::METHOD_NI, "no such method".into()) };
                if !*post {
                    return err(st::INVALID, format!("{path} takes no POST"));
                }
                if !host.control() {
                    return err(st::UNAUTHORIZED, "control from the network is off on this Tap (NMOS IS-12 tab: CONTROL)".into());
                }
                if !o.enabled {
                    return err(st::INVALID, "disabled".into());
                }
                // JSON text (the parameter's type), or a JSON value as it is
                let body = match a("body") {
                    Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| json!(s)),
                    Some(v) if !v.is_null() => v.clone(),
                    _ => json!({}),
                };
                let r = match host.post(path, &body) {
                    Some(Ok(v)) => v,
                    Some(Err(e)) => return err(st::DEVICE_ERROR, e),
                    None => return err(st::DEVICE_ERROR, format!("{path} has no POST")),
                };
                let me = self.objs.get_mut(&oid).unwrap();
                me.last_result = r.clone();
                let text = json!(r.to_string());
                return (json!({"status": st::OK, "value": text}), vec![(oid, (3, 4), text)]);
            }
            _ => Err((st::METHOD_NI, format!("no method {}m{} on {}", method.0, method.1, class_name(&o.class_id)))),
        };
        match r {
            Ok(v) => ok(v),
            Err((s, m)) => err(s, m),
        }
    }

    /// Every oid that watches a live value: the endpoints with a GET.
    pub fn live_oids(&self) -> Vec<(u32, String)> {
        self.objs
            .values()
            .filter_map(|o| match &o.kind {
                Kind::Endpoint { path, get: true, .. } => Some((o.oid, path.clone())),
                _ => None,
            })
            .collect()
    }

    /// A summary for the Tap's own page.
    pub fn summary(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("module".into(), json!(self.module));
        m.insert("uuid".into(), json!(self.uuid));
        m.insert(
            "blocks".into(),
            json!(self.objs.values().filter_map(|o| match &o.kind {
                Kind::Endpoint { path, get, post } => Some(json!({"oid": o.oid, "role": o.role, "path": path, "get": get, "post": post, "label": o.user_label})),
                _ => None,
            }).collect::<Vec<_>>()),
        );
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct H;
    impl Host for H {
        fn get(&self, p: &str) -> Option<Result<Value, String>> {
            Some(Ok(json!({"path": p, "level": 3})))
        }
        fn post(&self, _p: &str, b: &Value) -> Option<Result<Value, String>> {
            Some(Ok(json!({"got": b})))
        }
        fn control(&self) -> bool {
            true
        }
    }

    fn dev() -> Device {
        Device::new("coms", "u", "s", "1", &[("/api/coms", true, true), ("/api/coms/names", true, false)])
    }

    #[test]
    fn standard_models_are_bundled() {
        assert_eq!(class_name(&[1, 1]), "NcBlock");
        assert_eq!(class_name(&[1, 3, 2]), "NcClassManager");
        assert!(datatype_descriptor("NcBlockMemberDescriptor", false).is_some());
        assert!(datatype_descriptor("NcString", false).is_some());
        let m = datatype_descriptor("NcBlockMemberDescriptor", true).unwrap();
        assert!(m["fields"].as_array().unwrap().iter().any(|f| f["name"] == "description"));
        let c = class_descriptor(&ENDPOINT_CLASS, true).unwrap();
        assert!(c["properties"].as_array().unwrap().iter().any(|p| p["name"] == "oid"));
        assert_eq!(level(&ENDPOINT_CLASS), 3);
        assert_eq!(parent(&ENDPOINT_CLASS), Some(vec![1, 2]));
        // every property typed, and every type a class names a datatype
        for c in &registry().classes {
            for p in c["properties"].as_array().unwrap() {
                let t = p["typeName"].as_str().unwrap_or_else(|| panic!("{} untyped", p["name"]));
                assert!(datatype_descriptor(t, false).is_some(), "{t}");
            }
        }
    }

    #[test]
    fn tree_get_set_and_post() {
        let mut d = dev();
        let (r, _) = d.invoke(1, (2, 1), &json!({"recurse": true}), &H);
        let roles: Vec<&str> = r["value"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["DeviceManager", "ClassManager", "coms", "coms-names"]);
        let (r, _) = d.invoke(4, (1, 1), &json!({"id": {"level": 3, "index": 3}}), &H);
        let v: Value = serde_json::from_str(r["value"].as_str().unwrap()).unwrap();
        assert_eq!(v["path"], "/api/coms");
        let (r, ch) = d.invoke(4, (1, 2), &json!({"id": {"level": 1, "index": 6}, "value": "LINES"}), &H);
        assert_eq!(r["status"], 200);
        assert_eq!(ch.len(), 1);
        let (r, _) = d.invoke(4, (1, 2), &json!({"id": {"level": 1, "index": 5}, "value": "x"}), &H);
        assert_eq!(r["status"], 405);
        let (r, ch) = d.invoke(4, (3, 1), &json!({"body": "{\"a\": 1}"}), &H);
        let v: Value = serde_json::from_str(r["value"].as_str().unwrap()).unwrap();
        assert_eq!(v["got"]["a"], 1);
        assert_eq!(ch[0].1, (3, 4));
        let (r, _) = d.invoke(5, (3, 1), &json!({}), &H);
        assert_eq!(r["status"], 406);
        let (r, _) = d.invoke(1, (2, 2), &json!({"path": ["coms-names"]}), &H);
        assert_eq!(r["value"][0]["oid"], 5);
        let (r, _) = d.invoke(1, (1, 7), &json!({"id": {"level": 2, "index": 2}}), &H);
        assert_eq!(r["value"], 4);
        let (r, _) = d.invoke(3, (3, 1), &json!({"classId": [1, 2, 0, 1], "includeInherited": true}), &H);
        assert_eq!(r["value"]["name"], "WbsApiEndpoint");
        let (r, _) = d.invoke(99, (1, 1), &json!({}), &H);
        assert_eq!(r["status"], 404);
    }
}
