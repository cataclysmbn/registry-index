//! Manifests and a scripted fetcher shared by the network tests.

#![allow(dead_code)]

use std::{
    io::Cursor,
    sync::{Arc, Mutex},
    time::Duration,
};

use registry_index::{
    findings::Finding,
    manifest::{Manifest, from_value},
    network::{Checker, Request, Response},
};
use serde_json::{Value, json};

pub fn manifest(id: &str) -> Value {
    json!({
        "schema_version": "1.0",
        "id": id,
        "display_name": "Demo",
        "short_description": "A demo",
        "author": ["Tester"],
        "license": "MIT",
        "version": "1.0.0",
        "source": {
            "type": "github_archive",
            "url": "https://github.com/example/demo/archive/v1.0.0.zip",
        },
    })
}

pub fn parse(value: &Value) -> Manifest {
    from_value("manifests/demo.yaml", value).expect("valid manifest")
}

pub fn response(body: impl Into<String>, status: u16) -> Response {
    Response {
        status,
        status_text: if status == 200 { "OK" } else { "Failure" }.into(),
        headers: Vec::new(),
        body: Box::new(Cursor::new(body.into().into_bytes())),
    }
}

pub fn redirect(location: &str) -> Response {
    let mut response = response("", 302);
    response.headers.push(("location".into(), location.into()));
    response
}

pub fn json_response(body: Value) -> Response {
    response(body.to_string(), 200)
}

/// Every request a scripted fetcher received, as `METHOD url`.
#[derive(Clone, Default)]
pub struct Calls(Arc<Mutex<Vec<String>>>);

impl Calls {
    pub fn urls(&self) -> Vec<String> {
        self.all()
            .into_iter()
            .map(|call| call.split_once(' ').unwrap().1.to_string())
            .collect()
    }

    pub fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

/// Runs the network check against `respond`, recording each request.
pub fn check(
    manifest: &Value,
    respond: impl Fn(&Request) -> Response + Send + Sync + 'static,
) -> (Vec<Finding>, Calls) {
    let calls = Calls::default();
    let recorder = calls.clone();
    let fetch = move |request: &Request| {
        recorder
            .0
            .lock()
            .unwrap()
            .push(format!("{} {}", request.method, request.url));
        Ok(respond(request))
    };
    let checker = Checker::new(Box::new(fetch), Duration::from_secs(15));
    let findings = checker.check("manifests/network_mod.yaml", &parse(manifest));
    (findings, calls)
}

pub fn codes(findings: &[Finding]) -> Vec<&'static str> {
    findings.iter().map(|item| item.code).collect()
}
