mod common;

use std::{
    fs,
    io::{self, Read},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use chrono::NaiveDate;
use common::{check, codes, json_response, manifest, parse, response};
use registry_index::{
    changes::read_changes,
    findings::{Finding, cap_report, render_report},
    manifest::{check_generated_schema, from_value, parse_text, static_findings},
    network::{Checker, Request, Response, commit_version, github_repository, updater_semver},
    validate::check_files,
};
use serde_json::{Value, json};

fn canonical(value: &Value) -> Result<(), Box<Finding>> {
    from_value("manifests/demo_mod.yaml", value).map(|_| ())
}

fn with(mut value: Value, changes: Value) -> Value {
    for (key, item) in changes.as_object().unwrap() {
        value[key] = item.clone();
    }
    value
}

#[test]
fn canonical_schema_rejects_malformed_fields() {
    let id = canonical(&manifest("bad\u{1}id")).unwrap_err();
    assert_eq!((id.field.as_str(), id.code), ("id", "manifest-schema"));
    assert!(id.observed.contains("bad"));
    assert!(id.why.contains("control"));

    let version = canonical(&with(manifest("demo_mod"), json!({ "version": "1.0" }))).unwrap_err();
    assert_eq!(version.field, "version");
    assert!(version.why.contains("SemVer"));

    let range = json!({ "dependencies": { "bn": "not a range" } });
    let range = canonical(&with(manifest("demo_mod"), range)).unwrap_err();
    assert_eq!(
        (range.field.as_str(), range.observed.as_str()),
        ("dependencies.bn", "\"not a range\"")
    );
}

#[test]
fn canonical_schema_rejects_semantic_conflicts() {
    let source = manifest("demo_mod")["source"].clone();
    for (changes, field) in [
        (
            json!({ "previous_releases": [{ "version": "1.0.0", "source": source }] }),
            "previous_releases",
        ),
        (
            json!({ "previous_releases": [
                { "version": "0.9.0", "source": source },
                { "version": "0.9.0", "source": source },
            ] }),
            "previous_releases",
        ),
        (json!({ "parent": "Demo_Mod" }), "parent"),
        (
            json!({ "dependencies": { "bn": ">=1.0.0" }, "conflicts": { "BN": ">=1.0.0" } }),
            "dependencies/conflicts",
        ),
    ] {
        let issue = canonical(&with(manifest("demo_mod"), changes)).unwrap_err();
        assert_eq!(
            (issue.code, issue.field.as_str()),
            ("manifest-semantic", field)
        );
    }
}

#[test]
fn observed_values_retain_array_indices_and_dotted_dependency_keys() {
    let author = canonical(&with(manifest("demo_mod"), json!({ "author": [123] }))).unwrap_err();
    assert_eq!(
        (author.field.as_str(), author.observed.as_str()),
        ("author.0", "123")
    );
    let dotted = json!({ "dependencies": { "broken.id": "not a range" } });
    let dotted = canonical(&with(manifest("demo_mod"), dotted)).unwrap_err();
    assert_eq!(
        (dotted.field.as_str(), dotted.observed.as_str()),
        ("dependencies.broken.id", "\"not a range\"")
    );
}

#[test]
fn missing_and_null_fields_name_the_field() {
    let mut value = manifest("demo_mod");
    value.as_object_mut().unwrap().remove("display_name");
    let missing = canonical(&value).unwrap_err();
    assert_eq!(
        (missing.field.as_str(), missing.observed.as_str()),
        ("display_name", "undefined")
    );
    let null = canonical(&with(manifest("demo_mod"), json!({ "homepage": null }))).unwrap_err();
    assert_eq!(
        (null.field.as_str(), null.observed.as_str()),
        ("homepage", "null")
    );
}

#[test]
fn canonical_schema_accepts_valid_ranges_prereleases_and_strict_timestamps() {
    let value = manifest("demo_mod");
    let value = with(
        value.clone(),
        json!({
            "version": "1.2.3-beta.1+build.9",
            "dependencies": { "bn": ">=0.12.0 <1.0.0" },
            "previous_releases": [{
                "version": "1.0.0",
                "source": value["source"],
                "released_at": "2024-01-31T00:00:00Z",
            }],
            "last_updated": "2024-02-01T00:00:00Z",
            "license": 5,
        }),
    );
    assert_eq!(canonical(&value), Ok(()));
    let bad = with(value, json!({ "last_updated": "2024-02-01" }));
    assert_eq!(canonical(&bad).unwrap_err().field, "last_updated");
}

#[test]
fn short_description_counts_utf16_code_units() {
    let fits = with(
        manifest("demo_mod"),
        json!({ "short_description": "😀".repeat(100) }),
    );
    assert_eq!(canonical(&fits), Ok(()));
    let long = with(
        manifest("demo_mod"),
        json!({ "short_description": format!("x{}", "😀".repeat(100)) }),
    );
    assert_eq!(canonical(&long).unwrap_err().field, "short_description");
}

#[test]
fn matches_updater_github_repository_parsing() {
    let repository = |owner: &str, repo: &str| Some((owner.to_string(), repo.to_string()));
    assert_eq!(
        github_repository("https://github.com/example/demo.git"),
        repository("example", "demo")
    );
    assert_eq!(
        github_repository("http://github.com/example/demo/tree/main"),
        repository("example", "demo")
    );
    assert_eq!(
        github_repository("example/demo"),
        repository("example", "demo")
    );
    assert_eq!(github_repository("ftp://github.com/example/demo"), None);
    assert_eq!(
        github_repository("https://user@github.com/example/demo"),
        None
    );
    assert_eq!(
        github_repository("https://github.com:443/example/demo"),
        None
    );
}

#[test]
fn requires_the_manifest_filename_to_exactly_match_its_id() {
    let findings = static_findings(
        "manifests/thogs_zombies.yaml",
        &parse(&manifest("thg_Thogs_Zs")),
    );
    let issue = findings
        .iter()
        .find(|item| item.code == "filename-id-mismatch")
        .unwrap();
    assert_eq!(issue.observed, "\"thg_Thogs_Zs\"");
    assert!(issue.fix.contains("manifests/thg_Thogs_Zs.yaml"));
    assert_eq!(
        static_findings(
            "manifests/thg_Thogs_Zs.yaml",
            &parse(&manifest("thg_Thogs_Zs"))
        ),
        []
    );
}

#[test]
fn matches_updater_tag_normalization_and_semver_parsing() {
    assert_eq!(updater_semver("v1.2.3").as_deref(), Some("1.2.3"));
    assert_eq!(
        updater_semver("V01.002.3-beta.1+build.9").as_deref(),
        Some("1.2.3-beta.1+build.9")
    );
    for tag in [
        "Release",
        "v1.2",
        "v1.2.3-beta..1",
        "v1.2.3-beta.01",
        "v999999999999999999999.2.3",
    ] {
        assert_eq!(updater_semver(tag), None, "{tag}");
    }
}

#[test]
fn reports_static_autoupdate_problems() {
    let release = with(
        manifest("demo_mod"),
        json!({
            "source": {
                "type": "direct_url",
                "url": "https://github.com/example/demo/releases/download/Release/demo.zip",
            },
            "autoupdate": { "type": "tag", "regex": "(" },
        }),
    );
    let findings = static_findings("manifests/demo_mod.yaml", &parse(&release));
    assert_eq!(
        codes(&findings),
        ["tag-regex", "missing-release-asset-template"]
    );
    assert!(findings[1].fix.contains("autoupdate.url") && findings[1].fix.contains("$version"));

    let branch = with(
        manifest("demo_mod"),
        json!({ "autoupdate": { "type": "commit", "branch": "  " } }),
    );
    assert_eq!(
        codes(&static_findings("manifests/demo_mod.yaml", &parse(&branch))),
        ["commit-branch"]
    );
}

fn network_manifest() -> Value {
    with(
        manifest("network_mod"),
        json!({
            "homepage": "https://github.com/example/demo",
            "source": { "type": "direct_url", "url": "https://github.com/old.zip" },
            "autoupdate": {
                "type": "tag",
                "update_url": "https://github.com/example/demo",
                "url": "https://github.com/releases/$version/demo.zip",
                "icon_url": "https://github.com/icons/$version.png",
            },
        }),
    )
}

fn direct(url: &str) -> Value {
    with(
        manifest("network_mod"),
        json!({ "source": { "type": "direct_url", "url": url } }),
    )
}

/// Answers GitHub API requests with `api` and every other URL with 200.
fn api(body: Value) -> impl Fn(&Request) -> Response + Send + Sync {
    move |request| {
        if request.url.contains("api.github.com") {
            json_response(body.clone())
        } else {
            response("ok", 200)
        }
    }
}

#[test]
fn falls_back_to_get_when_a_server_rejects_head() {
    let (findings, calls) = check(&direct("https://github.com/archive.zip"), |request| {
        if request.method == "HEAD" {
            response("", 405)
        } else {
            response("ok", 200)
        }
    });
    assert_eq!(findings, []);
    assert_eq!(
        calls.all(),
        [
            "HEAD https://github.com/archive.zip",
            "GET https://github.com/archive.zip"
        ]
    );
}

#[test]
fn reports_transient_url_failures_as_warnings() {
    let (findings, _) = check(&direct("https://github.com/archive.zip"), |_| {
        response("", 503)
    });
    assert_eq!(codes(&findings), ["url-check-transient"]);
    assert_eq!(findings[0].severity.as_str(), "warning");
    assert!(
        findings[0]
            .why
            .contains("HTTP 503 Failure; transient failure, retry later")
    );
}

#[test]
fn reports_github_rate_limits_as_warnings() {
    let (findings, _) = check(&network_manifest(), |request| {
        if !request.url.contains("api.github.com") {
            return response("ok", 200);
        }
        let mut limited = response(
            json!({ "message": "API rate limit exceeded" }).to_string(),
            403,
        );
        limited
            .headers
            .push(("x-ratelimit-remaining".into(), "0".into()));
        limited
    });
    let issue = findings
        .iter()
        .find(|item| item.code == "github-tags-check-transient")
        .unwrap();
    assert_eq!(issue.severity.as_str(), "warning");
}

#[test]
fn allows_fixed_tag_url_and_icon_templates_without_version() {
    let value = with(
        network_manifest(),
        json!({ "autoupdate": {
            "type": "tag",
            "url": "https://github.com/latest/mod.zip",
            "icon_url": "https://github.com/icon.png",
        } }),
    );
    assert_eq!(
        static_findings("manifests/network_mod.yaml", &parse(&value)),
        []
    );
    let (findings, calls) = check(&value, api(json!([{ "name": "v1.2.3" }])));
    assert_eq!(findings, []);
    assert!(
        calls
            .urls()
            .contains(&"https://github.com/latest/mod.zip".into())
    );
    assert!(!calls.urls().contains(&"https://github.com/icon.png".into()));
}

#[test]
fn accepts_icon_url_on_any_https_host_without_fetching_it() {
    let value = with(
        network_manifest(),
        json!({ "icon_url": "https://i.imgur.com/ASeUxFT.png" }),
    );
    let (findings, calls) = check(&value, api(json!([{ "name": "v1.2.3" }])));
    assert_eq!(findings, []);
    assert!(!calls.urls().iter().any(|url| url.contains("imgur")));
}

#[test]
fn rejects_non_https_icon_url() {
    let value = with(
        network_manifest(),
        json!({ "icon_url": "http://i.imgur.com/ASeUxFT.png" }),
    );
    assert_eq!(canonical(&value).unwrap_err().field, "icon_url");
}

#[test]
fn reports_a_broken_fixed_tag_url_after_substitution() {
    let value = with(
        network_manifest(),
        json!({ "autoupdate": { "type": "tag", "url": "https://github.com/latest/missing.zip" } }),
    );
    let (findings, _) = check(&value, |request| match request.url {
        url if url.contains("api.github.com") => json_response(json!([{ "name": "v1.2.3" }])),
        url if url.contains("missing.zip") => response("missing", 404),
        _ => response("ok", 200),
    });
    let issue = findings
        .iter()
        .find(|item| item.code == "generated-url-unreachable")
        .unwrap();
    assert_eq!(issue.observed, "\"https://github.com/latest/missing.zip\"");
}

#[test]
fn resolves_codeload_source_fallback_using_updater_precedence() {
    let value = with(
        manifest("network_mod"),
        json!({
            "source": {
                "type": "github_archive",
                "url": "https://codeload.github.com/example/demo/zip/refs/tags/v1.0.0",
            },
            "autoupdate": { "type": "tag" },
        }),
    );
    let (findings, calls) = check(&value, api(json!([{ "name": "v1.2.3" }])));
    assert_eq!(findings, []);
    assert!(
        calls
            .urls()
            .contains(&"https://api.github.com/repos/example/demo/tags?per_page=100".into())
    );
}

#[test]
fn checks_commit_generated_urls_with_updater_calver_rather_than_raw_sha() {
    let value = with(
        network_manifest(),
        json!({ "autoupdate": {
            "type": "commit",
            "branch": "main",
            "url": "https://github.com/releases/$version.zip",
            "icon_url": "https://github.com/icons/$version.png",
        } }),
    );
    let sha = "abcdef0123456789abcdef0123456789abcdef01";
    assert_eq!(
        commit_version(sha, NaiveDate::from_ymd_opt(2025, 1, 9).unwrap()),
        "2025.1.9-abcdef0"
    );
    let version = commit_version(sha, chrono::Local::now().date_naive());
    let missing = format!("{version}.zip");
    let (findings, calls) = check(&value, move |request| match request.url {
        url if url.contains("api.github.com") => json_response(json!({ "sha": sha })),
        url if url.contains(&missing) => response("missing", 404),
        _ => response("ok", 200),
    });
    assert_eq!(codes(&findings), ["generated-url-unreachable"]);
    assert!(
        calls
            .urls()
            .contains(&format!("https://github.com/releases/{version}.zip"))
    );
}

#[test]
fn commit_without_templates_retains_current_source_and_icon() {
    let value = with(
        network_manifest(),
        json!({ "autoupdate": { "type": "commit" } }),
    );
    let (findings, calls) = check(&value, api(json!({ "sha": "a".repeat(40) })));
    assert_eq!(findings, []);
    assert_eq!(
        calls
            .urls()
            .iter()
            .filter(|url| url.contains("old.zip"))
            .count(),
        1
    );
}

#[test]
fn reports_an_invalid_commit_response() {
    let value = with(
        network_manifest(),
        json!({ "autoupdate": { "type": "commit" } }),
    );
    let (findings, _) = check(&value, api(json!({ "sha": "short" })));
    assert_eq!(codes(&findings), ["commit-response-invalid"]);
}

/// A response body that never sends data and fails once the request times out.
struct StalledBody {
    until: Instant,
    aborted: Arc<AtomicBool>,
}

impl Read for StalledBody {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        std::thread::sleep(self.until.saturating_duration_since(Instant::now()));
        self.aborted.store(true, Ordering::SeqCst);
        Err(io::ErrorKind::TimedOut.into())
    }
}

