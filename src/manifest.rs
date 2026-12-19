//! Typed registry manifests. Invalid data fails to deserialize.

use std::{collections::BTreeMap, fs, ops::Deref, path::Path, sync::LazyLock};

use regress::Regex;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::{findings::Finding, js, std_semver};

/// The mod ID pattern, shared with the generated JSON schema.
pub const MOD_ID_PATTERN: &str = r"^(?=.*\S)[^/\\?#]+$";

static MOD_ID: LazyLock<Regex> = LazyLock::new(|| js::regex(MOD_ID_PATTERN, ""));
static COMMIT_SHA: LazyLock<Regex> = LazyLock::new(|| js::regex("^[a-f0-9]{40}$", ""));
// valibot's ISO_TIMESTAMP_REGEX.
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    js::regex(
        r"^\d{4}-(?:0[1-9]|1[0-2])-(?:[12]\d|0[1-9]|3[01])[T ](?:0\d|1\d|2[0-3])(?::[0-5]\d){2}(?:\.\d{1,9})?(?:Z| ?[+-](?:0\d|1\d|2[0-3])(?::?[0-5]\d)?)$",
        "u",
    )
});

/// Declares a string newtype that only deserializes when `$valid` accepts it.
macro_rules! checked_string {
    ($name:ident, |$value:ident| $valid:expr) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl TryFrom<String> for $name {
            type Error = &'static str;

            fn try_from($value: String) -> Result<Self, Self::Error> {
                let result: Result<(), &'static str> = $valid;
                result.map(|()| Self($value))
            }
        }

        impl Deref for $name {
            type Target = str;

            fn deref(&self) -> &str {
                &self.0
            }
        }
    };
}

fn check(valid: bool, message: &'static str) -> Result<(), &'static str> {
    if valid { Ok(()) } else { Err(message) }
}

checked_string!(ModId, |value| {
    check(!value.is_empty(), "Mod ID cannot be empty")?;
    check(
        js::is_match(&MOD_ID, &value),
        "Mod ID cannot be empty or contain /, \\, ?, or #",
    )?;
    check(
        !value.chars().any(char::is_control),
        "Mod ID cannot contain control characters",
    )
});
checked_string!(ShortDescription, |value| check(
    value.encode_utf16().count() <= 200,
    "Short description must be 200 characters or less"
));
checked_string!(Version, |value| check(
    std_semver::parse(&value).is_some(),
    "Invalid SemVer format. Use MAJOR.MINOR.PATCH (e.g., 1.0.0)"
));
checked_string!(VersionRange, |value| {
    check(!value.is_empty(), "Version constraint cannot be empty")?;
    check(
        std_semver::is_range(&value),
        "Invalid SemVer range format. Use npm-style constraints such as >=1.0.0 or ^1.0.0",
    )
});
checked_string!(WebUrl, |value| check(
    url::Url::parse(&value).is_ok(),
    "Invalid URL format"
));
checked_string!(IconUrl, |value| {
    check(url::Url::parse(&value).is_ok(), "Invalid URL format")?;
    check(value.starts_with("https://"), "Icon URL must use HTTPS")
});
checked_string!(CommitSha, |value| check(
    js::is_match(&COMMIT_SHA, &value),
    "Invalid SHA format"
));
checked_string!(Timestamp, |value| check(
    js::is_match(&TIMESTAMP, &value),
    "Invalid ISO 8601 timestamp format"
));
checked_string!(Reason, |value| check(
    !value.is_empty(),
    "Yanked reason cannot be empty"
));

/// Rejects `null` for optional fields, which must be omitted instead.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn default_license() -> String {
    "ALL-RIGHTS-RESERVED".into()
}

