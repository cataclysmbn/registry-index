//! URL checks and GitHub updater simulation over an allowlisted set of HTTPS hosts.

use std::{
    collections::HashMap,
    io::Read,
    sync::{Arc, LazyLock, Mutex, OnceLock},
    time::{Duration, Instant},
};

use chrono::{Datelike, NaiveDate};
use regress::Regex;
use serde_json::Value;
use url::Url;

use crate::{
    findings::{Finding, Severity},
    js,
    manifest::{AutoUpdate, Manifest, PackageType, SourceType, UpdateType, basename},
    std_semver,
};

/// Hosts that network checks may contact, redirects included. `--network-hosts` prints them.
pub const NETWORK_HOSTS: [&str; 7] = [
    "github.com",
    "api.github.com",
    "raw.githubusercontent.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "gitlab.com",
];
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: usize = 5;

pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    /// Time left for the response headers and body together.
    pub timeout: Duration,
}

pub struct Response {
    pub status: u16,
    pub status_text: String,
    /// Header names are lowercase.
    pub headers: Vec<(String, String)>,
    pub body: Box<dyn Read + Send>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Sends one request without following redirects.
pub trait Fetch: Send + Sync {
    fn fetch(&self, request: &Request) -> Result<Response, String>;
}

impl<F: Fn(&Request) -> Result<Response, String> + Send + Sync> Fetch for F {
    fn fetch(&self, request: &Request) -> Result<Response, String> {
        self(request)
    }
}

/// HTTP over `ureq` with automatic redirects turned off.
pub struct HttpFetch(ureq::Agent);

impl Default for HttpFetch {
    fn default() -> Self {
        let config = ureq::Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        Self(config.into())
    }
}

impl Fetch for HttpFetch {
    fn fetch(&self, request: &Request) -> Result<Response, String> {
        let builder = if request.method == "HEAD" {
            self.0.head(request.url)
        } else {
            self.0.get(request.url)
        };
        let builder = request
            .headers
            .iter()
            .fold(builder, |builder, (name, value)| {
                builder.header(*name, *value)
            });
        let response = builder
            .config()
            .timeout_global(Some(request.timeout))
            .build()
            .call()
            .map_err(|error| error.to_string())?;
        Ok(Response {
            status: response.status().as_u16(),
            status_text: response
                .status()
                .canonical_reason()
                .unwrap_or_default()
                .into(),
            headers: response
                .headers()
                .iter()
                .map(|(name, value)| {
                    (
                        name.as_str().into(),
                        value.to_str().unwrap_or_default().into(),
                    )
                })
                .collect(),
            body: Box::new(response.into_body().into_reader()),
        })
    }
}

/// Why a check failed. Transient failures become warnings.
#[derive(Debug, Clone)]
struct Failure {
    message: String,
    transient: bool,
}

impl Failure {
    fn policy(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            transient: false,
        }
    }

    fn severity(&self) -> Severity {
        self.pick(Severity::Warning, Severity::Error)
    }

    fn pick<T>(&self, transient: T, permanent: T) -> T {
        if self.transient { transient } else { permanent }
    }
}

type Cache<T> = Mutex<HashMap<String, Arc<OnceLock<T>>>>;

/// Runs network checks with caches shared by every manifest of one run.
pub struct Checker {
    fetch: Box<dyn Fetch>,
    timeout: Duration,
    urls: Cache<Result<(), Failure>>,
    api: Cache<Result<Value, Failure>>,
}

struct Call<'a> {
    method: &'a str,
    url: &'a str,
    headers: &'a [(&'a str, &'a str)],
}

#[derive(Clone, Copy)]
struct Repository<'a> {
    owner: &'a str,
    repo: &'a str,
}

static GITHUB_URL: LazyLock<Regex> = LazyLock::new(|| {
    js::regex(
        r"^https?:\/\/github\.com\/([^/]+)\/([^/]+?)(?:\.git)?(?:\/|$)",
        "i",
    )
});
static GITHUB_SHORTHAND: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^([^/]+)\/([^/]+)$", ""));
static SOURCE_REPOSITORY: LazyLock<Regex> =
    LazyLock::new(|| js::regex(r"github\.com\/([^/]+)\/([^/]+)", ""));
static ARCHIVE_REF: LazyLock<Regex> =
    LazyLock::new(|| js::regex(r"\/archive\/(?:refs\/(?:heads|tags)\/)?(.+)\.zip$", ""));