#[test]
fn aborts_a_stalled_github_api_response_body() {
    let aborted = Arc::new(AtomicBool::new(false));
    let flag = aborted.clone();
    let fetch = move |request: &Request| {
        if !request.url.contains("api.github.com") {
            return Ok(response("ok", 200));
        }
        let body = StalledBody {
            until: Instant::now() + request.timeout,
            aborted: flag.clone(),
        };
        Ok(Response {
            body: Box::new(body),
            ..response("", 200)
        })
    };
    let checker = Checker::new(Box::new(fetch), Duration::from_millis(200));
    let findings = checker.check("manifests/network_mod.yaml", &parse(&network_manifest()));
    assert!(aborted.load(Ordering::SeqCst));
    assert!(codes(&findings).contains(&"github-tags-check-transient"));
}

#[test]
fn checks_the_generated_schema_against_the_canonical_validator() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert_eq!(check_generated_schema(root), []);

    let copy = tempfile::tempdir().unwrap();
    fs::create_dir(copy.path().join("generated")).unwrap();
    let mut schema: Value = serde_json::from_str(
        &fs::read_to_string(root.join("generated/mod_manifest.schema.json")).unwrap(),
    )
    .unwrap();
    schema["properties"]["id"]["minLength"] = json!(2);
    fs::write(
        copy.path().join("generated/mod_manifest.schema.json"),
        schema.to_string(),
    )
    .unwrap();
    assert_eq!(
        codes(&check_generated_schema(copy.path())),
        ["generated-schema-drift"]
    );

    fs::write(copy.path().join("generated/mod_manifest.schema.json"), "{").unwrap();
    assert_eq!(
        codes(&check_generated_schema(copy.path())),
        ["generated-schema-parse-error"]
    );
}

