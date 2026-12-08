//! Checking a set of manifest files in parallel.

use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use crate::{
    changes::is_skipped,
    findings::Finding,
    manifest::{self, Loaded, SyntaxError},
    network::Checker,
};

const JOB_TIMEOUT: Duration = Duration::from_secs(480);
const WORKERS: usize = 6;

#[derive(Debug, Default)]
pub struct ValidationResult {
    pub findings: Vec<Finding>,
    pub notices: Vec<String>,
}

fn check_file(file: &str, checker: Option<&Checker>) -> Vec<Finding> {
    let loaded = match fs::read_to_string(file) {
        Ok(text) => manifest::load(file, &text),
        Err(error) => {
            let error = SyntaxError {
                message: error.to_string(),
                line: None,
            };
            Loaded {
                findings: vec![manifest::parse_error(file, error)],
                manifest: None,
            }
        }
    };
    let mut findings = loaded.findings;
    if let (Some(checker), Some(manifest)) = (checker, &loaded.manifest) {
        findings.extend(checker.check(file, manifest));
    }
    findings
}

/// Checks `files` in order, adding network checks when `checker` is given.
///
/// Fails when the whole job takes longer than eight minutes.
pub fn check_files(
    files: Vec<String>,
    checker: Option<Checker>,
) -> Result<ValidationResult, String> {
    let files = Arc::new(files);
    let checker = Arc::new(checker);
    let next = Arc::new(AtomicUsize::new(0));
    let (sender, receiver) = mpsc::channel();
    for _ in 0..WORKERS.min(files.len().max(1)) {
        let (files, checker, next, sender) =
            (files.clone(), checker.clone(), next.clone(), sender.clone());
        thread::spawn(move || {
            loop {
                let index = next.fetch_add(1, Ordering::SeqCst);
                let Some(file) = files.get(index) else { break };
                let result =
                    (!is_skipped(file)).then(|| check_file(file, checker.as_ref().as_ref()));
                if sender.send((index, result)).is_err() {
                    break;
                }
            }
        });
    }
    drop(sender);
    let deadline = std::time::Instant::now() + JOB_TIMEOUT;
    let mut results: Vec<Option<Option<Vec<Finding>>>> = (0..files.len()).map(|_| None).collect();
    for _ in 0..files.len() {
        let timeout = deadline.saturating_duration_since(std::time::Instant::now());
        let (index, result) = receiver.recv_timeout(timeout).map_err(|_| {
            format!(
                "manifest validation job timed out after {}ms",
                JOB_TIMEOUT.as_millis()
            )
        })?;
        results[index] = Some(result);
    }
    let mut validation = ValidationResult::default();
    for (file, result) in files.iter().zip(results) {
        match result.flatten() {
            None => validation
                .notices
                .push(format!("Skipped template or dotfile manifest {file}.")),
            Some(findings) => validation.findings.extend(findings),
        }
    }
    Ok(validation)
}