static SHA: LazyLock<Regex> = LazyLock::new(|| js::regex("^[a-f0-9]{40}$", ""));
static UPDATER_TAG: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^([^+-]+)([-+].*)?$", ""));
static MOD_ID_SEPARATORS: LazyLock<Regex> = LazyLock::new(|| js::regex(r"[^\p{L}\p{N}]+", "u"));

/// Owner and repository of a GitHub URL or `owner/repo`, parsed like the updater does.
pub fn github_repository(value: &str) -> Option<(String, String)> {
    [&*GITHUB_URL, &*GITHUB_SHORTHAND]
        .iter()
        .find_map(|pattern| {
            let found = pattern.find(value)?;
            let group = |index| found.group(index).map(|range| &value[range]);
            let repo = group(2)?;
            Some((
                group(1)?.into(),
                repo.strip_suffix(".git").unwrap_or(repo).into(),
            ))
        })
}

/// The updater's tag normalization: optional `v`, exactly three numeric parts, then SemVer.
pub fn updater_semver(raw: &str) -> Option<String> {
    let stripped = raw.strip_prefix(['v', 'V']).unwrap_or(raw);
    let found = UPDATER_TAG.find(stripped)?;
    let parts: Vec<&str> = stripped[found.group(1)?].split('.').collect();
    if parts.len() != 3
        || !parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let core: Vec<&str> = parts
        .iter()
        .map(|part| match part.trim_start_matches('0') {
            "" => "0",
            trimmed if part.len() > 1 => trimmed,
            _ => part,
        })
        .collect();
    let suffix = found.group(2).map_or("", |range| &stripped[range]);
    let normalized = format!("{}{suffix}", core.join("."));
    std_semver::parse(&normalized).map(|_| normalized)
}

/// The CalVer version the updater assigns to a commit.
pub fn commit_version(sha: &str, date: NaiveDate) -> String {
    format!(
        "{}.{}.{}-{}",
        date.year(),
        date.month(),
        date.day(),
        &sha[..7.min(sha.len())]
    )
}

fn mod_id_key(value: &str) -> String {
    let key = js::split(&MOD_ID_SEPARATORS, &value.to_lowercase()).join("_");
    let key = key.strip_prefix('_').unwrap_or(&key);
    key.strip_suffix('_').unwrap_or(key).into()
}

/// `repositoryUrl` of the updater: `update_url`, then `homepage`, then a GitHub `source.url`.
fn repository_url(manifest: &Manifest) -> Option<String> {
    let update = manifest.autoupdate.as_ref();
    if let Some(url) = update.and_then(|update| update.update_url.clone()) {
        return Some(url);
    }
    if let Some(homepage) = &manifest.homepage {
        return Some(homepage.to_string());
    }
    let source = &*manifest.source.url;
    if !source.contains("github.com") {
        return None;
    }
    let found = SOURCE_REPOSITORY.find(source)?;
    let repo = &source[found.group(2)?];
    Some(format!(
        "https://github.com/{}/{}",
        &source[found.group(1)?],
        repo.strip_suffix(".git").unwrap_or(repo)
    ))
}

/// The manifest under check and the file it came from.
#[derive(Clone, Copy)]
struct Subject<'a> {
    file: &'a str,
    manifest: &'a Manifest,
}

impl Subject<'_> {
    fn finding(&self, field: &str, observed: &str) -> Finding {
        Finding {
            file: self.file.into(),
            field: field.into(),
            observed: Value::from(observed).to_string(),
            ..Finding::default()
        }
    }
}

/// The version the updater would select and the repository it comes from.
struct Target<'a> {
    repository: Repository<'a>,
    version: &'a str,
}

fn http_result(response: &Response) -> Result<(), Failure> {
    if response.ok() {
        return Ok(());
    }
    let transient = transient_status(response.status);
    Err(Failure {
        message: format!(
            "HTTP {} {}{}",
            response.status,
            response.status_text,
            if transient {
                "; transient failure, retry later"
            } else {
                ""
            }
        ),
        transient,
    })
}

fn transient_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429) || status >= 500
}

fn network_url(destination: &str) -> Result<Url, Failure> {
    let url = Url::parse(destination)
        .map_err(|_| Failure::policy(format!("Invalid URL: Received \"{destination}\"")))?;
    let trusted = url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url
            .host_str()
            .is_some_and(|host| NETWORK_HOSTS.contains(&host));
    if trusted {
        Ok(url)
    } else {
        Err(Failure::policy(format!(
            "Network checks require HTTPS without credentials or custom ports on: {}. Other hosts require maintainer review.",
            NETWORK_HOSTS.join(", ")
        )))
    }
}

