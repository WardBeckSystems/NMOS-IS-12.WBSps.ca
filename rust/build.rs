// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! Build step: bundles the MS-05-02 models (models/, AMWA, Apache 2.0) and writes the API catalogue — every Tap
//! plugin's name and the /api paths its get() / post() answer, read from the plugin sources of the Tap workspace this
//! crate is built in (modules/NMOS-IS-12.WBSps.ca/rust → ../../..). A path ending in "/" is a prefix and left out.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn rs_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let n = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if !matches!(n.as_str(), "target" | "node_modules" | ".git" | "web" | "tests") {
                rs_files(&p, depth - 1, out);
            }
        } else if n.ends_with(".rs") && n != "build.rs" {
            out.push(p);
        }
    }
}

/// (plugin name, [(path, get, post)]) of one source file that implements Plugin.
fn scan(text: &str) -> Option<(String, Vec<(String, bool, bool)>)> {
    let i = text.find("impl Plugin for").or_else(|| text.find("impl wbs_plugin::Plugin for"))?;
    let body = &text[i..];
    let n = body.find("fn name(")?;
    let q = body[n..].find('"')? + n + 1;
    let name = body[q..q + body[q..].find('"')?].to_string();
    // the routes: the whole file (a post helper often sits above the impl)
    let body = text;
    // the fn each literal sits in
    let mut fns: Vec<(usize, String)> = Vec::new();
    let mut k = 0;
    while let Some(f) = body[k..].find("fn ") {
        let s = k + f + 3;
        let id: String = body[s..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        fns.push((s, id));
        k = s;
    }
    let mut paths: Vec<(String, bool, bool)> = Vec::new();
    let mut k = 0;
    while let Some(f) = body[k..].find("\"/api/") {
        let s = k + f + 1;
        let Some(e) = body[s..].find('"') else { break };
        let p = body[s..s + e].to_string();
        k = s + e + 1;
        if p.ends_with('/') || p.contains(['{', ' ', '?', '*']) {
            continue;
        }
        let in_fn = fns.iter().rev().find(|(at, _)| *at < s).map(|(_, id)| id.as_str()).unwrap_or("");
        // GET only where a get fn answers it: a controller reads every value, so a path that acts
        // (a test tone, a pipeline start) must never be read; anything else is a POST
        let (g, po) = match in_fn {
            "post_bytes" => continue,
            f if f.contains("get") => (true, false),
            _ => (false, true),
        };
        if let Some(x) = paths.iter_mut().find(|x| x.0 == p) {
            x.1 |= g;
            x.2 |= po;
        } else {
            paths.push((p, g, po));
        }
    }
    Some((name, paths))
}

fn main() {
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    // the MS-05-02 models
    let mut g = String::new();
    for kind in ["classes", "datatypes"] {
        let dir = here.join("models").join(kind);
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect()).unwrap_or_default();
        files.sort();
        let _ = writeln!(g, "pub static {}: &[&str] = &[", kind.to_uppercase());
        for f in files {
            let _ = writeln!(g, "    include_str!({:?}),", f.display().to_string());
        }
        let _ = writeln!(g, "];");
    }
    // the API catalogue
    let tap = here.join("../../..");
    let mut files = Vec::new();
    for d in ["apps", "modules"] {
        rs_files(&tap.join(d), 6, &mut files);
    }
    files.sort();
    let mut cat: Vec<(String, Vec<(String, bool, bool)>)> = Vec::new();
    for f in &files {
        let Ok(t) = std::fs::read_to_string(f) else { continue };
        if !t.contains("Plugin for") {
            continue;
        }
        println!("cargo:rerun-if-changed={}", f.display());
        if let Some((name, paths)) = scan(&t) {
            match cat.iter_mut().find(|c| c.0 == name) {
                Some(c) => c.1.extend(paths),
                None => cat.push((name, paths)),
            }
        }
    }
    let _ = writeln!(g, "/// (plugin, [(path, GET, POST)]) as the plugin sources answer them.");
    let _ = writeln!(g, "pub static API: &[(&str, &[(&str, bool, bool)])] = &[");
    for (name, paths) in &cat {
        let _ = writeln!(g, "    ({name:?}, &[{}]),", paths.iter().map(|(p, a, b)| format!("({p:?}, {a}, {b})")).collect::<Vec<_>>().join(", "));
    }
    let _ = writeln!(g, "];");
    std::fs::write(out.join("generated.rs"), g).unwrap();
}
