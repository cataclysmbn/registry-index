//! Writes the manifest from the issue form in `ISSUE_BODY` to `manifests/<id>.yaml` and prints
//! the id. Errors go to stderr, which the workflow posts as the issue report.

use std::{env, fs, process::ExitCode};

use registry_index::issue::issue_manifest;

fn main() -> ExitCode {
    let result = issue_manifest(&env::var("ISSUE_BODY").unwrap_or_default()).and_then(|manifest| {
        fs::write(format!("manifests/{}.yaml", manifest.id), manifest.content)
            .map_err(|error| error.to_string())
            .map(|()| manifest.id)
    });
    match result {
        Ok(id) => {
            println!("{id}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