fn cached<T: Clone>(cache: &Cache<T>, key: &str, compute: impl FnOnce() -> T) -> T {
    let cell = cache
        .lock()
        .expect("cache lock")
        .entry(key.into())
        .or_default()
        .clone();
    cell.get_or_init(compute).clone()
}

impl Checker {
    pub fn new(fetch: Box<dyn Fetch>, timeout: Duration) -> Self {
        Self {
            fetch,
            timeout,
            urls: Mutex::default(),
            api: Mutex::default(),
        }
    }

    /// Sends a request, following at most five redirects within the allowed hosts.
    fn request<T>(&self, call: Call, consume: impl FnOnce(Response) -> T) -> Result<T, Failure> {
        let deadline = Instant::now() + self.timeout;
        let mut destination = call.url.to_string();
        for redirects in 0.. {
            if redirects > MAX_REDIRECTS {
                return Err(Failure::policy("Too many HTTP redirects."));
            }
            let parsed = network_url(&destination)?;
            let timeout = deadline.saturating_duration_since(Instant::now());
            if timeout.is_zero() {
                return Err(Failure {
                    message: format!("request timed out after {}ms", self.timeout.as_millis()),
                    transient: true,
                });
            }
            let response = self
                .fetch
                .fetch(&Request {
                    method: call.method,
                    url: parsed.as_str(),
                    headers: call.headers,
                    timeout,
                })
                .map_err(|message| Failure {
                    message,
                    transient: true,
                })?;
            let location = match response.status {
                301 | 302 | 303 | 307 | 308 => response.header("location"),
                _ => None,
            };
            let Some(location) = location else {
                return Ok(consume(response));
            };
            destination = parsed
                .join(location)
                .map_err(|_| Failure::policy("Invalid redirect URL."))?
                .to_string();
        }
        unreachable!("the redirect loop returns")
    }

