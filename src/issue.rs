//! Manifests submitted through the GitHub issue form.

use std::sync::LazyLock;

use pretty_yaml::config::{
    DashSpacing, FormatOptions, LanguageOptions, LayoutOptions, LineBreak, Quotes,
};
use regress::Regex;
use serde::Deserialize;

use crate::{js, manifest};

static MANIFEST_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| js::regex(r"^### Manifest\n+```(?:yaml)?\n([\s\S]*?)\n```", "m"));
static ISSUE_ID: LazyLock<Regex> = LazyLock::new(|| js::regex("^[A-Za-z0-9-][A-Za-z0-9_-]*$", ""));

/// An id that is safe as a file name and cannot name a template (`_*`).
#[derive(Debug, Deserialize)]
#[serde(try_from = "String")]
struct IssueId(String);

impl TryFrom<String> for IssueId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if js::is_match(&ISSUE_ID, &id) {
            Ok(Self(id))
        } else {
            Err(
                "id must start with a letter, number, or hyphen and contain only letters, numbers, underscores, and hyphens",
            )
        }
    }
}

#[derive(Debug, Deserialize)]
struct IssueFields {
    id: IssueId,
}

#[derive(Debug, PartialEq, Eq)]
pub struct IssueManifest {
    pub id: String,
    /// The manifest as `deno fmt` would format it.
    pub content: String,
}

/// Extracts the YAML block under `### Manifest` and formats it.
pub fn issue_manifest(body: &str) -> Result<IssueManifest, String> {
    let body = body.replace("\r\n", "\n");
    let content = MANIFEST_BLOCK
        .find(&body)
        .and_then(|found| found.group(1))
        .map(|range| js::trim(&body[range]))
        .filter(|content| !content.is_empty())
        .ok_or("The issue has no YAML block under `### Manifest`.")?;
    let value = manifest::parse_yaml(content).map_err(|error| error.message)?;
    let fields: IssueFields = serde_json::from_value(value).map_err(|error| error.to_string())?;
    Ok(IssueManifest {
        id: fields.id.0,
        content: format_yaml(&format!("{content}\n"))?,
    })
}

/// Formats YAML exactly like `deno fmt` with default options (Deno 2.9 pins `pretty_yaml` 0.5.0).
pub fn format_yaml(text: &str) -> Result<String, String> {
    let ignored = text
        .lines()
        .take_while(|line| line.starts_with('#'))
        .any(|line| line[1..].trim().starts_with("deno-fmt-ignore-file"));
    if ignored {
        return Ok(text.into());
    }
    let options = FormatOptions {
        layout: LayoutOptions {
            print_width: 80,
            indent_width: 2,
            line_break: LineBreak::Lf,
        },
        language: LanguageOptions {
            quotes: Quotes::PreferDouble,
            trailing_comma: true,
            format_comments: false,
            indent_block_sequence_in_map: true,
            brace_spacing: true,
            bracket_spacing: false,
            dash_spacing: DashSpacing::OneSpace,
            prefer_single_line: false,
            flow_sequence_prefer_single_line: None,
            flow_map_prefer_single_line: None,
            trim_trailing_whitespaces: true,
            trim_trailing_zero: false,
            ignore_comment_directive: "deno-fmt-ignore".into(),
        },
    };
    pretty_yaml::format_text(text, &options).map_err(|error| error.to_string())
}