#[test]
fn explains_why_a_fixed_release_tag_cannot_autoupdate() {
    let (findings, _) = check(&network_manifest(), api(json!([{ "name": "Release" }])));
    let issue = findings
        .iter()
        .find(|item| item.code == "no-compatible-semver-tag")
        .unwrap();
    assert!(issue.fix.contains("v1.2.3"));
    assert!(issue.why.contains("exactly three numeric components"));
    assert_eq!(issue.observed, "[\"Release\"]");
}

#[test]
fn reports_tag_lists_that_leave_no_candidate() {
    let (findings, _) = check(&network_manifest(), api(json!([])));
    assert_eq!(codes(&findings), ["no-tags"]);
    let filtered = with(
        network_manifest(),
        json!({ "autoupdate": { "type": "tag", "regex": "^release-", "url": "https://github.com/a.zip" } }),
    );
    let (findings, _) = check(&filtered, api(json!([{ "name": "v1.2.3" }])));
    assert_eq!(codes(&findings), ["regex-filtered-all"]);
    assert_eq!(findings[0].observed, "\"^release-\"");
}

#[test]
fn checks_substituted_source_url_for_the_selected_latest_tag() {
    let (findings, calls) = check(&network_manifest(), |request| match request.url {
        url if url.contains("api.github.com") => {
            json_response(json!([{ "name": "v1.0.0" }, { "name": "v1.2.3" }]))
        }
        url if url.contains("releases/") => response("missing", 404),
        _ => response("ok", 200),
    });
    assert!(codes(&findings).contains(&"generated-url-unreachable"));
    assert!(
        calls
            .urls()
            .iter()
            .any(|url| url.contains("releases/v1.2.3/demo.zip"))
    );
}

