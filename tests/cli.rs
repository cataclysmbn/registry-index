//! Tests the command-line output that the GitHub workflows read.

use std::{fs, path::Path, process::Command};

fn run(cwd: &Path, args: &[&str]) -> (i32, String, String) {
    let output = Command::new(VALIDATE)
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("binary runs");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

const VALIDATE: &str = env!("CARGO_BIN_EXE_validate-manifests");
const VALID: &str = "schema_version: \"1.0\"\nid: demo\ndisplay_name: Demo\nshort_description: A demo\n\
    author: [Tester]\nversion: 1.0.0\nsource:\n  type: direct_url\n  url: https://github.com/demo.zip\n";

#[test]
fn prints_the_network_hosts_for_the_egress_policy() {
    let (code, stdout, _) = run(Path::new("."), &["--network-hosts"]);
    assert_eq!(code, 0);
    assert_eq!(
        stdout,
        "github.com,api.github.com,raw.githubusercontent.com,codeload.github.com,\
         objects.githubusercontent.com,release-assets.githubusercontent.com,gitlab.com\n"
    );
}

#[test]
fn validates_every_manifest_in_the_repository() {
    let (code, stdout, stderr) = run(Path::new(env!("CARGO_MANIFEST_DIR")), &["validate"]);
    assert_eq!(
        (code, stdout.as_str()),
        (0, "All manifests passed validation.\n"),
        "{stderr}"
    );
}

#[test]
fn validates_changed_files_and_writes_the_report() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("manifests")).unwrap();
    fs::write(root.path().join("manifests/demo.yaml"), VALID).unwrap();
    fs::write(root.path().join("manifests/other.yaml"), VALID).unwrap();
    let changes = "M\0manifests/demo.yaml\0D\0manifests/gone.yaml\0A\0manifests/_t.yaml\0M\0manifests/other.yaml\0";
    fs::write(root.path().join("changes.z"), changes).unwrap();
    let (code, stdout, stderr) = run(
        root.path(),
        &[
            "validate",
            "--changes-file",
            "changes.z",
            "--report=report.md",
        ],
    );
    assert_eq!((code, stdout.as_str()), (1, "Found 1 manifest issue(s).\n"));
    let report = fs::read_to_string(root.path().join("report.md")).unwrap();
    assert_eq!(
        report,
        "notice: Deleted manifest manifests/gone.yaml; no content remains to validate.\n\n\
         notice: Skipped template or dotfile manifest manifests/_t.yaml.\n\n\
         error manifests/other.yaml: id = \"demo\" (filename-id-mismatch)\n\
         The generated index and autoupdater use filenames as stable manifest identities.\n\
         Fix: Rename the file to manifests/demo.yaml (the exact basename must equal id)."
    );
    assert!(stderr.contains(
        "::error file=manifests/other.yaml,title=Manifest filename-id-mismatch::id = \"demo\" (filename-id-mismatch)%0A"
    ));
}

#[test]
fn reports_when_no_manifest_changed() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("changes.z"), "M\0README.md\0").unwrap();
    let (code, stdout, stderr) = run(
        root.path(),
        &[
            "check-urls",
            "--changes-file",
            "changes.z",
            "--report",
            "report.md",
        ],
    );
    assert_eq!(
        (code, stdout.as_str()),
        (0, "All manifests passed validation.\n")
    );
    assert_eq!(stderr, "notice: No changed manifest files to validate.\n");
    assert_eq!(
        fs::read_to_string(root.path().join("report.md")).unwrap(),
        "notice: No changed manifest files to validate."
    );
}

#[test]
fn validates_explicit_paths_and_the_generated_schema() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("manifests")).unwrap();
    fs::write(root.path().join("manifests/demo.yaml"), VALID).unwrap();
    let (code, stdout, stderr) = run(root.path(), &["manifests/demo.yaml"]);
    assert_eq!((code, stdout.as_str()), (1, "Found 1 manifest issue(s).\n"));
    assert!(stderr.contains("generated/mod_manifest.schema.json: <root> = \"<unparseable>\""));
    fs::create_dir(root.path().join("generated")).unwrap();
    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("generated/mod_manifest.schema.json");
    fs::copy(
        schema,
        root.path().join("generated/mod_manifest.schema.json"),
    )
    .unwrap();
    let (code, stdout, _) = run(root.path(), &["manifests/demo.yaml"]);
    assert_eq!(
        (code, stdout.as_str()),
        (0, "All manifests passed validation.\n")
    );
}

const ISSUE: &str = env!("CARGO_BIN_EXE_issue-manifest");

fn issue(body: &str) -> (tempfile::TempDir, i32, String, String) {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("manifests")).unwrap();
    let output = Command::new(ISSUE)
        .env("ISSUE_BODY", body)
        .current_dir(root.path())
        .output()
        .unwrap();
    let code = output.status.code().unwrap_or(-1);
    (
        root,
        code,
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn issue_manifest_writes_the_formatted_manifest_and_prints_its_id() {
    let (root, code, stdout, stderr) =
        issue("### Manifest\r\n\r\n```yaml\r\nid:  demo\r\nauthor: [a,b]\r\n```\r\n");
    assert_eq!((code, stdout.as_str(), stderr.as_str()), (0, "demo\n", ""));
    assert_eq!(
        fs::read_to_string(root.path().join("manifests/demo.yaml")).unwrap(),
        "id: demo\nauthor: [a, b]\n"
    );
}

#[test]
fn issue_manifest_reports_errors_on_stderr() {
    let (root, code, stdout, stderr) = issue("no manifest here");
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert_eq!(
        stderr,
        "error: The issue has no YAML block under `### Manifest`.\n"
    );
    assert_eq!(
        fs::read_dir(root.path().join("manifests")).unwrap().count(),
        0
    );
}
