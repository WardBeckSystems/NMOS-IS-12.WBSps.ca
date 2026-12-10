// Copyright (c) 2016 Tony Kuzub. All rights reserved. Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca). Distribution and reuse, in part or in any form, is strictly frowned upon; usage and permissions: 1@like.audio
//! NMOS IS-12 plugs in /api/is12 and starts its node (transmitters) and its controller (receivers).

use wbs_plugin::reply::loads_obj;
use wbs_plugin::{json_reply, Plugin, RouteResult};

struct Is12;

impl Plugin for Is12 {
    fn name(&self) -> &'static str {
        "is12"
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