#[test]
fn does_not_report_generated_urls_when_all_substituted_urls_are_reachable() {
    let (findings, _) = check(&network_manifest(), api(json!([{ "name": "v1.2.3" }])));
    assert_eq!(findings, []);
}

#[test]
fn handles_nul_delimited_rename_copy_delete_and_unicode_records() {
    let directory = tempfile::tempdir().unwrap();
    let changes = [
        "R100",
        "manifests/old.yaml",
        "manifests/new.yaml",
        "C100",
        "manifests/old.yaml",
        "manifests/새 파일.yaml",
        "D",
        "manifests/deleted.yaml",
        "M",
        "docs/readme.md",
        "M",
        "manifests/../outside.yaml",
        "",
    ]
    .join("\0");
    let changes_file = directory.path().join("changes.z");
    fs::write(&changes_file, changes).unwrap();
    let parsed = read_changes(&changes_file, directory.path()).unwrap();
    assert_eq!(
        parsed
            .iter()
            .map(|change| change.code.as_str())
            .collect::<Vec<_>>(),
        ["R", "C", "D"]
    );
    assert_eq!(parsed[1].file, "manifests/새 파일.yaml");
    assert_eq!(parsed[0].old_file.as_deref(), Some("manifests/old.yaml"));
}

#[test]
fn parses_yaml_and_keeps_report_text_bounded() {
    assert!(
        parse_text("demo.yaml", "schema_version: 1.0\nid: demo\n")
            .unwrap()
            .is_object()
    );
    let report = render_report(
        &[Finding {
            file: "manifests/x.yaml".into(),
            field: "id".into(),
            observed: "bad".into(),
            fix: "rename it".into(),
            why: "stable identity".into(),
            code: "filename-id-mismatch",
            ..Finding::default()
        }],
        &[],
    );
    assert_eq!(
        report,
        "error manifests/x.yaml: id = bad (filename-id-mismatch)\nstable identity\nFix: rename it"
    );
    assert_eq!(render_report(&[], &[]), "No manifest problems found.");
    assert!(cap_report(&"a".repeat(100), 40).len() <= 160);
    let unicode = cap_report(&"한".repeat(100_000), 58_000);
    assert!(unicode.len() <= 58_000);
    assert!(unicode.ends_with("Truncated at 58000 bytes; see the workflow log."));
}