    fn check_url(&self, url: &str) -> Result<(), Failure> {
        cached(&self.urls, url, || {
            let parsed = Url::parse(url).map_err(|_| Failure::policy("Invalid URL"))?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(Failure::policy(format!(
                    "Unsupported URL protocol {}:",
                    parsed.scheme()
                )));
            }
            let head = Call {
                method: "HEAD",
                url,
                headers: &[],
            };
            let (retry, result) = self.request(head, |response| {
                (matches!(response.status, 405 | 501), http_result(&response))
            })?;
            if !retry {
                return result;
            }
            let get = Call {
                method: "GET",
                url,
                headers: &[("Range", "bytes=0-0")],
            };
            self.request(get, |response| http_result(&response))?
        })
    }

    fn github_api(&self, url: &str) -> Result<Value, Failure> {
        cached(&self.api, url, || {
            let headers = [
                ("Accept", "application/vnd.github+json"),
                ("User-Agent", "registry-index-manifest-validator"),
            ];
            self.request(
                Call {
                    method: "GET",
                    url,
                    headers: &headers,
                },
                |mut response| {
                    if !response.ok() {
                        let rate_limited = response.status == 429
                            || (response.status == 403
                                && (response.header("x-ratelimit-remaining") == Some("0")
                                    || response.header("retry-after").is_some()));
                        let transient = rate_limited || transient_status(response.status);
                        return Err(Failure {
                            message: format!(
                                "GitHub API returned HTTP {} {}{}",
                                response.status,
                                response.status_text,
                                if transient {
                                    "; transient service/rate-limit failure, retry later"
                                } else {
                                    ""
                                }
                            ),
                            transient,
                        });
                    }
                    let mut text = String::new();
                    let options = jsonc_parser::ParseOptions {
                        allow_comments: true,
                        allow_trailing_commas: true,
                        allow_loose_object_property_names: false,
                        allow_missing_commas: false,
                        allow_single_quoted_strings: false,
                        allow_hexadecimal_numbers: false,
                        allow_unary_plus_numbers: false,
                        allow_bare_decimal_point_numbers: false,
                        allow_non_finite_numbers: false,
                        allow_extended_string_escapes: false,
                    };
                    response
                        .body
                        .read_to_string(&mut text)
                        .ok()
                        .filter(|_| !text.trim().is_empty())
                        .and_then(|_| {
                            jsonc_parser::parse_to_serde_value::<Value>(&text, &options).ok()
                        })
                        .map(js::numbers)
                        .ok_or(Failure {
                            message: "GitHub API returned invalid JSON".into(),
                            transient: true,
                        })
                },
            )?
        })
    }

    /// Checks the URLs a manifest installs from and simulates its next autoupdate.
    pub fn check(&self, file: &str, manifest: &Manifest) -> Vec<Finding> {
        let subject = Subject { file, manifest };
        let mut findings = Vec::new();
        let source = Some(("source.url", &*manifest.source.url));
        let modinfo = manifest
            .modinfo_url
            .as_deref()
            .map(|url| ("modinfo_url", url));
        for (field, url) in source.into_iter().chain(modinfo) {
            if let Err(failure) = self.check_url(url) {
                findings.push(Finding {
                    fix: failure.pick(
                        "Retry the network check later; no manifest change is required unless the failure persists.",
                        "Replace it with a reachable HTTPS URL and verify it locally with cargo check-urls.",
                    ).into(),
                    why: format!("Installers need this resource; the network check observed {}.", failure.message),
                    code: failure.pick("url-check-transient", "url-unreachable"),
                    severity: failure.severity(),
                    ..subject.finding(field, url)
                });
            }
        }
        findings.extend(self.check_modinfo(subject));
        if let Some(update) = &manifest.autoupdate {
            findings.extend(self.check_update(subject, update));
        }
        findings
    }

    fn check_update(&self, subject: Subject, update: &AutoUpdate) -> Vec<Finding> {
        let repository_url = repository_url(subject.manifest);
        let Some((owner, repo)) = repository_url.as_deref().and_then(github_repository) else {
            return vec![Finding {
                fix: "Set update_url to a GitHub repository URL, or set homepage/source.url to one.".into(),
                why: "The updater selects update_url, then homepage, then source.url to locate GitHub tags or commits.".into(),
                code: "repository-not-github",
                ..subject.finding("autoupdate.update_url", repository_url.as_deref().unwrap_or("<missing>"))
            }];
        };
        let repository = Repository {
            owner: &owner,
            repo: &repo,
        };
        let base = format!(
            "https://api.github.com/repos/{}/{}",
            js::encode_uri_component(&owner),
            js::encode_uri_component(&repo)
        );
        if update.kind == UpdateType::Commit {
            let branch = update
                .branch
                .as_deref()
                .filter(|branch| !branch.is_empty())
                .unwrap_or("main");
            let commit = match self.github_api(&format!(
                "{base}/commits/{}",
                js::encode_uri_component(branch)
            )) {
                Ok(commit) => commit,
                Err(failure) => {
                    return vec![Finding {
                        fix: failure
                            .pick(
                                "Retry the GitHub API check later.",
                                "Set branch to an existing branch and retry.",
                            )
                            .into(),
                        code: failure
                            .pick("commit-branch-check-transient", "commit-branch-unreachable"),
                        severity: failure.severity(),
                        why: failure.message,
                        ..subject.finding("autoupdate.branch", branch)
                    }];
                }
            };
            let Some(sha) = commit
                .get("sha")
                .and_then(Value::as_str)
                .filter(|sha| js::is_match(&SHA, sha))
            else {
                return vec![Finding {
                    fix: "Check that the GitHub commit API returns a valid SHA.".into(),
                    why: "The updater needs the latest commit SHA to construct the version.".into(),
                    code: "commit-response-invalid",
                    ..subject.finding("autoupdate.branch", branch)
                }];
            };
            let version = commit_version(sha, chrono::Local::now().date_naive());
            return self
                .check_generated_url(
                    subject,
                    Target {
                        repository,
                        version: &version,
                    },
                )
                .into_iter()
                .collect();
        }
        let tags = match self.github_api(&format!("{base}/tags?per_page=100")) {
            Ok(tags) => tags,
            Err(failure) => {
                return vec![Finding {
                    fix: failure
                        .pick(
                            "Retry the GitHub API check later; fork pull requests intentionally do not receive a token.",
                            "Set update_url/homepage/source.url to a reachable GitHub repository.",
                        )
                        .into(),
                    code: failure.pick("github-tags-check-transient", "github-tags-unreachable"),
                    severity: failure.severity(),
                    why: failure.message,
                    ..subject.finding("autoupdate", repository_url.as_deref().unwrap_or_default())
                }];
            }
        };
        let tags: Vec<&str> = tags
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tag| tag.get("name")?.as_str())
            .filter(|name| !name.is_empty())
            .collect();
        if tags.is_empty() {
            return vec![Finding {
                fix: "Publish at least one GitHub tag with exactly three numeric SemVer components, such as v1.2.3.".into(),
                why: "The updater reads the first 100 GitHub tags and has no version candidate when the repository has no tags.".into(),
                code: "no-tags",
                ..subject.finding("autoupdate.type", "tag")
            }];
        }
        let filtered: Vec<&str> = match update.regex.as_deref().map(Regex::new) {
            None => tags,
            Some(Err(_)) => return Vec::new(),
            Some(Ok(regex)) => tags
                .into_iter()
                .filter(|tag| regex.find(tag).is_some())
                .collect(),
        };
        if filtered.is_empty() {
            return vec![Finding {
                fix: r"Adjust or remove the regex so it matches at least one fetched GitHub tag, such as ^v?[0-9]+\.[0-9]+\.[0-9]+$.".into(),
                why: "The updater applies the regex before SemVer conversion; filtering everything prevents updates.".into(),
                code: "regex-filtered-all",
                ..subject.finding("autoupdate.regex", update.regex.as_deref().unwrap_or_default())
            }];
        }
        let mut candidates: Vec<(&str, semver::Version)> = filtered
            .iter()
            .filter_map(|tag| Some((*tag, std_semver::parse(&updater_semver(tag)?)?)))
            .collect();
        candidates.sort_by(|(_, left), (_, right)| right.cmp_precedence(left));
        let Some((version, _)) = candidates.first() else {
            return vec![Finding {
                observed: Value::from(filtered).to_string(),
                fix: "Use a repository tag such as v1.2.3; a label like Release is not updater-compatible.".into(),
                why: "The real updater accepts an optional v/V and exactly three numeric components, then applies SemVer parsing.".into(),
                code: "no-compatible-semver-tag",
                ..subject.finding("autoupdate", "")
            }];
        };
        self.check_generated_url(
            subject,
            Target {
                repository,
                version,
            },
        )
        .into_iter()
        .collect()
    }

    /// Checks the source URL the updater would write for the target version.
    fn check_generated_url(&self, subject: Subject, target: Target) -> Option<Finding> {
        let update = subject.manifest.autoupdate.as_ref()?;
        let version = target.version;
        let url = match (&update.url, update.kind) {
            (Some(template), _) => template.replace("$version", version),
            (None, UpdateType::Tag) => format!(
                "https://github.com/{}/{}/archive/refs/tags/{version}.zip",
                target.repository.owner, target.repository.repo
            ),
            (None, UpdateType::Commit) => return None,
        };
        let failure = self.check_url(&url).err()?;
        Some(Finding {
            fix: failure.pick(
                "Retry the network check later; no manifest change is required unless the failure persists.",
                "Set a reachable autoupdate URL (fixed or $version template), then rerun cargo check-urls.",
            ).into(),
            why: format!(
                "The updater selected {version} and generated this URL; the network check observed {}.",
                failure.message
            ),
            code: failure.pick("generated-url-check-transient", "generated-url-unreachable"),
            severity: failure.severity(),
            ..subject.finding("future source.url", &url)
        })
    }

    /// `modinfo_url`, or every modinfo.json in the pinned GitHub archive.
    fn modinfo_urls(&self, subject: Subject) -> Result<Vec<String>, Vec<Finding>> {
        let source = &subject.manifest.source;
        if let Some(url) = &subject.manifest.modinfo_url {
            return Ok(vec![url.to_string()]);
        }
        let repository = (source.kind == SourceType::GithubArchive)
            .then(|| github_repository(&source.url))
            .flatten();
        let reference = source
            .commit_sha
            .as_deref()
            .map(str::to_string)
            .or_else(|| {
                let found = ARCHIVE_REF.find(&source.url)?;
                Some(source.url[found.group(1)?].to_string())
            });
        let (Some((owner, repo)), Some(reference)) = (repository, reference) else {
            return Err(Vec::new());
        };
        let base = format!(
            "{}/{}",
            js::encode_uri_component(&owner),
            js::encode_uri_component(&repo)
        );
        let reference = js::encode_uri_component(&reference);
        let tree = self
            .github_api(&format!(
                "https://api.github.com/repos/{base}/git/trees/{reference}?recursive=1"
            ))
            .map_err(|failure| {
                vec![modinfo_failure(
                    subject.finding("source.url", &source.url),
                    failure,
                )]
            })?;
        Ok(tree
            .get("tree")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.get("path")?.as_str())
            .filter(|path| basename(path).to_lowercase() == "modinfo.json")
            .map(|path| {
                let path: Vec<String> = path.split('/').map(js::encode_uri_component).collect();
                format!(
                    "https://raw.githubusercontent.com/{base}/{reference}/{}",
                    path.join("/")
                )
            })
            .collect())
    }

    /// Compares the manifest id and authors with the mod's MOD_INFO.
    fn check_modinfo(&self, subject: Subject) -> Vec<Finding> {
        let manifest = subject.manifest;
        if manifest.package_type == PackageType::Soundpack {
            return Vec::new();
        }
        let urls = match self.modinfo_urls(subject) {
            Ok(urls) => urls,
            Err(findings) => return findings,
        };
        if urls.is_empty() {
            return vec![Finding {
                fix: "Point source at an archive containing modinfo.json, or set modinfo_url.".into(),
                why: "The game loads mods by their MOD_INFO; an archive without modinfo.json installs nothing.".into(),
                code: "modinfo-missing",
                ..subject.finding("source.url", &manifest.source.url)
            }];
        }
        let mut infos = Vec::new();
        for url in &urls {
            let entries = match self.github_api(url) {
                Ok(Value::Array(entries)) => entries,
                Ok(value) => vec![value],
                Err(failure) => {
                    return vec![modinfo_failure(
                        subject.finding("modinfo_url", url),
                        failure,
                    )];
                }
            };
            infos.extend(entries.into_iter().filter(|entry| {
                entry
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind.to_lowercase() == "mod_info")
            }));
        }
        let mod_id = |entry: &Value| {
            entry
                .get("id")
                .filter(|id| !id.is_null())
                .or_else(|| entry.get("ident"))
                .cloned()
        };
        let id = mod_id_key(&manifest.id);
        let matching = infos.iter().find(|entry| {
            mod_id(entry).and_then(|id| id.as_str().map(mod_id_key)) == Some(id.clone())
        });
        if let Some(info) = matching {
            return author_findings(subject, std::slice::from_ref(info));
        }
        let ids: Vec<String> = infos
            .iter()
            .map(|entry| mod_id(entry).map_or_else(String::new, |id| js::string(&id)))
            .collect();
        let ids = ids.join(", ");
        let mut findings = vec![Finding {
            fix: format!(
                "Use the MOD_INFO id: {}.",
                if ids.is_empty() { "<none>" } else { &ids }
            ),
            why: "Dependencies and installs resolve the registry id against the mod's MOD_INFO id."
                .into(),
            code: "modinfo-id-mismatch",
            ..subject.finding("id", &manifest.id)
        }];
        findings.extend(author_findings(subject, &infos));
        findings
    }
}

