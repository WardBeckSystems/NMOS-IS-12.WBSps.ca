// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! NMOS IS-12, the Tap's device control (user, 2026-12-09: "a new tab in the discovery called NMOS IS-12 … all the
//! configuration advertisements for all the API blocks that are the module … a full IS-12 transmission system and full
//! IS-12 receivers to view the things out there").
//!
//! Transmitters (server.rs): an IS-04 v1.3 node of its own on :9014 (WBS_IS12_PORT, every interface), one IS-04
//! device per Tap module (every plugged-in plugin), each with its IS-12 control
//! (urn:x-nmos:control:ncp/v1.0, ws://<host>:9014/x-nmos/ncp/v1.0/<module>) and its MS-05-02 device model (model.rs):
//! root block, device manager, class manager, one WbsApiEndpoint worker per /api path of the module, and one
//! Wbs*Parameter object per parameter the module declares in the Tap's registry (wbs_plugin::params). Registered
//! with a registry when one is heard (_nmos-register._tcp), else advertised peer to peer (_nmos-node._tcp).
//! Commands, subscriptions and property-changed notifications (a subscribed endpoint's value is read once a second,
//! only while subscribed). Post on an endpoint (a write to the Tap) only while CONTROL is on (off by default).
//!
//! Receivers (controller.rs): every IS-12 control heard (NMOS nodes on Bonjour, query APIs, URLs added by hand),
//! and an IS-12 controller that opens one: walks its tree, reads every property, subscribes, sets and invokes.
//!
//! GET  /api/is12[?open=<ws url>]   {transmit, receive}; open = the controller wants that device (kept open while
//!                                  asked for, closed 20 s after the last ask)
//! POST /api/is12  {"advertise": bool} | {"control": bool} | {"add": url} | {"remove": url}
//!                 | {"set": {href, oid, id: {level, index}, value}} | {"invoke": {href, oid, methodId, arguments}}
//! Saved in is12.json beside the log. WBS_DRY_RUN=1: serves, advertises nothing (WBS_IS12_LIVE=1 advertises anyway).
//! The install profile (wbs_common::profile): listen and local neither serve :9014 nor advertise; a live switch to
//! them leaves the registry and stops advertising at once.

pub mod controller;
pub mod model;
pub mod plugin;
pub mod server;
pub use plugin::plug;

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, MutexGuard, OnceLock};
use wbs_common::now_f64;

pub use wbs_sdp as sdp;

const EVENTS: usize = 100;

pub fn port() -> u16 {
    std::env::var("WBS_IS12_PORT").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(9014)
}

/// Advertise nothing: the install profile announces nothing, or a dry run (WBS_IS12_LIVE=1 advertises anyway).
pub fn quiet() -> bool {
    !wbs_common::profile::announce_with(Some("WBS_IS12_LIVE"))
}

/// Do not even serve :9014: the install profile announces nothing (a dry run still serves, as before).
pub fn unserved() -> bool {
    !wbs_common::profile::gates().announce && std::env::var("WBS_IS12_LIVE").map(|v| v.trim() != "1").unwrap_or(true)
}

pub(crate) struct State {
    pub advertise: bool,
    pub control: bool,
    pub manual: Vec<String>,
    /// user labels set by controllers: module → oid → label
    pub labels: BTreeMap<String, BTreeMap<u32, String>>,
    pub events: VecDeque<(f64, String)>,
}

fn save_path() -> std::path::PathBuf {
    std::env::var("WBS_IS12_FILE").map(Into::into).unwrap_or_else(|_| wbs_log::log_path().with_file_name("is12.json"))
}