#[test]
fn yaml_scalars_follow_javascript_types() {
    let value = parse_text("demo.yaml", "a: 1.0\nb: yes\nc: 010\nd: ~\n").unwrap();
    assert_eq!(value, json!({ "a": 1, "b": "yes", "c": 8, "d": null }));
    assert!(parse_text("demo.yaml", "a: 1\na: 2\n").is_err());
}

#[test]
fn reports_the_yaml_parse_error_line_for_annotations() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("demo.yaml");
    fs::write(
        &file,
        "id: demo\nhomepage: \"https://example.com/\ndependencies:\n  bn: \">=0.12.0\"\n",
    )
    .unwrap();
    let result = check_files(vec![file.to_string_lossy().into()], None).unwrap();
    let found: Vec<_> = result
        .findings
        .iter()
        .map(|item| (item.code, item.line))
        .collect();
    assert_eq!(found, [("parse-error", Some(4))]);
    assert!(result.findings[0].annotation().contains(",line=4,"));
}

#[test]
fn check_files_keeps_file_order_and_skips_templates() {
    let root = tempfile::tempdir().unwrap();
    let files: Vec<String> = ["_template.yaml", "a.yaml", "b.yaml", "missing.yaml"]
        .iter()
        .map(|name| root.path().join(name).to_string_lossy().into())
        .collect();
    fs::write(&files[1], "id: [").unwrap();
    fs::write(&files[2], "id: b\n").unwrap();
    let result = check_files(files.clone(), None).unwrap();
    assert_eq!(
        result.notices,
        [format!(
            "Skipped template or dotfile manifest {}.",
            files[0]
        )]
    );
    let found: Vec<_> = result
        .findings
        .iter()
        .map(|item| (item.file.as_str(), item.code))
        .collect();
    assert_eq!(
        found,
        [
            (files[1].as_str(), "parse-error"),
            (files[2].as_str(), "manifest-schema"),
            (files[3].as_str(), "parse-error"),
        ]
    );
}