fn modinfo_failure(base: Finding, failure: Failure) -> Finding {
    Finding {
        fix: failure
            .pick(
                "Retry the network check later.",
                "Set modinfo_url to the mod's modinfo.json at the pinned commit.",
            )
            .into(),
        why: format!(
            "The validator compares the manifest with the mod's MOD_INFO; fetching it observed {}.",
            failure.message
        ),
        code: failure.pick("modinfo-check-transient", "modinfo-unreachable"),
        severity: failure.severity(),
        ..base
    }
}

fn author_findings(subject: Subject, infos: &[Value]) -> Vec<Finding> {
    let authors = &subject.manifest.author;
    let names: Vec<&str> = infos
        .iter()
        .flat_map(|entry| [entry.get("authors"), entry.get("maintainers")])
        .flatten()
        .flat_map(|names| match names {
            Value::Array(names) => names.iter().collect(),
            name => vec![name],
        })
        .filter_map(Value::as_str)
        .filter(|name| !name.is_empty())
        .collect();
    let matches = authors.iter().any(|author| {
        let author = js::trim(author).to_lowercase();
        !author.is_empty()
            && names.iter().any(|name| {
                let name = name.to_lowercase();
                name.contains(&author) || author.contains(&name)
            })
    });
    if names.is_empty() || matches {
        return Vec::new();
    }
    vec![Finding {
        observed: Value::from(authors.clone()).to_string(),
        fix: format!("Use the MOD_INFO authors: {}.", names.join(", ")),
        why: "The registry must credit the people named in the mod's MOD_INFO.".into(),
        code: "modinfo-author-mismatch",
        ..subject.finding("author", "")
    }]
}