/// Falls back to the default license for any non-string value.
fn license<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(deserializer)? {
        Value::String(license) => license,
        _ => default_license(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum SchemaVersion {
    #[serde(rename = "1.0")]
    V1,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageType {
    #[default]
    Mod,
    Soundpack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceType {
    GithubArchive,
    GitlabArchive,
    DirectUrl,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    #[serde(rename = "type")]
    pub kind: SourceType,
    pub url: WebUrl,
    #[serde(default, deserialize_with = "present")]
    pub commit_sha: Option<CommitSha>,
    #[serde(default, deserialize_with = "present")]
    pub extract_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub version: Version,
    pub source: Source,
    #[serde(default, deserialize_with = "present")]
    pub released_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Yanked {
    pub reason: Reason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateType {
    Tag,
    Commit,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AutoUpdate {
    #[serde(rename = "type")]
    pub kind: UpdateType,
    #[serde(default, deserialize_with = "present")]
    pub update_url: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub branch: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub regex: Option<String>,
    /// Release asset URL template. The updater replaces `$version` with the selected version.
    #[serde(default, deserialize_with = "present")]
    pub url: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub icon_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestFields {
    pub schema_version: SchemaVersion,
    #[serde(default)]
    pub package_type: PackageType,
    pub id: ModId,
    pub display_name: String,
    pub short_description: ShortDescription,
    #[serde(default, deserialize_with = "present")]
    pub description: Option<String>,
    pub author: Vec<String>,
    #[serde(default = "default_license", deserialize_with = "license")]
    pub license: String,
    #[serde(default, deserialize_with = "present")]
    pub homepage: Option<WebUrl>,
    pub version: Version,
    #[serde(default)]
    pub previous_releases: Vec<Release>,
    #[serde(default, deserialize_with = "present")]
    pub yanked: Option<Yanked>,
    #[serde(default)]
    pub dependencies: BTreeMap<ModId, VersionRange>,
    #[serde(default)]
    pub conflicts: BTreeMap<ModId, VersionRange>,
    pub source: Source,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, deserialize_with = "present")]
    pub icon_url: Option<IconUrl>,
    #[serde(default, deserialize_with = "present")]
    pub modinfo_url: Option<WebUrl>,
    #[serde(default)]
    pub uses_lua: bool,
    #[serde(default, deserialize_with = "present")]
    pub lua_api_version: Option<i64>,
    #[serde(default, deserialize_with = "present")]
    pub autoupdate: Option<AutoUpdate>,
    #[serde(default, deserialize_with = "present")]
    pub parent: Option<ModId>,
    #[serde(default, deserialize_with = "present")]
    pub last_updated: Option<Timestamp>,
}

const RELEASE_HISTORY: &str =
    "previous_releases must not include the current version and must not contain duplicates";
const OWN_PARENT: &str = "Mod cannot be its own parent";
const DEPENDS_AND_CONFLICTS: &str = "Mod cannot both depend on and conflict with the same mod";

/// A manifest whose fields are also consistent with each other.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "ManifestFields")]
pub struct Manifest(ManifestFields);

impl TryFrom<ManifestFields> for Manifest {
    type Error = &'static str;

    fn try_from(fields: ManifestFields) -> Result<Self, Self::Error> {
        let mut versions: Vec<&str> = fields
            .previous_releases
            .iter()
            .map(|r| &*r.version)
            .collect();
        let total = versions.len();
        versions.sort_unstable();
        versions.dedup();
        check(
            versions.len() == total && !versions.contains(&&*fields.version),
            RELEASE_HISTORY,
        )?;
        check(
            fields
                .parent
                .as_ref()
                .is_none_or(|parent| parent.to_lowercase() != fields.id.to_lowercase()),
            OWN_PARENT,
        )?;
        let conflicts: Vec<String> = fields
            .conflicts
            .keys()
            .map(|id| id.to_lowercase())
            .collect();
        check(
            !fields
                .dependencies
                .keys()
                .any(|id| conflicts.contains(&id.to_lowercase())),
            DEPENDS_AND_CONFLICTS,
        )?;
        Ok(Self(fields))
    }
}

impl Deref for Manifest {
    type Target = ManifestFields;

    fn deref(&self) -> &ManifestFields {
        &self.0
    }
}

/// A manifest file that failed to parse as YAML or JSON.
#[derive(Debug)]
pub struct SyntaxError {
    pub message: String,
    pub line: Option<usize>,
}

/// Parses YAML or JSON (by extension) into JavaScript-like values.
pub fn parse_text(file: &str, text: &str) -> Result<Value, SyntaxError> {
    let value = if extension(file).eq_ignore_ascii_case(".json") {
        serde_json::from_str(text).map_err(|error| SyntaxError {
            message: error.to_string(),
            line: Some(error.line()),
        })?
    } else {
        parse_yaml(text)?
    };
    Ok(js::numbers(value))
}

/// Parses one YAML 1.2 document. As in `jsr:@std/yaml`, only `true` and `false` are booleans.
pub fn parse_yaml(text: &str) -> Result<Value, SyntaxError> {
    let options = serde_saphyr::options! {
        strict_booleans: true,
        legacy_octal_numbers: true,
        with_snippet: false,
    };
    serde_saphyr::from_str_with_options(text, options).map_err(|error| SyntaxError {
        message: error.to_string(),
        line: error.location().map(|location| location.line() as usize),
    })
}

/// `extname` from `@std/path`: the extension of the base name, if it does not start it.
pub fn extension(file: &str) -> &str {
    let name = basename(file);
    match name.rfind('.') {
        Some(index) if index > 0 => &name[index..],
        _ => "",
    }
}

pub fn basename(file: &str) -> &str {
    file.rsplit('/').next().unwrap_or(file)
}

/// Deserializes a manifest, reporting the first schema or consistency problem.
pub fn from_value(file: &str, value: &Value) -> Result<Manifest, Box<Finding>> {
    let error = match serde_path_to_error::deserialize::<_, Manifest>(value) {
        Ok(manifest) => return Ok(manifest),
        Err(error) => error,
    };
    let why = error.inner().to_string();
    let mut path: Vec<String> = error
        .path()
        .iter()
        .map(|segment| match segment {
            serde_path_to_error::Segment::Seq { index } => index.to_string(),
            serde_path_to_error::Segment::Map { key } => key.clone(),
            serde_path_to_error::Segment::Enum { variant } => variant.clone(),
            serde_path_to_error::Segment::Unknown => "?".into(),
        })
        .collect();
    if let Some(field) = why
        .strip_prefix("missing field `")
        .and_then(|rest| rest.strip_suffix('`'))
    {
        path.push(field.into());
    }
    let observed = path.iter().try_fold(value, |current, key| match current {
        Value::Array(items) => key.parse::<usize>().ok().and_then(|index| items.get(index)),
        Value::Object(map) => map.get(key),
        _ => None,
    });
    let semantic = path.is_empty();
    let mut finding = Finding {
        file: file.into(),
        field: if semantic {
            "<root>".into()
        } else {
            path.join(".")
        },
        observed: js::text(observed),
        fix: "Use the field type and example documented in manifests/README.md.".into(),
        code: if semantic {
            "manifest-semantic"
        } else {
            "manifest-schema"
        },
        why,
        ..Finding::default()
    };
    let (field, observed, fix) = match finding.why.as_str() {
        RELEASE_HISTORY => (
            "previous_releases",
            js::text(value.get("previous_releases")),
            "Remove duplicate history entries and do not repeat the current version in previous_releases.",
        ),
        OWN_PARENT => (
            "parent",
            js::text(value.get("parent")),
            "Remove parent or set it to a different mod ID.",
        ),
        DEPENDS_AND_CONFLICTS => (
            "dependencies/conflicts",
            json!({ "dependencies": value.get("dependencies"), "conflicts": value.get("conflicts") })
                .to_string(),
            "Remove the same mod ID from either dependencies or conflicts.",
        ),
        _ => return Err(Box::new(finding)),
    };
    finding.field = field.into();
    finding.observed = observed;
    finding.fix = fix.into();
    Err(Box::new(finding))
}

const RELEASE_ASSET_TEMPLATE: &str = "Add autoupdate.url: \"https://github.com/owner/repo/releases/download/$version/package.zip\" so future updates keep using the release asset.";

/// Findings that depend on the file name or on how the updater reads the manifest.
pub fn static_findings(file: &str, manifest: &Manifest) -> Vec<Finding> {
    let mut findings = Vec::new();
    let expected = format!("{}{}", &*manifest.id, extension(file).to_lowercase());
    if basename(file) != expected {
        findings.push(Finding {
            file: file.into(),
            field: "id".into(),
            observed: Value::from(&*manifest.id).to_string(),
            fix: format!(
                "Rename the file to manifests/{expected} (the exact basename must equal id)."
            ),
            why: "The generated index and autoupdater use filenames as stable manifest identities."
                .into(),
            code: "filename-id-mismatch",
            ..Finding::default()
        });
    }
    let Some(update) = &manifest.autoupdate else {
        return findings;
    };
    if update.kind == UpdateType::Commit
        && let Some(branch) = update
            .branch
            .as_deref()
            .filter(|branch| js::trim(branch).is_empty())
    {
        findings.push(Finding {
            file: file.into(),
            field: "autoupdate.branch".into(),
            observed: Value::from(branch).to_string(),
            fix: "Set branch to a non-empty branch name, or omit it to use main.".into(),
            why: "Commit autoupdates resolve the latest commit from this branch.".into(),
            code: "commit-branch",
            ..Finding::default()
        });
    }
    if update.kind != UpdateType::Tag {
        return findings;
    }
    if let Some(regex) = update
        .regex
        .as_deref()
        .filter(|regex| Regex::new(regex).is_err())
    {
        findings.push(Finding {
            file: file.into(),
            field: "autoupdate.regex".into(),
            observed: Value::from(regex).to_string(),
            fix: r"Use a valid JavaScript regular expression, for example ^v?[0-9]+\.[0-9]+\.[0-9]+$.".into(),
            why: "The updater constructs a JavaScript RegExp before filtering GitHub tags.".into(),
            code: "tag-regex",
            ..Finding::default()
        });
    }
    if manifest.source.url.contains("/releases/download/") && update.url.is_none() {
        findings.push(Finding {
            file: file.into(),
            field: "autoupdate.url".into(),
            observed: "\"<missing>\"".into(),
            fix: RELEASE_ASSET_TEMPLATE.into(),
            why: "Without this setting, the updater silently changes future downloads to GitHub tag archives instead of the release asset.".into(),
            code: "missing-release-asset-template",
            ..Finding::default()
        });
    }
    findings
}

/// The parsed manifest and every finding about it. `manifest` is `None` for an invalid manifest.
#[derive(Debug, Default)]
pub struct Loaded {
    pub findings: Vec<Finding>,
    pub manifest: Option<Manifest>,
}

pub fn load(file: &str, text: &str) -> Loaded {
    let result = parse_text(file, text)
        .map_err(|error| Box::new(parse_error(file, error)))
        .and_then(|value| from_value(file, &value));
    match result {
        Ok(manifest) => Loaded {
            findings: static_findings(file, &manifest),
            manifest: Some(manifest),
        },
        Err(finding) => Loaded {
            findings: vec![*finding],
            manifest: None,
        },
    }
}

pub fn parse_error(file: &str, error: SyntaxError) -> Finding {
    Finding {
        file: file.into(),
        field: "<root>".into(),
        observed: "\"<unparseable>\"".into(),
        fix: "Correct the YAML/JSON syntax.".into(),
        why: error.message,
        code: "parse-error",
        line: error.line,
        ..Finding::default()
    }
}

fn canonical_schema() -> Value {
    let source = json!({
        "type": "object",
        "properties": {
            "type": { "enum": ["github_archive", "gitlab_archive", "direct_url"] },
            "url": { "type": "string", "format": "uri" },
            "commit_sha": { "type": "string", "pattern": "^[a-f0-9]{40}$" },
            "extract_path": { "type": "string" },
        },
        "required": ["type", "url"],
    });
    let mod_id = json!({ "type": "string", "minLength": 1, "pattern": MOD_ID_PATTERN });
    let dependencies = json!({
        "type": "object",
        "additionalProperties": { "type": "string", "minLength": 1 },
    });
    json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "type": "object",
        "properties": {
            "schema_version": { "const": "1.0" },
            "package_type": { "enum": ["mod", "soundpack"] },
            "id": mod_id,
            "display_name": { "type": "string" },
            "short_description": { "type": "string", "maxLength": 200 },
            "description": { "type": "string" },
            "author": { "type": "array", "items": { "type": "string" } },
            "license": { "type": "string" },
            "homepage": { "type": "string", "format": "uri" },
            "version": { "type": "string" },
            "previous_releases": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "version": { "type": "string" },
                        "source": source,
                        "released_at": { "type": "string", "format": "date-time" },
                    },
                    "required": ["version", "source"],
                },
            },
            "yanked": {
                "type": "object",
                "properties": { "reason": { "type": "string", "minLength": 1 } },
                "required": ["reason"],
            },
            "dependencies": dependencies,
            "conflicts": dependencies,
            "source": source,
            "categories": { "type": "array", "items": { "type": "string" } },
            "tags": { "type": "array", "items": { "type": "string" } },
            "icon_url": { "type": "string" },
            "modinfo_url": { "type": "string", "format": "uri" },
            "uses_lua": { "type": "boolean" },
            "lua_api_version": { "type": "integer" },
            "autoupdate": {
                "type": "object",
                "properties": {
                    "type": { "enum": ["tag", "commit"] },
                    "update_url": { "type": "string" },
                    "branch": { "type": "string" },
                    "regex": { "type": "string" },
                },
                "required": ["type"],
            },
            "parent": mod_id,
            "last_updated": { "type": "string", "format": "date-time" },
        },
        "required": [
            "schema_version", "id", "display_name", "short_description", "author", "license",
            "version", "source",
        ],
    })
}

/// Checks that `generated/mod_manifest.schema.json` describes the same structure as [`Manifest`].
pub fn check_generated_schema(root: &Path) -> Vec<Finding> {
    let parsed = fs::read_to_string(root.join("generated/mod_manifest.schema.json"))
        .map_err(|error| error.to_string())
        .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|error| error.to_string()));
    let (observed, why, code) = match parsed {
        Ok(schema) if schema == canonical_schema() => return Vec::new(),
        Err(why) => ("<unparseable>", why, "generated-schema-parse-error"),
        Ok(_) => (
            "<schema differs from canonical validator>",
            "The checked-in generated schema and the validator must describe the same manifest structure.".into(),
            "generated-schema-drift",
        ),
    };
    vec![Finding {
        file: "generated/mod_manifest.schema.json".into(),
        field: "<root>".into(),
        observed: Value::from(observed).to_string(),
        fix: "Regenerate generated/mod_manifest.schema.json from the canonical manifest schema and commit the result.".into(),
        why,
        code,
        ..Finding::default()
    }]
}