fn modinfo(files: Value) -> impl Fn(&Request) -> Response + Send + Sync {
    move |request| {
        if request.url.contains("/git/trees/") {
            let tree: Vec<Value> = files
                .as_object()
                .unwrap()
                .keys()
                .map(|path| json!({ "path": path, "type": "blob" }))
                .collect();
            return json_response(json!({ "tree": tree }));
        }
        match files
            .as_object()
            .unwrap()
            .iter()
            .find(|(path, _)| request.url.ends_with(&format!("/{path}")))
        {
            Some((_, Value::String(text))) => response(text.clone(), 200),
            Some((_, body)) => json_response(body.clone()),
            None => response("ok", 200),
        }
    }
}

fn pinned(id: &str, author: &str) -> Value {
    with(
        manifest(id),
        json!({
            "author": [author],
            "source": {
                "type": "github_archive",
                "url": "https://github.com/example/demo/archive/refs/heads/main.zip",
                "commit_sha": "64fe69a3fa0a47e236318cf5a7fc2339eabb1e38",
            },
        }),
    )
}

#[test]
fn rejects_id_and_author_that_do_not_match_the_mod_info() {
    let files = json!({ "modinfo.json": [{ "type": "MOD_INFO", "id": "more_world", "authors": ["Grok"] }] });
    let (findings, calls) = check(&pinned("my_mod", "you"), modinfo(files));
    let found: Vec<_> = findings
        .iter()
        .map(|item| (item.code, item.field.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("modinfo-id-mismatch", "id"),
            ("modinfo-author-mismatch", "author")
        ]
    );
    assert!(findings[0].fix.contains("more_world"));
    assert!(calls.urls().contains(
        &"https://raw.githubusercontent.com/example/demo/64fe69a3fa0a47e236318cf5a7fc2339eabb1e38/modinfo.json".into()
    ));
}

