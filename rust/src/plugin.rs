// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! NMOS IS-12 plugs in /api/is12 and starts its node (transmitters) and its controller (receivers).

use wbs_plugin::reply::loads_obj;
use wbs_plugin::{json_reply, Plugin, RouteResult};

struct Is12;

impl Plugin for Is12 {
    wbs_plugin::endpoints!();
    fn name(&self) -> &'static str {
        "is12"
    }
    fn devices(&self) -> Vec<wbs_plugin::Device> {
        crate::devices()
    }
    fn start(&self) {
        crate::start();
    }
    fn get(&self, path: &str, query: &str) -> Option<RouteResult> {
        (path == "/api/is12").then(|| Ok(json_reply(&crate::status(query))))
    }
    fn post(&self, path: &str, body: &str) -> Option<RouteResult> {
        (path == "/api/is12").then(|| loads_obj(body).and_then(|d| crate::control(&d)).map(|v| json_reply(&v)))
    }
}

/// Plug NMOS IS-12 into the host.
pub fn plug() {
    wbs_plugin::register(&Is12);
}
