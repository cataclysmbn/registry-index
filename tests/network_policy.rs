mod common;

use common::{check, manifest, redirect, response};
use registry_index::findings::Severity;
use serde_json::{Value, json};

fn direct(url: &str) -> Value {
    let mut value = manifest("network_mod");
    value["source"] = json!({ "type": "direct_url", "url": url });
    value
}

#[test]
fn network_checks_reject_untrusted_destinations_before_fetching() {
    for url in [
        "http://github.com/demo/mod.zip",
        "https://127.0.0.1/mod.zip",
        "http://169.254.169.254/latest/meta-data/",
        "https://[::1]/mod.zip",
        "https://github.com.evil.example/mod.zip",
        "https://example.com/mod.zip",
        "https://user:password@github.com/demo/mod.zip",
        "https://github.com:8443/demo/mod.zip",
    ] {
        let (findings, calls) = check(&direct(url), |_| response("", 200));
        assert_eq!(calls.all(), Vec::<String>::new(), "{url}");
        assert_eq!(findings.len(), 1, "{url}");
        assert_eq!(findings[0].severity, Severity::Error, "{url}");
        assert!(
            findings[0]
                .why
                .contains("Other hosts require maintainer review"),
            "{url}"
        );
    }
}

#[test]
fn network_checks_accept_the_default_https_port() {
    let (findings, calls) = check(&direct("https://GitHub.com:443/demo/mod.zip"), |_| {
        response("", 200)
    });
    assert_eq!(findings, []);
    assert_eq!(calls.urls(), ["https://github.com/demo/mod.zip"]);
}

#[test]
fn network_checks_reject_untrusted_redirects_without_requesting_them() {
    let (findings, calls) = check(&direct("https://github.com/demo/mod.zip"), |_| {
        redirect("http://127.0.0.1/private")
    });
    assert_eq!(calls.urls(), ["https://github.com/demo/mod.zip"]);
    assert_eq!(findings[0].severity, Severity::Error);
}

#[test]
fn network_checks_follow_relative_and_trusted_archive_redirects() {
    let (findings, calls) =
        check(
            &direct("https://github.com/demo/mod.zip"),
            |request| match request.url {
                "https://github.com/demo/mod.zip" => redirect("/demo/archive"),
                "https://github.com/demo/archive" => {
                    redirect("https://codeload.github.com/demo/archive")
                }
                _ => response("", 200),
            },
        );
    assert_eq!(findings, []);
    assert_eq!(
        calls.urls(),
        [
            "https://github.com/demo/mod.zip",
            "https://github.com/demo/archive",
            "https://codeload.github.com/demo/archive",
        ]
    );
}

#[test]
fn network_checks_reject_malformed_redirect_locations_as_errors() {
    let (findings, _) = check(&direct("https://github.com/demo/mod.zip"), |_| {
        redirect("https://[invalid")
    });
    assert_eq!(findings[0].severity, Severity::Error);
    assert!(findings[0].why.contains("Invalid redirect URL."));
}

#[test]
fn github_api_checks_reject_redirects_to_untrusted_hosts() {
    let mut value = direct("https://github.com/old.zip");
    value["homepage"] = json!("https://github.com/demo/mod");
    value["autoupdate"] = json!({ "type": "commit" });
    let (findings, calls) = check(&value, |request| {
        if request.url.contains("api.github.com") {
            redirect("https://example.com/private")
        } else {
            response("", 200)
        }
    });
    let api: Vec<String> = calls
        .urls()
        .into_iter()
        .filter(|url| url.contains("api.github.com"))
        .collect();
    assert_eq!(api, ["https://api.github.com/repos/demo/mod/commits/main"]);
    let branch = findings
        .iter()
        .find(|item| item.field == "autoupdate.branch")
        .unwrap();
    assert_eq!(
        (branch.code, branch.severity),
        ("commit-branch-unreachable", Severity::Error)
    );
}

#[test]
fn network_checks_bound_redirect_loops_and_treat_them_as_errors() {
    let (findings, calls) = check(&direct("https://github.com/demo/mod.zip"), |_| {
        redirect("/demo/mod.zip")
    });
    assert_eq!(calls.all().len(), 6);
    assert_eq!(findings[0].severity, Severity::Error);
    assert!(findings[0].why.contains("Too many HTTP redirects."));
}