#[test]
fn accepts_normalized_ident_and_partial_author_from_modinfo_url() {
    let value = with(
        manifest("arts_guns"),
        json!({
            "author": ["Artyom177"],
            "modinfo_url": "https://raw.githubusercontent.com/example/demo/main/mods/arts/modinfo.json",
        }),
    );
    let files = json!({
        "mods/arts/modinfo.json": { "type": "mod_info", "ident": "Arts' Guns", "authors": ["Artyom177, Leon713"] },
    });
    let (findings, _) = check(&value, modinfo(files));
    assert_eq!(findings, []);
}

#[test]
fn matches_any_mod_info_found_in_a_multi_mod_archive() {
    let files = json!({
        "a/modinfo.json": [{ "type": "MOD_INFO", "id": "first", "authors": ["A"] }],
        "b/modinfo.json": [{ "type": "MOD_INFO", "id": "Second", "maintainers": ["B"] }],
    });
    let (findings, _) = check(&pinned("second", "B"), modinfo(files));
    assert_eq!(findings, []);
}

#[test]
fn reports_a_missing_modinfo_json_as_an_error() {
    let (findings, _) = check(&pinned("my_mod", "you"), modinfo(json!({})));
    assert_eq!(codes(&findings), ["modinfo-missing"]);
}

#[test]
fn accepts_mod_info_with_trailing_commas_and_skips_soundpacks() {
    let files = json!({
        "modinfo.json": r#"[{ "type": "MOD_INFO", "id": "filthy_clothing", "authors": ["Wishduck"], },]"#,
    });
    let (findings, _) = check(&pinned("filthy_clothing", "Wishduck"), modinfo(files));
    assert_eq!(findings, []);
    let soundpack = with(
        pinned("my_mod", "you"),
        json!({ "package_type": "soundpack" }),
    );
    let (findings, calls) = check(&soundpack, modinfo(json!({})));
    assert_eq!(findings, []);
    assert!(
        !calls
            .urls()
            .iter()
            .any(|url| url.contains("api.github.com"))
    );
}

#[test]
fn reports_invalid_mod_info_json_as_transient() {
    let files = json!({ "modinfo.json": "{ id: unquoted }" });
    let (findings, _) = check(&pinned("my_mod", "you"), modinfo(files));
    assert_eq!(codes(&findings), ["modinfo-check-transient"]);
}

#[test]
fn caches_repeated_urls_within_one_run() {
    let count = Arc::new(AtomicUsize::new(0));
    let counter = count.clone();
    let fetch = move |_: &Request| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(response("", 200))
    };
    let checker = Checker::new(Box::new(fetch), Duration::from_secs(15));
    let value = parse(&direct("https://github.com/archive.zip"));
    assert_eq!(checker.check("manifests/a.yaml", &value), []);
    assert_eq!(checker.check("manifests/b.yaml", &value), []);
    assert_eq!(count.load(Ordering::SeqCst), 1);
}