pub(crate) fn state() -> MutexGuard<'static, State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| {
        let v: Value = std::fs::read_to_string(save_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let labels = v["labels"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, o)| {
                        let inner = o.as_object().map(|o| o.iter().filter_map(|(oid, l)| Some((oid.parse().ok()?, l.as_str()?.to_string()))).collect()).unwrap_or_default();
                        (k.clone(), inner)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Mutex::new(State {
            advertise: v["advertise"].as_bool().unwrap_or(true),
            control: v["control"].as_bool().unwrap_or(false),
            manual: v["manual"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            labels,
            events: VecDeque::new(),
        })
    })
    .lock()
    .unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn save(st: &State) {
    let v = json!({"advertise": st.advertise, "control": st.control, "manual": st.manual, "labels": st.labels});
    if let Err(e) = std::fs::write(save_path(), serde_json::to_string_pretty(&v).unwrap_or_default()) {
        wbs_log::warn("IS-12", &format!("save {}: {e}", save_path().display()));
    }
}

pub(crate) fn event(msg: String) {
    wbs_log::info("IS-12", &msg);
    let mut st = state();
    st.events.push_back((now_f64(), msg));
    while st.events.len() > EVENTS {
        st.events.pop_front();
    }
}

/// IS-12's devices (GET /api/plugins): its NMOS node (:9014, an IS-04 device with an IS-12 control per Tap module)
/// and its controller (the IS-12 controls heard, those open now). Cheap: counters and flags (no lookup, no browse).
pub fn devices() -> Vec<wbs_plugin::Device> {
    let (advertise, control) = { let st = state(); (st.advertise, st.control) };
    devices_of(server::facts(), controller::facts(), advertise, control)
}

fn devices_of((served, on_air, modules, sessions): (Option<u16>, bool, usize, usize), (heard, others, opened): (usize, usize, usize), advertise: bool, control: bool) -> Vec<wbs_plugin::Device> {
    vec![
        wbs_plugin::Device {
            id: "node".into(),
            label: "IS-12 NODE".into(),
            kind: "nmos-node".into(),
            on: served.is_some(),
            writes: Vec::new(),
            reads: Vec::new(),
            endpoints: vec!["/api/is12#advertise".into(), "/api/is12#control".into()],
            extra: json!({"port": served.unwrap_or_else(port), "apis": ["IS-04 v1.3", "IS-12 ncp v1.0"], "devices": modules, "sessions": sessions,
                          "on_nmos": on_air, "advertise": advertise, "control": control}),
        },
        wbs_plugin::Device {
            id: "controller".into(),
            label: "IS-12 CONTROLLER".into(),
            kind: "nmos-controller".into(),
            on: opened > 0,
            writes: Vec::new(),
            reads: Vec::new(),
            endpoints: vec!["/api/is12#open".into(), "/api/is12#set".into(), "/api/is12#invoke".into()],
            extra: json!({"heard": heard, "heard_elsewhere": others, "open": opened}),
        },
    ]
}

/// GET /api/is12
pub fn status(query: &str) -> Value {
    let open = wbs_plugin::reply::qs_first(query, "open");
    if let Some(h) = &open {
        controller::want(h);
    }
    let (advertise, control, events) = {
        let st = state();
        (st.advertise, st.control, st.events.iter().map(|(t, m)| json!({"t": t, "msg": m})).collect::<Vec<_>>())
    };
    json!({
        "transmit": server::status(advertise, control),
        "receive": controller::status(open.as_deref()),
        "events": events,
        "dry_run": wbs_common::dry_run(),
        // advertising allowed now (the install profile, WBS_DRY_RUN, WBS_IS12_LIVE)
        "announce": !quiet(),
    })
}

/// POST /api/is12
pub fn control(body: &Map<String, Value>) -> Result<Value, String> {
    let b = |k: &str| body.get(k).and_then(|v| v.as_bool());
    if let Some(on) = b("advertise") {
        let mut st = state();
        st.advertise = on;
        save(&st);
        drop(st);
        event(format!("IS-12 devices {}", if on { "advertised" } else { "withdrawn" }));
    } else if let Some(on) = b("control") {
        let mut st = state();
        st.control = on;
        save(&st);
        drop(st);
        event(format!("control from the network {}", if on { "ON: controllers can Post to the Tap's API" } else { "off (read only)" }));
    } else if let Some(u) = body.get("add").and_then(|v| v.as_str()) {
        let u = u.trim().to_string();
        if !(u.starts_with("ws://") || u.starts_with("wss://") || u.starts_with("http://")) {
            return Err("a ws:// IS-12 URL, or an http:// NMOS node / query API".into());
        }
        let mut st = state();
        if !st.manual.contains(&u) {
            st.manual.push(u.clone());
            save(&st);
        }
        drop(st);
        controller::refresh_soon();
        event(format!("added {u}"));
    } else if let Some(u) = body.get("remove").and_then(|v| v.as_str()) {
        let mut st = state();
        st.manual.retain(|x| x != u);
        save(&st);
        drop(st);
        controller::refresh_soon();
    } else if let Some(s) = body.get("set").and_then(|v| v.as_object()) {
        let href = s.get("href").and_then(|v| v.as_str()).ok_or("set needs href")?;
        let oid = s.get("oid").and_then(|v| v.as_u64()).ok_or("set needs oid")?;
        let id = s.get("id").cloned().ok_or("set needs id")?;
        let value = s.get("value").cloned().unwrap_or(Value::Null);
        let r = controller::command(href, oid as u32, json!({"level": 1, "index": 2}), json!({"id": id, "value": value}))?;
        return Ok(json!({"result": r}));
    } else if let Some(s) = body.get("invoke").and_then(|v| v.as_object()) {
        let href = s.get("href").and_then(|v| v.as_str()).ok_or("invoke needs href")?;
        let oid = s.get("oid").and_then(|v| v.as_u64()).ok_or("invoke needs oid")?;
        let m = s.get("methodId").cloned().ok_or("invoke needs methodId")?;
        let args = s.get("arguments").cloned().unwrap_or(json!({}));
        let r = controller::command(href, oid as u32, m, args)?;
        return Ok(json!({"result": r}));
    } else {
        return Err("expected advertise, control, add, remove, set or invoke".into());
    }
    Ok(status(""))
}

pub fn start() {
    server::start();
    controller::start();
}

#[cfg(test)]
mod tests {
    #[test]
    fn devices_node_and_controller() {
        let d = super::devices_of((Some(9014), false, 30, 1), (5, 2, 0), true, false);
        assert_eq!(d.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["node", "controller"]);
        assert!(d[0].on && !d[1].on);
        assert_eq!((d[0].extra["port"].as_u64(), d[0].extra["devices"].as_u64()), (Some(9014), Some(30)));
        assert_eq!(d[1].extra["heard"], 5);
    }
}
