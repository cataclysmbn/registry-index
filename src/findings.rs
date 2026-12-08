//! Findings and the report formats the workflows consume.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Severity {
    #[default]
    Error,
    Warning,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Finding {
    pub file: String,
    pub field: String,
    pub observed: String,
    pub fix: String,
    pub why: String,
    pub severity: Severity,
    pub code: &'static str,
    pub line: Option<usize>,
}

impl Finding {
    pub fn message(&self) -> String {
        format!(
            "{} = {} ({})\n{}\nFix: {}",
            self.field, self.observed, self.code, self.why, self.fix
        )
    }

    /// The workflow log and report line: `<severity> <file>: <message>`.
    pub fn summary(&self) -> String {
        format!(
            "{} {}: {}",
            self.severity.as_str(),
            self.file,
            self.message()
        )
    }

    /// The GitHub Actions workflow command for this finding.
    pub fn annotation(&self) -> String {
        let line = self
            .line
            .map(|line| format!(",line={line}"))
            .unwrap_or_default();
        format!(
            "::{} file={}{line},title={}::{}",
            self.severity.as_str(),
            escape_annotation(&self.file),
            escape_annotation(&format!("Manifest {}", self.code)),
            escape_annotation(&self.message())
        )
    }
}

fn escape_annotation(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
        .replace(':', "%3A")
        .replace(',', "%2C")
}

pub fn render_report(findings: &[Finding], notices: &[String]) -> String {
    let lines: Vec<String> = notices
        .iter()
        .map(|notice| format!("notice: {notice}"))
        .chain(findings.iter().map(Finding::summary))
        .collect();
    if lines.is_empty() {
        "No manifest problems found.".into()
    } else {
        lines.join("\n\n")
    }
}

pub const MAX_REPORT_BYTES: usize = 58_000;

/// Truncates the report to `max_bytes` of UTF-8 so it fits in a PR comment.
pub fn cap_report(report: &str, max_bytes: usize) -> String {
    if report.len() <= max_bytes {
        return report.into();
    }
    let suffix = format!("\n\nTruncated at {max_bytes} bytes; see the workflow log.");
    let mut end = max_bytes.saturating_sub(suffix.len());
    while !report.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &report[..end])
}
