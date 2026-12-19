//! Runs the github-script steps of the issue workflow in QuickJS (see `issue_workflow.js`).

use std::{collections::BTreeMap, fs};

use registry_index::manifest::parse_yaml;
use rquickjs::{CatchResultExt, Context, Promise, Runtime};
use serde::Deserialize;
use serde_json::Value;

/// The workflow fields the tests read; parsing fails if the workflow loses them.
#[derive(Deserialize)]
#[allow(dead_code)]
struct Workflow {
    jobs: BTreeMap<String, Job>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct Job {
    needs: Option<Needs>,
    #[serde(rename = "if")]
    condition: Option<String>,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(untagged)]
#[allow(dead_code)]
enum Needs {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct Step {
    id: Option<String>,
    name: Option<String>,
    #[serde(rename = "if")]
    condition: Option<String>,
    with: Option<With>,
}

#[derive(Deserialize)]
#[allow(dead_code)]
struct With {
    script: Option<String>,
}

/// Awaits `expression` after loading the tests and returns its JSON.
fn run(expression: &str) -> String {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/.github/workflows/issue-manifest-pr.yml"
    ))
    .expect("workflow");
    let workflow = parse_yaml(&text).expect("workflow YAML");
    let _: Workflow = serde_json::from_value(workflow.clone()).expect("workflow shape");
    let source = format!(
        "const workflow = {workflow};\n{}\n;(async () => JSON.stringify((await {expression}) ?? null))()",
        include_str!("issue_workflow.js"),
    );
    let runtime = Runtime::new().expect("QuickJS runtime");
    let context = Context::full(&runtime).expect("QuickJS context");
    context.with(|ctx| {
        let promise: Promise = ctx
            .eval(source)
            .catch(&ctx)
            .unwrap_or_else(|error| panic!("{error}"));
        promise
            .finish::<String>()
            .catch(&ctx)
            .unwrap_or_else(|error| panic!("{expression}: {error}"))
    })
}

macro_rules! workflow_tests {
    ($($test:ident: $name:literal,)*) => {
        const NAMES: &[&str] = &[$($name),*];
        $(
            #[test]
            fn $test() {
                run(&format!("tests[{}]()", Value::from($name)));
            }
        )*
    };
}

workflow_tests! {
    publication_guard_refuses_stale_and_closed_issue_snapshots: "publication guard refuses stale and closed issue snapshots",
    publication_guard_ignores_updated_at_bumps_from_comments: "publication guard ignores updated_at bumps from comments",
    publication_guard_refuses_human_or_unverified_branch_heads: "publication guard refuses human or unverified branch heads",
    publication_guard_invalidates_an_owned_previous_head: "publication guard invalidates an owned previous head and supplies its lease",
    publication_guard_treats_only_http_404_as_a_missing_branch: "publication guard treats only HTTP 404 as a missing branch",
    publication_guard_recognizes_the_latest_failed_status: "publication guard recognizes the latest failed status as bot ownership",
    publication_guard_finds_bot_ownership_beyond_the_first_page: "publication guard finds bot ownership beyond the first status page",
    failed_validation_still_schedules_publication_cleanup: "failed validation still schedules terminal publication cleanup",
    refused_publication_guard_still_schedules_the_bot_report: "a refused publication guard still schedules the bot report",
    refused_publication_guard_leaves_the_branch_head_unmarked: "a refused publication guard leaves the unowned branch head unmarked",
    commit_preparation_exposes_a_sha_only_after_its_status: "commit preparation exposes a SHA only after its ownership status succeeds",
    bot_comment_lookup_stops_at_the_first_match_or_page_budget: "bot comment lookup stops at the first match or its page budget",
    commit_preparation_ignores_updated_at_bumps_from_comments: "commit preparation ignores updated_at bumps from comments",
    bot_report_is_skipped_when_the_issue_changed: "bot report is skipped when the issue body changed, closed or lost its label",
    bot_report_replaces_an_earlier_success_after_refusal: "bot report replaces an earlier success when the publication guard refuses",
    closing_the_issue_closes_its_open_bot_pull_request: "closing the issue closes its open bot pull request",
    closing_the_issue_keeps_the_pull_request_after_a_reopen: "closing the issue keeps the pull request after a reopen",
}

#[test]
fn every_script_test_runs() {
    assert_eq!(
        run("Object.keys(tests)"),
        Value::from(NAMES.to_vec()).to_string()
    );
}
