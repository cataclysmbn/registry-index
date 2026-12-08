//! Checks registry manifests locally and in CI.
//!
//! ```text
//! validate-manifests [validate|check-urls] [--changes-file <file>] [--report <file>] [paths...]
//! validate-manifests --network-hosts
//! ```

use std::{env, fs, path::Path, process::ExitCode};

use registry_index::{
    changes::{is_skipped, manifest_files, read_changes},
    findings::{MAX_REPORT_BYTES, Severity, cap_report, render_report},
    manifest::check_generated_schema,
    network::{Checker, HttpFetch, NETWORK_HOSTS, REQUEST_TIMEOUT},
    validate::check_files,
};

#[derive(Default)]
struct Args {
    network: bool,
    changes_file: Option<String>,
    report: Option<String>,
    paths: Vec<String>,
}

fn parse_args(mut args: Vec<String>) -> Args {
    let mut parsed = Args::default();
    if matches!(
        args.first().map(String::as_str),
        Some("check-urls" | "validate")
    ) {
        parsed.network = args.remove(0) == "check-urls";
    }
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--changes-file" {
            parsed.changes_file = args.next();
        } else if let Some(file) = arg.strip_prefix("--changes-file=") {
            parsed.changes_file = Some(file.into());
        } else if arg == "--report" {
            parsed.report = args.next();
        } else if let Some(file) = arg.strip_prefix("--report=") {
            parsed.report = Some(file.into());
        } else {
            parsed.paths.push(arg);
        }
    }
    parsed
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args == ["--network-hosts"] {
        println!("{}", NETWORK_HOSTS.join(","));
        return ExitCode::SUCCESS;
    }
    let args = parse_args(args);
    let root = env::current_dir().expect("current directory");
    let mut notices = Vec::new();
    let files = match &args.changes_file {
        None => manifest_files(&root, &args.paths),
        Some(changes_file) => {
            let changes = match read_changes(Path::new(changes_file), &root) {
                Ok(changes) => changes,
                Err(error) => {
                    eprintln!("error: Could not read {changes_file}: {error}");
                    return ExitCode::FAILURE;
                }
            };
            let mut files = Vec::new();
            for change in changes {
                if change.code == "D" {
                    notices.push(format!(
                        "Deleted manifest {}; no content remains to validate.",
                        change.file
                    ));
                } else if is_skipped(&change.file) {
                    notices.push(format!(
                        "Skipped template or dotfile manifest {}.",
                        change.file
                    ));
                } else {
                    files.push(change.file);
                }
            }
            if files.is_empty() && notices.is_empty() {
                notices.push("No changed manifest files to validate.".into());
            }
            files
        }
    };
    let checker = args
        .network
        .then(|| Checker::new(Box::new(HttpFetch::default()), REQUEST_TIMEOUT));
    let mut result = match check_files(files, checker) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    if args.changes_file.is_none() {
        result.findings.splice(0..0, check_generated_schema(&root));
    }
    notices.append(&mut result.notices);
    for notice in &notices {
        eprintln!("notice: {notice}");
    }
    for item in &result.findings {
        eprintln!("{}", item.summary());
        eprintln!("{}", item.annotation());
    }
    if let Some(report) = &args.report {
        let text = cap_report(&render_report(&result.findings, &notices), MAX_REPORT_BYTES);
        if let Err(error) = fs::write(report, text) {
            eprintln!("error: Could not write {report}: {error}");
            return ExitCode::FAILURE;
        }
    }
    if result.findings.is_empty() {
        println!("All manifests passed validation.");
    } else {
        println!("Found {} manifest issue(s).", result.findings.len());
    }
    if result
        .findings
        .iter()
        .any(|item| item.severity == Severity::Error)
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
