//! Update checks and in-app updates. Nothing here runs on the GUI or stream
//! threads: checks and downloads use one worker thread.
//!
//! The website's `latest.json` names the newest Windows release and iPad
//! build. The PC reads only the Windows entry, which may be newer than the
//! iPad's while its TestFlight build awaits Apple. Before
//! installing, the installer's SHA-256 must match both that manifest and the
//! GitHub release body, which are published by different steps.
//!
//! A Beta build (`x.y.z-beta.…`) also reads the nightly's fixed `beta`
//! GitHub release (scripts/nightly.py) and is offered the newer of that Beta
//! and the stable release. Stable builds never see a Beta. A Beta needs a
//! manifest signed with a pinned Ed25519 key that GitHub does not hold
//! (scripts/sign_beta_manifest.py): the release body and the installer's
//! digest are both written by whoever can publish releases.
mod check;
pub use check::CheckProblem;

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eternal_updater::{quote_arg, UpdateResult, WindowWords};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::handoff::{Gate, Handoff};
use crate::i18n::{tr, Lang};
use crate::remote_config::Rollout;
use crate::whats_new::Kind;

/// Where people can always get the installer by hand.
pub const WEBSITE_DOWNLOAD: &str = "https://eternalmonitor.dev/download.html";
/// The same page, at the Beta.
pub const WEBSITE_BETA: &str = "https://eternalmonitor.dev/download.html?channel=beta";
pub use eternal_updater::SETUP_FLAGS;
const INSTALLER_NAME: &str = "EternalMonitor-Setup.exe";
/// The nightly's fixed release and its installer (scripts/nightly.py).
const BETA_TAG: &str = "beta";
const BETA_INSTALLER_NAME: &str = "EternalMonitor-Setup-beta.exe";
/// The Beta's signed manifest and its raw Ed25519 signature, assets of the
/// same release.
const BETA_MANIFEST_NAME: &str = "beta-manifest.txt";
const BETA_SIGNATURE_NAME: &str = "beta-manifest.sig";
const MAX_MANIFEST_BYTES: u64 = 4 * 1024;
/// The Ed25519 public key Beta manifests are signed with, raw.
const BETA_PUBLIC_KEY: [u8; 32] = [
    0x82, 0xc2, 0xaf, 0x21, 0xc6, 0x85, 0xd2, 0xc0, 0x42, 0xc5, 0x1f, 0x72, 0xa3, 0x4c, 0x78, 0xbd,
    0xb5, 0xd0, 0x04, 0xba, 0xd8, 0x9e, 0x75, 0xa8, 0x30, 0x6a, 0x43, 0x22, 0x4d, 0x16, 0xec, 0x5a,
];
const CHECK_INTERVAL: u64 = 24 * 60 * 60;
/// A relaunch checks again only when the last check is this old, so a crash
/// loop or repeated restarts cannot hammer the website.
const STARTUP_INTERVAL: u64 = 60 * 60;
/// The settings in the manifest are read again before the cable takes an iPad
/// when the last reading is this old.
const SETTINGS_INTERVAL: u64 = 6 * 60 * 60;
/// A saved release older than this is checked again at launch before it is
/// offered, so a release taken back in latest.json stops being offered soon.
const RECHECK_OFFER: u64 = 5 * 60;
/// How long the failure message waits for its check, the website's
/// latest.json included.
pub const FAILURE_CHECK: Duration = Duration::from_secs(3);
const DAY: u64 = 24 * 60 * 60;
/// How long the offer stays away after its first and its second Later. After
/// the third there is only a small "Update" at the top of the window.
const LATERS: [u64; 2] = [7 * DAY, 30 * DAY];
/// The stream must stay off this long before a waiting update starts, so a
/// quick reconnect does not close the app under the user.
const STREAM_IDLE: Duration = Duration::from_secs(3);
const MAX_JSON_BYTES: u64 = 256 * 1024;
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
/// No version, device or installation identifiers: a GET needs none.
const USER_AGENT: &str = "EternalMonitor";

// ── Endpoints ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct Endpoints {
    pub manifest: String,
    /// `v{version}` is appended to read that release.
    pub release_api: String,
    /// The installer URL must be exactly `{prefix}v{version}/EternalMonitor-Setup.exe`.
    pub installer_prefix: String,
    /// Hosts the download may start at or be redirected to.
    pub download_hosts: Vec<String>,
    pub https_only: bool,
    /// The Ed25519 public key a Beta manifest must be signed with.
    pub beta_key: [u8; 32],
}

impl Endpoints {
    pub fn production() -> Self {
        Self {
            manifest: "https://eternalmonitor.dev/latest.json".into(),
            release_api:
                "https://api.github.com/repos/sidebandstudio/EternalMonitor/releases/tags/".into(),
            installer_prefix: "https://github.com/sidebandstudio/EternalMonitor/releases/download/"
                .into(),
            download_hosts: vec![
                "github.com".into(),
                "objects.githubusercontent.com".into(),
                "release-assets.githubusercontent.com".into(),
            ],
            https_only: true,
            beta_key: BETA_PUBLIC_KEY,
        }
    }

    /// Debug builds only: `ETERNAL_UPDATE_BASE=http://127.0.0.1:8765` serves a
    /// fake release for end-to-end tests. Release builds always use production.
    fn from_env() -> Self {
        if cfg!(debug_assertions) {
            if let Ok(base) = std::env::var("ETERNAL_UPDATE_BASE") {
                if let Some(endpoints) = Self::local(base.trim_end_matches('/')) {
                    tracing::warn!(%base, "Update source overridden for testing");
                    return endpoints;
                }
            }
        }
        Self::production()
    }

    fn local(base: &str) -> Option<Self> {
        let host = parse_url(base)?.1;
        Some(Self {
            manifest: format!("{base}/latest.json"),
            release_api: format!("{base}/repos/sidebandstudio/EternalMonitor/releases/tags/"),
            installer_prefix: format!("{base}/releases/download/"),
            download_hosts: vec![host],
            https_only: false,
            beta_key: BETA_PUBLIC_KEY,
        })
    }
}

// ── Versions and the published release ──────────────────────────────────────

/// `Some(version)` when `candidate` is a stable release newer than `current`.
/// Build metadata is ignored; previews and malformed versions never qualify.
pub fn newer_stable(candidate: &str, current: &str) -> Option<String> {
    let mut release =
        semver::Version::parse(candidate.strip_prefix('v').unwrap_or(candidate)).ok()?;
    let mut current = semver::Version::parse(current).ok()?;
    if !release.pre.is_empty() {
        return None;
    }
    release.build = semver::BuildMetadata::EMPTY;
    current.build = semver::BuildMetadata::EMPTY;
    (release > current).then(|| release.to_string())
}

/// Whether `version` is a Beta channel build: `x.y.z-beta.…`, either the
/// nightly's `<next>-beta.<YYYYMMDD>.<run>` or a hand-made `-beta.1`.
pub fn is_beta(version: &str) -> bool {
    semver::Version::parse(version).is_ok_and(|version| version.pre.as_str().starts_with("beta."))
}

/// Whether `candidate` is newer than `current` by semver, previews included.
/// Build metadata is ignored; malformed versions are never newer.
fn newer(candidate: &str, current: &str) -> bool {
    let parse = |version: &str| {
        let mut version = semver::Version::parse(version).ok()?;
        version.build = semver::BuildMetadata::EMPTY;
        Some(version)
    };
    matches!((parse(candidate), parse(current)), (Some(a), Some(b)) if a > b)
}

/// The Windows release named by the manifest, already validated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    pub installer: String,
    pub sha256: String,
    /// What it says about itself, by language code.
    #[serde(default)]
    pub news: BTreeMap<String, News>,
    /// Spreads the automatic prompt for this release over a few days.
    /// Missing means everyone at once.
    #[serde(default, deserialize_with = "Rollout::saved")]
    pub rollout: Option<Rollout>,
}

/// What gets better with a release, in one language.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct News {
    /// The one thing the offer names.
    pub reason: String,
    pub things: Vec<(Kind, String)>,
}

impl Release {
    fn is_beta(&self) -> bool {
        is_beta(&self.version)
    }
}

/// Unknown fields are ignored, so a newer manifest still parses here.
#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    windows: Option<ManifestWindows>,
}

#[derive(Deserialize)]
struct ManifestWindows {
    version: String,
    installer: String,
    sha256: String,
    /// Optional, and read leniently: a wrong type must not stop the update.
    #[serde(default)]
    news: serde_json::Value,
    #[serde(default)]
    rollout: serde_json::Value,
}

const MAX_LINE_CHARS: usize = 200;
const MAX_THINGS: usize = 20;

/// Control, format (U+200B and the like) and line or paragraph separator
/// characters: invisible, or a break that one line can't show.
/// check-versions.sh and the iPad refuse the same categories.
fn hidden(c: char) -> bool {
    use unicode_general_category::{get_general_category, GeneralCategory};
    matches!(
        get_general_category(c),
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
    )
}

/// A text the window can show: one trimmed line, not empty and not too long.
/// Anything else is dropped rather than failing the check.
fn one_line(text: &serde_json::Value) -> Option<String> {
    let text = text.as_str()?.trim();
    let fits =
        !text.is_empty() && text.chars().count() <= MAX_LINE_CHARS && !text.chars().any(hidden);
    fits.then(|| text.to_string())
}

/// `{"en": {"reason": "…", "things": [["new", "…"]]}}`. A language or a thing
/// that can't be shown is left out.
fn parse_news(news: &serde_json::Value) -> BTreeMap<String, News> {
    let thing = |thing: &serde_json::Value| {
        let kind = serde_json::from_value(thing.get(0)?.clone()).ok()?;
        Some((kind, one_line(thing.get(1)?)?))
    };
    let one = |(lang, news): (&String, &serde_json::Value)| {
        Lang::from_code(lang)?;
        let things = news.get("things").and_then(|things| things.as_array());
        let things = things.into_iter().flatten().filter_map(thing);
        let news = News {
            reason: one_line(news.get("reason")?)?,
            things: things.take(MAX_THINGS).collect(),
        };
        Some((lang.clone(), news))
    };
    let news = news.as_object();
    news.into_iter().flatten().filter_map(one).collect()
}

pub fn parse_manifest(data: &[u8], endpoints: &Endpoints) -> Result<Release, UpdateError> {
    let bad = |why: &str| UpdateError::BadManifest(why.into());
    let manifest: Manifest =
        serde_json::from_slice(data).map_err(|error| bad(&error.to_string()))?;
    if manifest.schema != 1 {
        return Err(bad("unknown schema"));
    }
    let windows = manifest.windows.ok_or_else(|| bad("no Windows release"))?;
    let version = semver::Version::parse(&windows.version).map_err(|_| bad("bad version"))?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err(bad("not a stable version"));
    }
    let sha256 = windows.sha256.to_ascii_lowercase();
    if !is_sha256(&sha256) {
        return Err(bad("bad SHA-256"));
    }
    let expected = format!("{}v{version}/{INSTALLER_NAME}", endpoints.installer_prefix);
    if windows.installer != expected {
        return Err(bad("unexpected installer URL"));
    }
    Ok(Release {
        version: version.to_string(),
        installer: expected,
        sha256,
        news: parse_news(&windows.news),
        rollout: Rollout::parse(&windows.rollout),
    })
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    size: u64,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

/// Checks the GitHub release against the manifest and returns the installer's
/// size. Fails closed: the release body must publish the same SHA-256.
pub fn check_github_release(data: &[u8], release: &Release) -> Result<u64, UpdateError> {
    let unsafe_download = |why: &str| UpdateError::UnsafeDownload(why.into());
    let github: GithubRelease = serde_json::from_slice(data)
        .map_err(|error| UpdateError::BadManifest(error.to_string()))?;
    if github.tag_name != format!("v{}", release.version) || github.draft || github.prerelease {
        return Err(unsafe_download("release is not the published stable tag"));
    }
    let published = github
        .body
        .as_deref()
        .and_then(published_sha256)
        .ok_or_else(|| unsafe_download("release has no SHA-256"))?;
    if published != release.sha256 {
        return Err(unsafe_download("release SHA-256 differs from the website"));
    }
    let asset = github
        .assets
        .iter()
        .find(|asset| asset.name == INSTALLER_NAME)
        .ok_or_else(|| unsafe_download("release has no installer"))?;
    if asset.browser_download_url != release.installer {
        return Err(unsafe_download("installer URL differs from the website"));
    }
    if let Some(digest) = asset.digest.as_deref() {
        if digest.to_ascii_lowercase() != format!("sha256:{}", release.sha256) {
            return Err(unsafe_download("GitHub digest differs"));
        }
    }
    if asset.size == 0 || asset.size > MAX_INSTALLER_BYTES {
        return Err(unsafe_download("installer size out of range"));
    }
    Ok(asset.size)
}

/// The release workflow writes "**EternalMonitor-Setup.exe SHA-256:**" and
/// the hash in a code block.
fn published_sha256(body: &str) -> Option<String> {
    let pattern = regex::Regex::new(r"(?is)SHA-256.*?\b([0-9a-f]{64})\b").ok()?;
    Some(pattern.captures(body)?[1].to_ascii_lowercase())
}

/// The `beta` release as GitHub lists it, checked: the Beta its body names,
/// the installer's size, and where its signed manifest and signature are.
#[derive(Debug, PartialEq, Eq)]
pub struct BetaListing {
    pub release: Release,
    pub size: u64,
    manifest: String,
    signature: String,
}

/// The Beta channel's fixed `beta` release as the GitHub API returns it.
/// scripts/nightly.py writes the body: a line `Version <version>, from the
/// Beta channel…` and the installer's SHA-256 in a code block. GitHub's own
/// digest of the installer must match it, and the signed manifest's assets
/// must be there; [`check_beta_manifest`] checks those against the listing.
pub fn parse_beta(data: &[u8], endpoints: &Endpoints) -> Result<BetaListing, UpdateError> {
    let bad = |why: &str| UpdateError::BadManifest(why.into());
    let unsafe_download = |why: &str| UpdateError::UnsafeDownload(why.into());
    let github: GithubRelease =
        serde_json::from_slice(data).map_err(|error| bad(&error.to_string()))?;
    if github.tag_name != BETA_TAG || github.draft || !github.prerelease {
        return Err(unsafe_download("release is not the published Beta"));
    }
    let body = github.body.as_deref().unwrap_or_default();
    let version = only_match(r"(?m)^Version (\S+), from the Beta channel", body)
        .and_then(|version| semver::Version::parse(&version).ok())
        .filter(|version| is_beta(&version.to_string()) && version.build.is_empty())
        .ok_or_else(|| bad("Beta has no version"))?;
    let sha256 = only_match(
        r"(?m)^SHA-256 of EternalMonitor-Setup-beta\.exe:\s*```\s*([0-9A-Fa-f]{64})\s*```",
        body,
    )
    .ok_or_else(|| bad("Beta has no SHA-256"))?
    .to_ascii_lowercase();
    // Each asset must be the release's own file of that name.
    let asset = |name: &str| {
        let url = format!("{}{BETA_TAG}/{name}", endpoints.installer_prefix);
        match github.assets.iter().find(|asset| asset.name == name) {
            Some(asset) if asset.browser_download_url == url => Ok(asset),
            Some(_) => Err(unsafe_download("unexpected Beta asset URL")),
            None => Err(bad("Beta asset missing")),
        }
    };
    let installer = asset(BETA_INSTALLER_NAME)?;
    if installer.digest.as_deref().map(str::to_ascii_lowercase) != Some(format!("sha256:{sha256}"))
    {
        return Err(unsafe_download("GitHub digest is missing or differs"));
    }
    if installer.size == 0 || installer.size > MAX_INSTALLER_BYTES {
        return Err(unsafe_download("installer size out of range"));
    }
    Ok(BetaListing {
        release: Release {
            version: version.to_string(),
            installer: installer.browser_download_url.clone(),
            sha256,
            news: BTreeMap::new(),
            rollout: None,
        },
        size: installer.size,
        manifest: asset(BETA_MANIFEST_NAME)?.browser_download_url.clone(),
        signature: asset(BETA_SIGNATURE_NAME)?.browser_download_url.clone(),
    })
}

/// The first group of `pattern`'s one match in `text`. None, or two, is
/// `None`.
fn only_match(pattern: &str, text: &str) -> Option<String> {
    let pattern = regex::Regex::new(pattern).ok()?;
    let mut matches = pattern.captures_iter(text);
    let first = matches.next()?[1].to_string();
    matches.next().is_none().then_some(first)
}

/// What `beta-manifest.txt` says, signed outside GitHub.
#[derive(Debug, PartialEq, Eq)]
pub struct BetaManifest {
    pub version: String,
    pub sha256: String,
    pub size: u64,
}

impl BetaManifest {
    /// The canonical text, version 1: UTF-8, every line ending in LF.
    pub fn text(&self) -> String {
        format!(
            "eternalmonitor-beta-manifest 1\nversion={}\nsha256={}\nsize={}\nasset={BETA_INSTALLER_NAME}\n",
            self.version, self.sha256, self.size
        )
    }

    /// Only the canonical text parses: its fields must render back to the
    /// same bytes, so no spacing, case or line ending varies.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(data).ok()?;
        // The header and asset lines are checked by rendering back.
        let mut lines = text.strip_suffix('\n')?.split('\n').skip(1);
        let mut field = |key: &str| {
            let line = lines.next()?;
            line.strip_prefix(key)?
                .strip_prefix('=')
                .map(str::to_string)
        };
        let manifest = Self {
            version: field("version")?,
            sha256: field("sha256")?,
            size: field("size")?.parse().ok()?,
        };
        let valid = semver::Version::parse(&manifest.version).is_ok_and(|version| {
            version.to_string() == manifest.version && version.build.is_empty()
        }) && is_beta(&manifest.version)
            && is_sha256(&manifest.sha256)
            && manifest.sha256 == manifest.sha256.to_ascii_lowercase();
        (valid && manifest.text().as_bytes() == data).then_some(manifest)
    }
}

/// The manifest must carry a valid signature by `key` and name the Beta,
/// hash and size the listing does. Anything else means no offer.
pub fn check_beta_manifest(
    listing: &BetaListing,
    manifest: &[u8],
    signature: &[u8],
    key: &[u8; 32],
) -> Result<(), UpdateError> {
    use ring::signature::{UnparsedPublicKey, ED25519};
    UnparsedPublicKey::new(&ED25519, key)
        .verify(manifest, signature)
        .map_err(|_| UpdateError::UnsafeDownload("Beta signature is not valid".into()))?;
    let manifest = BetaManifest::parse(manifest)
        .ok_or_else(|| UpdateError::BadManifest("malformed Beta manifest".into()))?;
    let release = &listing.release;
    if newer(&release.version, &manifest.version) {
        return Err(UpdateError::NotOffered);
    }
    if (&manifest.version, &manifest.sha256, manifest.size)
        != (&release.version, &release.sha256, listing.size)
    {
        return Err(UpdateError::UnsafeDownload(
            "Beta manifest differs from the release".into(),
        ));
    }
    Ok(())
}

/// Checks the verified Beta release against the one chosen and returns the
/// installer's size. A Beta published since then is refused: its hash is
/// not the one the helper will check.
fn check_beta_release(listing: &BetaListing, release: &Release) -> Result<u64, UpdateError> {
    let published = &listing.release;
    if (&published.version, &published.installer, &published.sha256)
        != (&release.version, &release.installer, &release.sha256)
    {
        return Err(UpdateError::UnsafeDownload(
            "the Beta release changed".into(),
        ));
    }
    Ok(listing.size)
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

// ── Errors ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// A request for update information failed before it could be checked.
    Request(CheckProblem),
    Network(String),
    BadManifest(String),
    /// A hash, size or host check failed. Nothing is installed.
    UnsafeDownload(String),
    /// The signed manifest is a good one for the Beta before: the build on
    /// GitHub is published first and signed later, or never.
    NotOffered,
    Launch(String),
    /// The user said Cancel.
    Cancelled,
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request(reason) => write!(f, "request: {reason:?}"),
            Self::Network(why) => write!(f, "network: {why}"),
            Self::BadManifest(why) => write!(f, "manifest: {why}"),
            Self::UnsafeDownload(why) => write!(f, "unsafe download: {why}"),
            Self::NotOffered => write!(f, "this Beta isn't offered yet"),
            Self::Launch(why) => write!(f, "launch: {why}"),
            Self::Cancelled => write!(f, "cancelled"),
        }
    }
}

// ── HTTP ────────────────────────────────────────────────────────────────────

/// `(scheme, host)`, or `None` for URLs with credentials or no host.
fn parse_url(url: &str) -> Option<(String, String)> {
    let uri: ureq::http::Uri = url.parse().ok()?;
    let authority = uri.authority()?;
    if authority.as_str().contains('@') {
        return None;
    }
    Some((
        uri.scheme_str()?.to_ascii_lowercase(),
        authority.host().to_ascii_lowercase(),
    ))
}

fn allowed_url(url: &str, endpoints: &Endpoints) -> bool {
    let Some((scheme, host)) = parse_url(url) else {
        return false;
    };
    let scheme_ok = scheme == "https" || (!endpoints.https_only && scheme == "http");
    scheme_ok && endpoints.download_hosts.contains(&host)
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .timeout_connect(Some(Duration::from_secs(10)))
        // Redirects are followed by hand so every hop's host is checked.
        .max_redirects(0)
        .build()
        .new_agent()
}

fn get_json(url: &str, accept: &str) -> Result<Vec<u8>, UpdateError> {
    get_json_within(url, accept, Duration::from_secs(10))
}

fn get_json_within(url: &str, accept: &str, timeout: Duration) -> Result<Vec<u8>, UpdateError> {
    agent(timeout)
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", accept)
        .call()
        .and_then(|mut response| {
            if !response.status().is_success() {
                return Err(ureq::Error::StatusCode(response.status().as_u16()));
            }
            response
                .body_mut()
                .with_config()
                .limit(MAX_JSON_BYTES)
                .read_to_vec()
        })
        .map_err(CheckProblem::request)
}

pub fn fetch_manifest(endpoints: &Endpoints) -> Result<Release, UpdateError> {
    let data = get_json(&endpoints.manifest, "application/json")?;
    parse_manifest(&data, endpoints)
}

#[cfg(target_os = "linux")]
pub(crate) mod linux;

const GITHUB_JSON: &str = "application/vnd.github+json";

/// The newest Beta, offered only with a valid signed manifest.
pub fn fetch_beta(endpoints: &Endpoints) -> Result<Release, UpdateError> {
    verified_beta(endpoints).map(|listing| listing.release)
}

/// An explicit lookup from Check connection. The PC downloads the same
/// small list for every check. It sends no symptoms, IDs or version numbers.
/// The list can only name a fix, never choose an installer or supply a URL.
///
/// `highest` is the newest Beta this PC has verified. As in the updater, an
/// older one published again is refused.
pub fn beta_fix(issue: &str, highest: Option<&str>) -> Result<Option<String>, UpdateError> {
    let endpoints = Endpoints::production();
    let data = get_json(
        "https://eternalmonitor.dev/beta-fixes.json",
        "application/json",
    )?;
    let current = env!("CARGO_PKG_VERSION");
    matching_fix(&data, issue, current, highest, || {
        fetch_beta(&endpoints).map(|release| release.version)
    })
}

fn matching_fix(
    data: &[u8],
    issue: &str,
    current: &str,
    highest: Option<&str>,
    verified_version: impl FnOnce() -> Result<String, UpdateError>,
) -> Result<Option<String>, UpdateError> {
    #[derive(Deserialize)]
    struct List {
        schema: u32,
        fixes: Vec<Fix>,
    }
    #[derive(Deserialize)]
    struct Fix {
        issue: String,
        affected: Vec<String>,
        beta: String,
    }
    let list: List =
        serde_json::from_slice(data).map_err(|e| UpdateError::BadManifest(e.to_string()))?;
    if list.schema != 1 {
        return Err(UpdateError::BadManifest("unknown fix list schema".into()));
    }
    // Listings may overlap while a new Beta is rolling out. Check every
    // applicable version against the single verified manifest.
    let mut candidates = list
        .fixes
        .iter()
        .filter(|fix| {
            fix.issue == issue
                && fix.affected.iter().any(|version| version == current)
                && is_beta(&fix.beta)
                && newer(&fix.beta, current)
        })
        .peekable();
    if candidates.peek().is_none() {
        return Ok(None);
    }
    let published = verified_version()?;
    if highest.is_some_and(|highest| newer(highest, &published)) {
        return Ok(None);
    }
    Ok(candidates
        .any(|fix| fix.beta == published)
        .then_some(published))
}

/// The `beta` release, once its signed manifest checks out.
fn verified_beta(endpoints: &Endpoints) -> Result<BetaListing, UpdateError> {
    let data = get_json(&format!("{}{BETA_TAG}", endpoints.release_api), GITHUB_JSON)?;
    let listing = parse_beta(&data, endpoints)?;
    let manifest = get_asset(&listing.manifest, endpoints)?;
    let signature = get_asset(&listing.signature, endpoints)?;
    check_beta_manifest(&listing, &manifest, &signature, &endpoints.beta_key)?;
    Ok(listing)
}

/// A manifest file, following redirects only to allowed hosts. One that
/// isn't served or is too large is a bad Beta, not a network problem, so the
/// saved Beta goes too.
fn get_asset(url: &str, endpoints: &Endpoints) -> Result<Vec<u8>, UpdateError> {
    let bad = |why: String| UpdateError::BadManifest(why);
    let network = |error: ureq::Error| match error {
        ureq::Error::StatusCode(status) => bad(format!("Beta file: HTTP {status}")),
        ureq::Error::BodyExceedsLimit(_) => bad("Beta file too large".into()),
        error => CheckProblem::request(error),
    };
    let unsafe_download = |why: String| UpdateError::UnsafeDownload(why);
    let agent = agent(Duration::from_secs(10));
    let mut url = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        if !allowed_url(&url, endpoints) {
            return Err(unsafe_download(format!("host not allowed: {url}")));
        }
        let mut response = agent
            .get(&url)
            .header("User-Agent", USER_AGENT)
            .call()
            .map_err(network)?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| unsafe_download("redirect without a location".into()))?;
            url = resolve_redirect(&url, location)
                .ok_or_else(|| unsafe_download(format!("bad redirect: {location}")))?;
            continue;
        }
        if !response.status().is_success() {
            return Err(bad(format!("Beta file: HTTP {}", response.status())));
        }
        return response
            .body_mut()
            .with_config()
            .limit(MAX_MANIFEST_BYTES)
            .read_to_vec()
            .map_err(network);
    }
    Err(unsafe_download("too many redirects".into()))
}

// ── The failure message ─────────────────────────────────────────────────────

/// Whether the failure message can offer a newer version, and how that was
/// found out. Versions only: nothing about the PC or the failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureOffer {
    /// A stable version newer than this one.
    pub version: Option<String>,
    /// Where the answer came from: `live`, `saved` or `none`.
    pub source: &'static str,
    /// The website's latest.json: `ok`, `failed` or `off` (checks are off).
    pub fetch: &'static str,
}

impl FailureOffer {
    /// The log line's text, without its level and time.
    pub fn describe(&self) -> String {
        let outcome = match &self.version {
            Some(version) => format!("offered version={version}"),
            None => "not offered".into(),
        };
        format!(
            "Update offer on the failure message: {outcome} source={} fetch={}",
            self.source, self.fetch
        )
    }
}

/// Decides the offer from the saved release and, when update checks are on,
/// the website's answer (`None` when checks are off). A failed fetch falls
/// back to the saved release; an answer from the website replaces it, so a
/// release taken back is not offered.
fn failure_offer(
    current: &str,
    saved: Option<&Release>,
    fetched: Option<Result<Release, UpdateError>>,
) -> FailureOffer {
    let newer = |release: Option<&Release>| {
        release.and_then(|release| newer_stable(&release.version, current))
    };
    let from_saved = |fetch| FailureOffer {
        version: newer(saved),
        source: if saved.is_some() { "saved" } else { "none" },
        fetch,
    };
    match fetched {
        None => from_saved("off"),
        Some(Err(_)) => from_saved("failed"),
        Some(Ok(release)) => FailureOffer {
            version: newer(Some(&release)),
            source: "live",
            fetch: "ok",
        },
    }
}

/// What the message that tells the user EternalMonitor failed knows without
/// the website: the saved release, and whether update checks are on.
pub struct FailureLookup {
    saved: Option<Release>,
    checks: bool,
}

/// Reads the saved update state and settings. Nothing is downloaded,
/// installed or saved, here or in [`FailureLookup::finish`].
pub fn failure_lookup() -> FailureLookup {
    FailureLookup {
        saved: load(state_path().as_deref()).latest,
        checks: crate::settings::SettingsFile::load().check_for_updates,
    }
}

impl FailureLookup {
    /// The offer if the website does not answer in time.
    pub fn saved_offer(&self) -> FailureOffer {
        let late = || Err(UpdateError::Network("timed out".into()));
        failure_offer(
            env!("CARGO_PKG_VERSION"),
            self.saved.as_ref(),
            self.checks.then(late),
        )
    }

    /// The offer with the website's latest.json, validated as an update
    /// check does, when update checks are on and it answers by `deadline`.
    pub fn finish(self, deadline: Instant) -> FailureOffer {
        self.finish_from(Endpoints::from_env(), deadline)
    }

    fn finish_from(self, endpoints: Endpoints, deadline: Instant) -> FailureOffer {
        let fetched = self.checks.then(|| fetch_by(endpoints, deadline));
        failure_offer(env!("CARGO_PKG_VERSION"), self.saved.as_ref(), fetched)
    }
}

/// latest.json by `deadline`, name lookup included, validated as an update
/// check does.
fn fetch_by(endpoints: Endpoints, deadline: Instant) -> Result<Release, UpdateError> {
    let timed_out = || UpdateError::Network("timed out".into());
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(timed_out());
    }
    let (tx, rx) = mpsc::channel();
    // A request that outlasts its own timeout (a stuck name lookup) must not
    // hold the caller; its thread ends on its own.
    std::thread::Builder::new()
        .name("failure-offer".into())
        .spawn(move || {
            let _ = tx.send(
                get_json_within(&endpoints.manifest, "application/json", left)
                    .and_then(|data| parse_manifest(&data, &endpoints)),
            );
        })
        .map_err(|error| UpdateError::Network(error.to_string()))?;
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .unwrap_or_else(|_| Err(timed_out()))
}

/// Downloads into a new, randomly named folder under `root`, verifies, and
/// returns the installer path. A failed or unverified download leaves no
/// installer behind. `progress` says whether to go on.
pub fn download(
    endpoints: &Endpoints,
    release: &Release,
    root: &Path,
    progress: impl FnMut(u64, u64) -> bool,
) -> Result<PathBuf, UpdateError> {
    let io = |error: std::io::Error| UpdateError::Network(error.to_string());
    let size = if release.is_beta() {
        // The signed manifest is checked again, right before the download.
        check_beta_release(&verified_beta(endpoints)?, release)?
    } else {
        let api = format!("{}v{}", endpoints.release_api, release.version);
        let github = get_json(&api, GITHUB_JSON)?;
        check_github_release(&github, release)?
    };
    // Earlier updates are finished; their folders can go.
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root).map_err(io)?;
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|error| UpdateError::Network(error.to_string()))?;
    let dir = root.join(hex(&random));
    // A fresh folder: nothing another process prepared is reused.
    std::fs::create_dir(&dir).map_err(io)?;
    let target = dir.join(format!("EternalMonitor-Setup-{}.exe", release.version));
    let partial = target.with_extension("part");
    let result = fetch_verified(endpoints, release, size, &partial, progress)
        .and_then(|()| std::fs::rename(&partial, &target).map_err(io));
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    result.map(|()| target)
}

fn fetch_verified(
    endpoints: &Endpoints,
    release: &Release,
    size: u64,
    path: &Path,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<(), UpdateError> {
    let unsafe_download = |why: String| UpdateError::UnsafeDownload(why);
    let network = |error: &dyn std::fmt::Display| UpdateError::Network(error.to_string());
    let agent = agent(Duration::from_secs(30 * 60));
    let mut url = release.installer.clone();
    for _ in 0..=MAX_REDIRECTS {
        if !allowed_url(&url, endpoints) {
            return Err(unsafe_download(format!("host not allowed: {url}")));
        }
        let response = agent
            .get(&url)
            .header("User-Agent", USER_AGENT)
            .call()
            .map_err(|e| network(&e))?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| unsafe_download("redirect without a location".into()))?;
            url = resolve_redirect(&url, location)
                .ok_or_else(|| unsafe_download(format!("bad redirect: {location}")))?;
            continue;
        }
        if !response.status().is_success() {
            return Err(UpdateError::Network(format!("HTTP {}", response.status())));
        }
        if response
            .body()
            .content_length()
            .is_some_and(|length| length != size)
        {
            return Err(unsafe_download("unexpected download size".into()));
        }
        let mut file = std::fs::File::create(path).map_err(|e| network(&e))?;
        let mut reader = response.into_body().into_reader().take(size + 1);
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        let mut buffer = vec![0u8; 64 * 1024];
        let mut received = 0u64;
        loop {
            let read = reader.read(&mut buffer).map_err(|e| network(&e))?;
            if read == 0 {
                break;
            }
            received += read as u64;
            if received > size {
                return Err(unsafe_download("download is larger than published".into()));
            }
            digest.update(&buffer[..read]);
            file.write_all(&buffer[..read]).map_err(|e| network(&e))?;
            if !progress(received, size) {
                return Err(UpdateError::Cancelled);
            }
        }
        file.sync_all().map_err(|e| network(&e))?;
        if received != size {
            return Err(UpdateError::Network("download ended early".into()));
        }
        if hex(digest.finish().as_ref()) != release.sha256 {
            return Err(unsafe_download("SHA-256 mismatch".into()));
        }
        return Ok(());
    }
    Err(unsafe_download("too many redirects".into()))
}

fn resolve_redirect(from: &str, location: &str) -> Option<String> {
    if location.starts_with("https://") || location.starts_with("http://") {
        return Some(location.to_string());
    }
    if location.starts_with('/') && !location.starts_with("//") {
        let uri: ureq::http::Uri = from.parse().ok()?;
        return Some(format!(
            "{}://{}{location}",
            uri.scheme_str()?,
            uri.authority()?
        ));
    }
    None
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ── Installing ──────────────────────────────────────────────────────────────

/// How long the helper may take to lock and verify the installer.
const HELPER_READY: Duration = Duration::from_secs(30);

/// The installed helper, next to the host (`eternal-updater` in a cargo build).
fn installed_helper(app: &Path) -> Option<PathBuf> {
    let dir = app.parent()?;
    [
        "EternalMonitor-updater.exe",
        "eternal-updater.exe",
        "eternal-updater",
    ]
    .iter()
    .map(|name| dir.join(name))
    .find(|path| path.is_file())
}

/// The host exe Setup installs (`installer/EternalMonitor.iss`).
const INSTALLED_EXE: &str = "EternalMonitor-host.exe";

/// Setup replaces `EternalMonitor-host.exe` in the folder it installed into
/// before (Program Files the first time), and the helper starts the exe that
/// asked for the update again. So only that exe updates itself. A portable,
/// renamed or self-built copy would come back as the old version, and Setup
/// would point the firewall rules away from it; Update now opens the website
/// for those.
fn installs_in_place(exe: &Path, install_dir: Option<&Path>) -> bool {
    let Some(install_dir) = install_dir else {
        return false;
    };
    // Final paths where the files exist, so short (8.3) names are expanded.
    let plain = |path: &Path| {
        let path = crate::single_instance::canonical(path)
            .to_string_lossy()
            .to_lowercase();
        path.strip_prefix(r"\\?\").unwrap_or(&path).to_string()
    };
    plain(exe) == plain(&install_dir.join(INSTALLED_EXE))
}

/// Setup's uninstall entry for a per-machine 64-bit install. The .iss writes
/// `AppId={{...}}`, and Inno unescapes only the `{{`, so every installed
/// AppId ends in `}}`.
#[cfg(any(windows, test))]
const UNINSTALL_KEY: &str =
    "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{B7E6F2C4-3A91-4E0D-9C2A-ETERNALMONITOR}}_is1";

/// The folder Setup reads from its uninstall entry to install an update into.
/// `None` when EternalMonitor was never installed.
#[cfg(windows)]
fn install_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::core::{w, PCWSTR};
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let mut value = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&value) as u32;
    let key: Vec<u16> = UNINSTALL_KEY.encode_utf16().chain([0]).collect();
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            w!("Inno Setup: App Path"),
            RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if result.is_err() {
        return None;
    }
    let length = value.iter().position(|&c| c == 0).unwrap_or(value.len());
    Some(std::ffi::OsString::from_wide(&value[..length]).into())
}

#[cfg(not(windows))]
fn install_dir() -> Option<PathBuf> {
    None
}

/// Copies the helper out of the install folder, which Setup replaces, and
/// returns the copy held open so it cannot change before it starts. The copy
/// must hash the same as the installed helper.
pub fn stage_helper(source: &Path, dir: &Path) -> Result<(PathBuf, std::fs::File), UpdateError> {
    let launch = |error: &dyn std::fmt::Display| UpdateError::Launch(error.to_string());
    let name = source
        .file_name()
        .ok_or_else(|| launch(&"no helper name"))?;
    let copy = dir.join(name);
    std::fs::copy(source, &copy).map_err(|e| launch(&e))?;
    let mut original = std::fs::File::open(source).map_err(|e| launch(&e))?;
    let mut held = eternal_updater::open_locked(&copy).map_err(|e| launch(&e))?;
    let expected = eternal_updater::sha256_hex(&mut original).map_err(|e| launch(&e))?;
    let actual = eternal_updater::sha256_hex(&mut held).map_err(|e| launch(&e))?;
    if expected != actual {
        return Err(UpdateError::UnsafeDownload(
            "the update helper changed".into(),
        ));
    }
    Ok((copy, held))
}

/// Waits for the helper's `ready`: it holds the verified installer and owns
/// the relaunch. Anything else (it exits, reports an error or stays silent)
/// means this process must stay open; `stop` ends the helper then.
pub fn await_ready(
    stdout: impl std::io::Read + Send + 'static,
    timeout: Duration,
    stop: impl FnOnce(),
) -> Result<(), UpdateError> {
    use std::io::BufRead;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(line.trim().to_string());
    });
    let line = rx.recv_timeout(timeout).unwrap_or_default();
    if line == eternal_updater::READY {
        return Ok(());
    }
    stop();
    tracing::warn!(%line, "The update helper did not start the update");
    if line.contains("SHA-256") {
        Err(UpdateError::UnsafeDownload(line))
    } else if line.is_empty() {
        Err(UpdateError::Launch("the update helper stopped".into()))
    } else {
        Err(UpdateError::Launch(line))
    }
}

/// Starts the helper for `setup` and returns once it has taken over. `words`
/// are for its small window.
fn start_install(setup: &Path, release: &Release, words: &WindowWords) -> Result<(), UpdateError> {
    let launch = |error: &dyn std::fmt::Display| UpdateError::Launch(error.to_string());
    let app = std::env::current_exe().map_err(|e| launch(&e))?;
    let source = installed_helper(&app).ok_or_else(|| launch(&"the update helper is missing"))?;
    let dir = setup.parent().ok_or_else(|| launch(&"no update folder"))?;
    // The update folder and every folder above it must be real folders; the
    // folder stays pinned while the helper starts. (Threat model: SECURITY.md.)
    #[cfg(windows)]
    let _folder = eternal_updater::win::pin_dir(dir).map_err(UpdateError::UnsafeDownload)?;
    let (helper, held) = stage_helper(&source, dir)?;
    // Without it the window speaks English, and the app opens again.
    if let Err(error) = words.write(dir) {
        tracing::warn!(%error, "The update window gets no words");
    }
    let args = eternal_updater::HelperArgs {
        installer: setup.to_path_buf(),
        sha256: release.sha256.clone(),
        app,
        // The listen port, if one was given, survives the restart.
        app_args: crate::relaunch::own_args(std::env::args_os().skip(1)),
        host_pid: std::process::id(),
        log: dir.join("update.log"),
    };
    spawn_helper(&helper, &held, &args)
}

/// Starts the staged helper suspended and lets it run only if Windows mapped
/// the copy `held` is open on; then waits for its `ready`.
#[cfg(windows)]
fn spawn_helper(
    helper: &Path,
    held: &std::fs::File,
    args: &eternal_updater::HelperArgs,
) -> Result<(), UpdateError> {
    // The helper must outlive this process. Leave our job object when the
    // job allows it (CREATE_BREAKAWAY_FROM_JOB); otherwise stay in it.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let line = helper_command_line(helper, args);
    let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
    let (process, stdout) = eternal_updater::win::spawn_verified_piped(
        helper,
        &line,
        held,
        flags | CREATE_BREAKAWAY_FROM_JOB,
    )
    .or_else(|_| eternal_updater::win::spawn_verified_piped(helper, &line, held, flags))
    .map_err(UpdateError::Launch)?;
    await_ready(stdout, HELPER_READY, move || {
        eternal_updater::win::terminate(&process);
    })
}

#[cfg(not(windows))]
fn spawn_helper(
    helper: &Path,
    _held: &std::fs::File,
    args: &eternal_updater::HelperArgs,
) -> Result<(), UpdateError> {
    let mut child = std::process::Command::new(helper)
        .args(args.to_args())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| UpdateError::Launch(e.to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| UpdateError::Launch("no pipe".into()))?;
    await_ready(stdout, HELPER_READY, move || {
        let _ = child.kill();
        let _ = child.wait();
    })
}

/// The helper's Windows command line: its own name, then each argument quoted
/// the way the CRT splits them.
pub fn helper_command_line(helper: &Path, args: &eternal_updater::HelperArgs) -> String {
    let mut line = quote_arg(&helper.display().to_string());
    for arg in args.to_args() {
        line.push(' ');
        line.push_str(&quote_arg(&arg.to_string_lossy()));
    }
    line
}

// ── State ───────────────────────────────────────────────────────────────────

/// Kept in `update-state.json` next to settings.json.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    checked_at: Option<u64>,
    latest: Option<Release>,
    /// The version Later was last said to, and when.
    later: Option<(String, u64)>,
    /// How many times it was said since the last update.
    #[serde(default)]
    laters: u8,
    /// The version whose update was offered when the window closed. That is
    /// asked once.
    #[serde(default)]
    asked_at_close: Option<String>,
    /// Written just before Setup starts: `(from, to)`.
    pending: Option<(String, String)>,
    /// Where the helper writes how that update ended.
    #[serde(default)]
    pending_result: Option<PathBuf>,
    /// A random id that places this install in staged rollouts. It never
    /// leaves the PC.
    #[serde(default)]
    rollout_id: Option<String>,
    /// The staged version whose prompt this install has reached. It keeps
    /// showing for that version, whatever the clock does later.
    #[serde(default)]
    rollout_reached: Option<String>,
    /// The newest Beta, as last read. Offered only to a Beta build.
    #[serde(default)]
    beta: Option<Release>,
    /// The highest Beta whose signed manifest checked out. An older signed
    /// Beta served later is refused, so replaying one can't hold testers
    /// back on it.
    #[serde(default)]
    beta_highest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    /// Waiting for the stream to stop. Holds the installer once downloaded.
    Queued(Option<PathBuf>),
    Downloading {
        received: u64,
        total: u64,
    },
    /// Verified and ready; the GUI starts it when nobody is streaming.
    Ready(PathBuf),
    Installing,
    Failed(Failure),
}

/// Why an update did not finish. The window says it, and what is true then
/// (`gui::update_banner`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Before Setup ran: nothing was changed.
    Download,
    Damaged,
    Start,
    Refused,
    StillOpen,
    /// Setup may have replaced some files, and the old app still runs.
    FilesInUse {
        agent_possible: bool,
    },
    Stopped,
    Setup,
    /// Nothing is known but that the old version runs.
    Unknown,
}

impl From<&UpdateError> for Failure {
    fn from(error: &UpdateError) -> Self {
        match error {
            UpdateError::Request(_)
            | UpdateError::Network(_)
            | UpdateError::BadManifest(_)
            | UpdateError::Cancelled => Self::Download,
            UpdateError::UnsafeDownload(_) | UpdateError::NotOffered => Self::Damaged,
            UpdateError::Launch(_) => Self::Start,
        }
    }
}

/// The new version runs, but part of its Setup failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftOut {
    /// The second screen's driver couldn't be installed or repaired.
    SecondScreen,
    Other,
}

/// After which Later this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Again {
    InAWeek,
    InAMonth,
    /// Only the small "Update" at the top stays.
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckStatus {
    NotChecked,
    Checking,
    UpToDate,
    Available,
    Failed(CheckProblem),
}

/// What the line about updates says.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    Available(String),
    Queued,
    Downloading(Option<f32>),
    Installing,
    Failed(Failure),
    Updated,
    Incomplete(LeftOut),
}

pub enum Command {
    Check {
        manual: bool,
    },
    Download(Release),
    Install(PathBuf, Release, Box<WindowWords>),
    /// See [`settings_wanted`].
    Settings,
}

pub struct State {
    current: String,
    auto: bool,
    /// Betas are offered too: on a Beta build unless the user turned it off,
    /// on a finished version only when they turned it on (Settings).
    beta_updates: bool,
    /// The last look for a Beta failed or returned an unusable answer.
    beta_problem: Option<CheckProblem>,
    manual_check: bool,
    saved: Saved,
    /// The release being downloaded, waited for or installed. The helper
    /// checks the file against this release's hash. A check that replaces
    /// the offered release meanwhile stops the update before its download
    /// or handoff (see `still_offered`).
    chosen: Option<Release>,
    phase: Phase,
    check: CheckStatus,
    updated: bool,
    /// The version it was before.
    updated_from: Option<String>,
    /// Shown once instead of `updated`.
    incomplete: Option<LeftOut>,
    idle_since: Option<Instant>,
    force: bool,
    /// As of the last GUI frame.
    streaming: bool,
    /// The helper has taken over; the GUI should close.
    close: bool,
    /// The saved release is not offered until the launch check answers.
    recheck: bool,
    /// "Update" at the top was clicked: the offer is back in this run.
    reopened: bool,
    /// Update and close: the app does not open again, and closes even when
    /// the update can't start.
    then_close: bool,
    /// What the helper's window says, in the window's language.
    words: WindowWords,
    /// Held from handing the installer over until it goes back to waiting
    /// or fails; never while a restart hands over (see `handoff`).
    gate: Gate,
}

/// How an update a previous run handed to Setup ended.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Previous {
    Updated,
    /// The new version runs, but Setup failed after replacing it.
    Incomplete(LeftOut),
    Failed(Failure),
}

/// Takes the update a previous run handed to Setup out of `saved`, logs how
/// it ended, with the helper's result when it left one, and returns that and
/// the version it was before.
fn take_pending(current: &str, saved: &mut Saved) -> Option<(String, Previous)> {
    let (from, to) = saved.pending.take()?;
    let result = saved
        .pending_result
        .take()
        .and_then(|path| UpdateResult::read(&path));
    let exit = match &result {
        Some(UpdateResult::Setup { exit, .. }) => Some(*exit),
        _ => None,
    };
    if !newer(&to, current) {
        // Setup replaces the app before its last steps, so the new version
        // can run after Setup failed.
        saved.laters = 0;
        let ended = match exit {
            Some(0) => {
                tracing::info!(%from, %to, setup_exit = 0, "Update finished");
                Previous::Updated
            }
            Some(setup_exit) => {
                tracing::warn!(%from, %to, setup_exit, "Update finished with problems");
                Previous::Incomplete(left_out(setup_exit))
            }
            None => {
                tracing::info!(%from, %to, "Update finished");
                Previous::Updated
            }
        };
        return Some((from, ended));
    }
    match &result {
        Some(UpdateResult::Setup {
            exit,
            files_in_use,
            detail,
        }) => {
            if let Some(eternal_updater::SetupDetail::FileBusy {
                file,
                error,
                holder,
            }) = detail
            {
                tracing::warn!(%from, %to, setup_exit = exit, files_in_use, file, win_error = error, holder, "Update did not finish");
            } else {
                tracing::warn!(%from, %to, setup_exit = exit, files_in_use, "Update did not finish");
            }
        }
        Some(UpdateResult::Skipped(reason)) => {
            tracing::warn!(%from, %to, %reason, "Update did not finish")
        }
        None => tracing::warn!(%from, %to, reason = "no-result", "Update did not finish"),
    }
    Some((from, Previous::Failed(failure(result.as_ref()))))
}

/// Permission refused or cancelled before installing gives 2. Inno also
/// returns 5 for a suppressed error, so only a confirmed click means Stop.
fn failure(result: Option<&UpdateResult>) -> Failure {
    use eternal_updater::{reason, SetupDetail};
    match result {
        Some(UpdateResult::Setup {
            files_in_use: true,
            detail,
            ..
        }) => Failure::FilesInUse {
            agent_possible: !matches!(
                detail,
                Some(SetupDetail::FileBusy {
                    holder: "program" | "service" | "system",
                    ..
                })
            ),
        },
        Some(UpdateResult::Setup { exit: 2, .. }) => Failure::Refused,
        Some(UpdateResult::Setup {
            exit: 5,
            detail: Some(SetupDetail::Cancelled),
            ..
        }) => Failure::Stopped,
        Some(UpdateResult::Skipped(why))
            if why == reason::HOST_OPEN || why == reason::OTHER_COPY =>
        {
            Failure::StillOpen
        }
        Some(UpdateResult::Skipped(why)) if why != reason::HELPER_FAILED => Failure::Start,
        // An older helper leaves no result; Setup's 0 with the old version
        // still running says nothing either.
        Some(UpdateResult::Setup { exit: 0, .. } | UpdateResult::Skipped(_)) | None => {
            Failure::Unknown
        }
        Some(_) => Failure::Setup,
    }
}

/// The installer's exit code when the virtual display driver could not be
/// installed or repaired (installer/EternalMonitor.iss).
const SETUP_VDD_FAILED: i32 = 20;

fn left_out(setup_exit: i32) -> LeftOut {
    if setup_exit == SETUP_VDD_FAILED {
        LeftOut::SecondScreen
    } else {
        LeftOut::Other
    }
}

/// How the update a previous run started ended, taken at launch by
/// [`report_previous_update`] for the window.
static PREVIOUS: Mutex<Option<(String, Previous)>> = parking_lot::const_mutex(None);

/// Called at launch before the window and renderer: logs how an update the
/// previous run handed to Setup ended, even if this version then fails to
/// start. The window shows it once it is up.
pub fn report_previous_update() {
    let path = state_path();
    let mut saved = load(path.as_deref());
    if let Some(previous) = take_pending(env!("CARGO_PKG_VERSION"), &mut saved) {
        save(path.as_deref(), &saved);
        *PREVIOUS.lock() = Some(previous);
    }
}

impl State {
    #[cfg(test)]
    fn new(current: &str, auto: bool, saved: Saved) -> Self {
        Self::resume(current, auto, saved, None)
    }

    /// `previous`: what [`report_previous_update`] already took out of
    /// `saved`. Anything still pending is taken here.
    fn resume(
        current: &str,
        auto: bool,
        saved: Saved,
        previous: Option<(String, Previous)>,
    ) -> Self {
        let mut state = Self {
            current: current.into(),
            auto,
            beta_updates: is_beta(current),
            beta_problem: None,
            manual_check: false,
            saved,
            chosen: None,
            phase: Phase::Idle,
            check: CheckStatus::NotChecked,
            updated: false,
            updated_from: None,
            incomplete: None,
            idle_since: None,
            force: false,
            streaming: false,
            close: false,
            recheck: false,
            reopened: false,
            then_close: false,
            words: WindowWords::default(),
            gate: Gate::default(),
        };
        if state.saved.rollout_id.is_none() {
            let mut random = [0u8; 16];
            if getrandom::fill(&mut random).is_ok() {
                state.saved.rollout_id = Some(hex(&random));
            }
        }
        // A previous run started Setup. The relaunched version tells us how it went.
        match previous.or_else(|| take_pending(current, &mut state.saved)) {
            Some((from, Previous::Updated)) => {
                state.updated = true;
                state.updated_from = Some(from);
            }
            Some((from, Previous::Incomplete(left_out))) => {
                state.incomplete = Some(left_out);
                state.updated_from = Some(from);
            }
            Some((_, Previous::Failed(failure))) => state.phase = Phase::Failed(failure),
            None => {}
        }
        state
    }

    /// The saved release would be offered, but its check is older than
    /// [`RECHECK_OFFER`]: check again before offering it.
    fn offer_is_stale(&self, now: u64) -> bool {
        self.auto
            && self.available().is_some()
            && self
                .saved
                .checked_at
                .is_none_or(|last| now.saturating_sub(last) >= RECHECK_OFFER || last > now)
    }

    /// The newer of the stable release and, for whoever gets Betas, the Beta,
    /// if it is newer than this version.
    fn available(&self) -> Option<&Release> {
        let stable = self
            .saved
            .latest
            .as_ref()
            .filter(|latest| newer_stable(&latest.version, &self.current).is_some());
        let beta = self.saved.beta.as_ref().filter(|beta| {
            self.beta_updates && beta.is_beta() && newer(&beta.version, &self.current)
        });
        match (stable, beta) {
            (Some(stable), Some(beta)) if newer(&beta.version, &stable.version) => Some(beta),
            (stable, beta) => stable.or(beta),
        }
    }

    /// The Beta channel's answer, taken before [`Self::finish_check`] of the
    /// same check. Offline, the saved Beta stays; a Beta that fails its
    /// checks, or is older than one verified before, is not offered, and
    /// neither is the one saved before it.
    fn finish_beta(&mut self, result: Result<Release, UpdateError>) {
        self.beta_problem = None;
        match result {
            Ok(release) => match &self.saved.beta_highest {
                Some(highest) if newer(highest, &release.version) => {
                    self.beta_problem = Some(CheckProblem::Verification);
                    self.saved.beta = None;
                }
                _ => {
                    self.saved.beta_highest = Some(release.version.clone());
                    self.saved.beta = Some(release);
                }
            },
            // Nothing is wrong on this PC and there is nothing to try.
            Err(UpdateError::NotOffered) => {
                tracing::info!("The newest Beta isn't offered yet");
                self.saved.beta = None;
            }
            Err(error) => {
                self.beta_problem = Some(CheckProblem::of(&error));
                if !matches!(error, UpdateError::Request(_) | UpdateError::Network(_)) {
                    self.saved.beta = None;
                }
            }
        }
    }

    /// A separate look at the Beta alone, just before an install. In a
    /// combined check, finish_check reports both answers in the same line.
    fn recheck_beta(&mut self, result: Result<Release, UpdateError>) {
        self.finish_beta(result);
        if let Some(reason) = self.beta_problem.take() {
            tracing::warn!(?reason, "Beta check failed");
        }
    }

    /// The available release is staged and this install's turn has not come:
    /// automatic checks don't announce it yet. Asking always shows it.
    fn held_back(&self, now: u64) -> bool {
        let (Some(release), Some(id)) = (self.available(), &self.saved.rollout_id) else {
            return false;
        };
        !self.manual_check
            && self.saved.rollout_reached.as_ref() != Some(&release.version)
            && release
                .rollout
                .is_some_and(|rollout| !rollout.shows(id, &release.version, now))
    }

    /// Remember that this install's turn came for the available staged
    /// release, so its prompt doesn't go away again.
    fn reach_rollout(&mut self, now: u64) {
        let (Some(release), Some(id)) = (self.available(), &self.saved.rollout_id) else {
            return;
        };
        let reached = release
            .rollout
            .is_some_and(|rollout| rollout.shows(id, &release.version, now));
        if reached && self.saved.rollout_reached.as_ref() != Some(&release.version) {
            self.saved.rollout_reached = Some(release.version.clone());
        }
    }

    /// Whether to check at launch. A saved release that would be offered
    /// waits for that check, unless the last check is only minutes old.
    fn launch_check(&mut self, now: u64) -> bool {
        self.recheck = self.offer_is_stale(now);
        self.recheck || self.due(now, STARTUP_INTERVAL)
    }

    fn due(&self, now: u64, interval: u64) -> bool {
        self.auto
            && self
                .saved
                .checked_at
                .is_none_or(|last| now.saturating_sub(last) >= interval || last > now)
    }

    fn begin_check(&mut self, manual: bool) {
        self.manual_check |= manual;
        self.check = CheckStatus::Checking;
    }

    fn finish_check(&mut self, now: u64, manual: bool, result: Result<Release, UpdateError>) {
        // Failures count too, so an offline PC is not asked again every launch.
        self.saved.checked_at = Some(now);
        // Offline, the saved release is offered as before.
        self.recheck = false;
        let beta = self.beta_problem.take().filter(|_| self.beta_updates);
        match result {
            Ok(release) => {
                self.saved.latest = Some(release);
                self.check = if let Some(reason) = beta {
                    tracing::warn!(?reason, "Beta check failed");
                    CheckStatus::Failed(reason)
                } else if let Some(release) = self.available() {
                    tracing::info!(version = %release.version, manual, "Update available");
                    CheckStatus::Available
                } else {
                    tracing::info!(manual, "Update check found no newer version");
                    CheckStatus::UpToDate
                };
            }
            Err(error) => {
                let reason = CheckProblem::of(&error);
                if let Some(beta) = beta {
                    tracing::warn!(?reason, ?beta, "Update check failed");
                } else {
                    tracing::warn!(?reason, "Update check failed");
                }
                self.check = CheckStatus::Failed(reason);
            }
        }
        if manual {
            // Asking explicitly overrides an earlier "Later".
            self.reopened = true;
        } else {
            self.reach_rollout(now);
        }
    }

    /// Later is about whatever comes meanwhile too, except the last one: that
    /// is about its version, and a newer one is offered a month later.
    fn snoozed(&self, now: u64) -> bool {
        let (Some((version, at)), Some(latest)) = (&self.saved.later, self.available()) else {
            return false;
        };
        // Also for a clock that was set back since.
        let since = now.abs_diff(*at);
        let quiet = self.saved.laters > 2 && *version == latest.version;
        let pause = LATERS[usize::from(self.saved.laters.clamp(1, 2)) - 1];
        !self.reopened && (quiet || since < pause)
    }

    /// The offer is gone for good, but for the small "Update" at the top.
    fn quiet(&self, now: u64) -> bool {
        self.phase == Phase::Idle
            && self.saved.laters > 2
            && self.snoozed(now)
            && self.auto
            && !self.recheck
            && !self.held_back(now)
    }

    pub fn notice(&self, now: u64) -> Option<Notice> {
        match &self.phase {
            Phase::Queued(_) => return Some(Notice::Queued),
            Phase::Downloading { received, total } => {
                let fraction = (*total > 0).then(|| *received as f32 / *total as f32);
                return Some(Notice::Downloading(fraction));
            }
            Phase::Ready(_) | Phase::Installing => return Some(Notice::Installing),
            Phase::Failed(failure) => return Some(Notice::Failed(*failure)),
            Phase::Idle => {}
        }
        if let Some(left_out) = self.incomplete {
            return Some(Notice::Incomplete(left_out));
        }
        if self.updated {
            return Some(Notice::Updated);
        }
        let release = self.available()?;
        ((self.auto || self.manual_check)
            && !self.recheck
            && !self.snoozed(now)
            && !self.held_back(now))
        .then(|| Notice::Available(release.version.clone()))
    }

    /// Whether to ask about the update now that the window closes, once per
    /// version: it is offered, and nothing would be cut short.
    fn asks_at_close(&mut self, now: u64) -> bool {
        let Some(Notice::Available(version)) = self.notice(now) else {
            return false;
        };
        !self.streaming
            && self.saved.asked_at_close.replace(version.clone()).as_ref() != Some(&version)
    }

    /// The user wants none of what the line says now. When an update is
    /// offered again.
    fn later(&mut self, now: u64) -> Option<Again> {
        let ended = std::mem::take(&mut self.updated) | self.incomplete.take().is_some();
        if matches!(self.phase, Phase::Failed(_)) {
            self.phase = Phase::Idle;
        } else if ended {
            return None;
        }
        let version = self.available()?.version.clone();
        // Another version than last time is asked about once more at least.
        let same = matches!(&self.saved.later, Some((last, _)) if *last == version);
        let most = if same { 3 } else { 2 };
        self.saved.laters = (self.saved.laters + 1).min(most);
        self.saved.later = Some((version, now));
        self.reopened = false;
        Some(match self.saved.laters {
            1 => Again::InAWeek,
            2 => Again::InAMonth,
            _ => Again::Never,
        })
    }

    /// The launch check of a saved release has not answered yet. Until it
    /// does, nothing starts an update: the release may have been taken back.
    fn rechecking(&self) -> bool {
        self.recheck
    }

    /// The user chose Update now (or Try again). It goes ahead at once: the
    /// download first, then a stream that runs is ended.
    fn update_now(&mut self) -> Option<Command> {
        if !matches!(self.phase, Phase::Idle | Phase::Failed(_)) || self.recheck {
            return None;
        }
        let command = self.download_offered();
        // An iPad that connects from now on is not cut off.
        self.force = self.streaming;
        tracing::info!(
            version = %self.chosen.as_ref().map_or("none", |release| &release.version),
            streaming = self.streaming,
            "Update now clicked"
        );
        command
    }

    /// The user chose When I'm done: it waits for the stream to end.
    fn when_done(&mut self) {
        if !matches!(self.phase, Phase::Idle | Phase::Failed(_)) || self.recheck {
            return;
        }
        self.chosen = self.available().cloned();
        if self.chosen.is_some() {
            tracing::info!("Update after the stream chosen");
            self.phase = Phase::Queued(None);
            self.idle_since = None;
            self.force = false;
        }
    }

    /// The user chose Update and close.
    fn update_and_close(&mut self) -> Option<Command> {
        let command = self.update_now();
        self.then_close = command.is_some();
        command
    }

    /// Downloads the release offered now, or goes back to offering nothing.
    fn download_offered(&mut self) -> Option<Command> {
        self.chosen = self.available().cloned();
        self.phase = if self.chosen.is_some() {
            Phase::Downloading {
                received: 0,
                total: 0,
            }
        } else {
            Phase::Idle
        };
        self.chosen.clone().map(Command::Download)
    }

    /// Downloads the release that was queued, if it is still offered.
    fn download_chosen(&mut self) -> Option<Command> {
        let release = self.chosen.clone()?;
        if !self.still_offered(&release) {
            return None;
        }
        self.phase = Phase::Downloading {
            received: 0,
            total: 0,
        };
        Some(Command::Download(release))
    }

    /// Whether `release` is still the one offered. A check may have replaced
    /// it since the user chose it: then the update stops, and the window
    /// offers the new answer, if it names a newer version.
    fn still_offered(&mut self, release: &Release) -> bool {
        let offered = self.available().is_some_and(|latest| {
            (&latest.version, &latest.installer, &latest.sha256)
                == (&release.version, &release.installer, &release.sha256)
        });
        if !offered {
            tracing::info!(
                version = %release.version,
                offered = ?self.available().map(|latest| &latest.version),
                "Update stopped: the website now offers another release"
            );
            self.chosen = None;
            self.phase = Phase::Idle;
            // Update and close closes also when the update came to nothing.
            self.close = std::mem::take(&mut self.then_close);
        }
        offered
    }

    /// The worker is about to download `release`.
    fn download_starts(&mut self, release: &Release) -> bool {
        matches!(self.phase, Phase::Downloading { .. }) && self.still_offered(release)
    }

    /// "Update now" again while a stream runs: the user accepts the disconnect.
    fn force_now(&mut self) -> Option<Command> {
        tracing::info!("Stop and update clicked");
        self.force = true;
        self.idle_since = None;
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Queued(Some(path)) => {
                self.phase = Phase::Ready(path);
                None
            }
            Phase::Queued(None) => self.download_chosen(),
            other => {
                self.phase = other;
                None
            }
        }
    }

    fn cancel(&mut self) {
        if matches!(self.phase, Phase::Queued(_) | Phase::Downloading { .. }) {
            self.phase = Phase::Idle;
            self.then_close = false;
        }
    }

    /// Called every frame. Starts a queued update once streaming has stopped.
    fn tick(&mut self, streaming: bool, now: Instant) -> Option<Command> {
        self.streaming = streaming;
        if !matches!(self.phase, Phase::Queued(_)) {
            return None;
        }
        if streaming {
            self.idle_since = None;
            return None;
        }
        let since = *self.idle_since.get_or_insert(now);
        if now.duration_since(since) < STREAM_IDLE {
            return None;
        }
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Queued(Some(path)) => {
                self.phase = Phase::Ready(path);
                None
            }
            _ => self.download_chosen(),
        }
    }

    /// Whether the download goes on.
    fn progress(&mut self, received: u64, total: u64) -> bool {
        let wanted = matches!(self.phase, Phase::Downloading { .. });
        if wanted {
            self.phase = Phase::Downloading { received, total };
        }
        wanted
    }

    fn download_finished(&mut self, result: Result<PathBuf, UpdateError>) {
        if !matches!(self.phase, Phase::Downloading { .. }) {
            // Cancelled meanwhile.
            return;
        }
        self.phase = match result {
            Ok(path) => Phase::Ready(path),
            Err(error) => {
                tracing::warn!(%error, "Update download failed");
                self.close = self.then_close;
                Phase::Failed((&error).into())
            }
        };
    }

    /// Hands the installer to the GUI unless a stream would be cut. While a
    /// restart hands over it stays ready: if the restart works this copy
    /// closes, and if not the update goes ahead.
    fn take_ready(&mut self, streaming: bool) -> Option<Command> {
        let Phase::Ready(path) = &self.phase else {
            return None;
        };
        if streaming && !self.force {
            self.phase = Phase::Queued(Some(path.clone()));
            self.idle_since = None;
            return None;
        }
        let path = path.clone();
        let release = self.chosen.clone()?;
        if !self.still_offered(&release) {
            return None;
        }
        self.gate.claim(Handoff::Update).ok()?;
        self.phase = Phase::Installing;
        self.saved.pending = Some((self.current.clone(), release.version.clone()));
        self.saved.pending_result = path
            .parent()
            .map(|dir| dir.join(eternal_updater::RESULT_FILE));
        let mut words = self.words.clone();
        words.stays_closed = self.then_close;
        Some(Command::Install(path, release, Box::new(words)))
    }

    /// A stream started before the handoff: wait for it again, keeping the
    /// verified download, and don't report an update as pending.
    fn requeue(&mut self, path: PathBuf) {
        if self.phase == Phase::Installing {
            self.phase = Phase::Queued(Some(path));
            self.idle_since = None;
            self.saved.pending = None;
            self.saved.pending_result = None;
            self.gate.release(Handoff::Update);
        }
    }

    /// The helper said `ready`.
    fn install_started(&mut self) {
        if self.phase == Phase::Installing {
            self.close = true;
        }
    }

    fn install_failed(&mut self, error: &UpdateError) {
        tracing::warn!(%error, "Could not start the update");
        self.close = self.then_close;
        self.saved.pending = None;
        self.saved.pending_result = None;
        self.phase = Phase::Failed(error.into());
        self.gate.release(Handoff::Update);
    }
}

// ── An older iPad app ───────────────────────────────────────────────────────

/// A connected iPad whose app is older than 0.3.2: it streams, but it can't
/// tell its user about updates, so the PC does.
pub fn ipad_app_out_of_date(feature_caps: u16) -> bool {
    feature_caps & eternal_wire::v2::control::FEATURE_CHECKS_UPDATES == 0
}

/// Title and body of the PC's notice for [`ipad_app_out_of_date`].
pub const IPAD_OUT_OF_DATE: (&str, &str) = (
    "Your iPad app is out of date",
    "Update it on your iPad, and you get everything new.",
);

// ── Version mismatch ────────────────────────────────────────────────────────

/// Which side must update when an iPad cannot connect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OlderSide {
    Pc,
    Ipad,
}

/// The protocol versions this host speaks.
const PROTOCOL: std::ops::RangeInclusive<u8> = 2..=2;

/// Compares an iPad's advertised protocol range with ours.
pub fn older_side(ipad_min: u8, ipad_max: u8) -> Option<OlderSide> {
    if ipad_max < *PROTOCOL.start() {
        Some(OlderSide::Ipad)
    } else if ipad_min > *PROTOCOL.end() {
        Some(OlderSide::Pc)
    } else {
        None
    }
}

const MISMATCH_SHOWN: Duration = Duration::from_secs(10 * 60);

/// The last failed connection caused by a version difference.
#[derive(Default)]
pub struct MismatchLog(Mutex<Option<(OlderSide, Instant)>>);

impl MismatchLog {
    fn note_protocol(&self, ipad_min: u8, ipad_max: u8) {
        if let Some(side) = older_side(ipad_min, ipad_max) {
            *self.0.lock() = Some((side, Instant::now()));
        }
    }

    fn note_legacy(&self) {
        *self.0.lock() = Some((OlderSide::Ipad, Instant::now()));
    }

    fn recent(&self) -> Option<OlderSide> {
        let mut mismatch = self.0.lock();
        if mismatch.is_some_and(|(_, at)| at.elapsed() > MISMATCH_SHOWN) {
            *mismatch = None;
        }
        mismatch.map(|(side, _)| side)
    }

    fn clear(&self) {
        *self.0.lock() = None;
    }
}

static MISMATCH: MismatchLog = MismatchLog(parking_lot::const_mutex(None));

/// Called by the session when a HELLO2 asks for protocols we don't speak.
pub fn note_ipad_protocol(ipad_min: u8, ipad_max: u8) {
    MISMATCH.note_protocol(ipad_min, ipad_max);
}

/// Called when a v0.1.x iPad app sends its legacy hello.
pub fn note_legacy_ipad() {
    MISMATCH.note_legacy();
}

pub fn recent_mismatch() -> Option<OlderSide> {
    MISMATCH.recent()
}

pub fn clear_mismatch() {
    MISMATCH.clear();
}

/// Title and body for the PC's notice about a mismatch.
pub fn mismatch_text(side: OlderSide) -> (&'static str, &'static str) {
    match side {
        OlderSide::Pc => (
            tr("Update this PC to connect your iPad"),
            tr("The iPad app is newer than EternalMonitor on this PC, so they can't connect. Click Update now."),
        ),
        OlderSide::Ipad => (
            tr("Update the iPad app to connect"),
            tr("The iPad app is older than EternalMonitor on this PC, so they can't connect. On the iPad, update EternalMonitor in the App Store, or in TestFlight if you're in the Beta."),
        ),
    }
}

// ── The worker and the GUI handle ───────────────────────────────────────────

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn state_path() -> Option<PathBuf> {
    crate::settings::app_data_dir().map(|dir| dir.join("update-state.json"))
}

/// Installers go under local (not roaming) app data.
fn download_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(crate::build_identity::NAME)
        .join("updates")
}

fn load(path: Option<&Path>) -> Saved {
    path.and_then(|path| std::fs::read(path).ok())
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

fn save(path: Option<&Path>, saved: &Saved) {
    let Some(path) = path else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(data) = serde_json::to_vec_pretty(saved) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, data).is_ok() {
            let _ = std::fs::rename(tmp, path);
        }
    }
}

/// Applies `change` and writes the file only if the saved part changed: the
/// GUI calls in every frame.
fn changing<T>(
    state: &Mutex<State>,
    path: Option<&Path>,
    change: impl FnOnce(&mut State) -> T,
) -> T {
    let mut state = state.lock();
    let before = state.saved.clone();
    let result = change(&mut state);
    if state.saved != before {
        save(path, &state.saved);
    }
    result
}

/// Debug builds only: `ETERNAL_UPDATE_HANDOFF_PAUSE_MS=before,after` widens
/// the handoff so end-to-end tests can connect an iPad just before or just
/// after it starts. Release builds never pause.
fn handoff_pause() -> (Duration, Duration) {
    if !cfg!(debug_assertions) {
        return (Duration::ZERO, Duration::ZERO);
    }
    let value = std::env::var("ETERNAL_UPDATE_HANDOFF_PAUSE_MS").unwrap_or_default();
    let mut parts = value
        .split(',')
        .map(|part| part.trim().parse::<u64>().unwrap_or(0));
    let before = parts.next().unwrap_or(0).min(60_000);
    let after = parts.next().unwrap_or(0).min(60_000);
    (Duration::from_millis(before), Duration::from_millis(after))
}

/// Called when something changed.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// The streaming session, shared with transport. The update handoff is
/// decided under its lock so a client can't start streaming in between.
pub type SharedSession = Arc<Mutex<crate::transport::session::Session>>;

/// The worker of the updater that runs.
static WORKER: Mutex<Option<mpsc::Sender<Command>>> = parking_lot::const_mutex(None);

/// The cable is about to take an iPad its own way: has that been turned off
/// for everyone meanwhile? The worker looks, if the last look is old and the
/// user lets it check by itself. Nobody waits for the answer.
pub fn settings_wanted() {
    if let Some(worker) = &*WORKER.lock() {
        let _ = worker.send(Command::Settings);
    }
}

pub struct Updater {
    state: Arc<Mutex<State>>,
    path: Option<PathBuf>,
    tx: mpsc::Sender<Command>,
    in_place: bool,
}

/// Debug builds: whether the GUI tests are holding update checks. A held
/// check waits before its request, so the request's 10 s timeout starts
/// only once a test is ready for the answer.
#[cfg(debug_assertions)]
static CHECKS_HELD: (parking_lot::Mutex<bool>, parking_lot::Condvar) =
    (parking_lot::const_mutex(false), parking_lot::Condvar::new());

/// Debug builds only: holds update checks before their request, or lets
/// them go.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn hold_checks(hold: bool) {
    *CHECKS_HELD.0.lock() = hold;
    CHECKS_HELD.1.notify_all();
}

fn wait_while_checks_held() {
    #[cfg(debug_assertions)]
    {
        let mut held = CHECKS_HELD.0.lock();
        while *held {
            CHECKS_HELD.1.wait(&mut held);
        }
    }
}

impl Updater {
    /// `gate` is the process's handoff gate, shared with the window's
    /// restart. `beta`: Betas are offered too (`SettingsFile::gets_betas`).
    pub fn start(auto: bool, beta: bool, session: SharedSession, gate: Gate, wake: Wake) -> Self {
        let path = state_path();
        let saved = load(path.as_deref());
        let mut state = State::resume(
            env!("CARGO_PKG_VERSION"),
            auto,
            saved,
            PREVIOUS.lock().take(),
        );
        state.gate = gate;
        state.beta_updates = beta;
        let state = Arc::new(Mutex::new(state));
        save(path.as_deref(), &state.lock().saved);
        let (tx, rx) = mpsc::channel();
        if state.lock().launch_check(now_secs()) {
            let _ = tx.send(Command::Check { manual: false });
        }
        let worker = Worker {
            state: state.clone(),
            path: path.clone(),
            endpoints: Endpoints::from_env(),
            session,
            wake,
        };
        start_worker(&state, || {
            std::thread::Builder::new()
                .name("updates".into())
                .spawn(move || worker.run(rx))
        });
        *WORKER.lock() = Some(tx.clone());
        let in_place = std::env::current_exe()
            .is_ok_and(|exe| installs_in_place(&exe, install_dir().as_deref()));
        Self {
            state,
            path,
            tx,
            in_place,
        }
    }

    /// An updater that never runs: the Mac host's, until it has updates of
    /// its own. There is no worker, so nothing is ever
    /// checked, downloaded or installed, and no state file is read or
    /// written; requests go nowhere. It has nothing to offer: no notice, no
    /// version available.
    pub fn off() -> Self {
        let (tx, _) = mpsc::channel();
        Self {
            state: Arc::new(Mutex::new(State::resume(
                env!("CARGO_PKG_VERSION"),
                false,
                Saved::default(),
                None,
            ))),
            path: None,
            tx,
            in_place: false,
        }
    }

    /// `false` for a copy Setup would not replace: Update now opens the
    /// website instead.
    pub fn installs_in_place(&self) -> bool {
        self.in_place
    }

    /// The newest Beta this PC has verified (see [`State::finish_beta`]).
    pub(crate) fn highest_beta(&self) -> Option<String> {
        self.state.lock().saved.beta_highest.clone()
    }

    pub(crate) fn just_installed(&self) -> bool {
        self.state.lock().updated
    }

    /// The user knows that the update is installed.
    pub(crate) fn told_updated(&self) {
        self.state.lock().updated = false;
    }

    /// The GUI harness uses its cached release without a download worker.
    /// Detach the worker and persistence before simulating a Setup install.
    #[cfg(debug_assertions)]
    pub(crate) fn preview_setup_copy(&mut self) {
        self.tx = mpsc::channel().0;
        self.path = None;
        self.in_place = true;
    }

    #[cfg(debug_assertions)]
    pub(crate) fn preview_download(&self, done: Option<f32>) {
        const TOTAL: u64 = 1000;
        self.state.lock().phase = match done {
            Some(done) => Phase::Downloading {
                received: (done * TOTAL as f32) as u64,
                total: TOTAL,
            },
            None => Phase::Installing,
        };
    }

    fn with<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        changing(&self.state, self.path.as_deref(), change)
    }

    fn send(&self, command: Option<Command>) {
        if let Some(command) = command {
            let _ = self.tx.send(command);
        }
    }

    pub fn notice(&self) -> Option<Notice> {
        self.with(|state| {
            let now = now_secs();
            state.reach_rollout(now);
            state.notice(now)
        })
    }

    /// The version before the update that has just ended.
    pub fn updated_from(&self) -> Option<String> {
        self.state.lock().updated_from.clone()
    }

    /// Whether only the small "Update" at the top offers it.
    pub fn quiet(&self) -> bool {
        self.state.lock().quiet(now_secs())
    }

    /// "Update" at the top was clicked.
    pub fn reopen(&self) {
        self.state.lock().reopened = true;
    }

    /// See [`State::asks_at_close`].
    pub fn asks_at_close(&self) -> bool {
        self.in_place && self.with(|state| state.asks_at_close(now_secs()))
    }

    /// Whether the app closes once the update has started, or can't.
    pub fn then_closes(&self) -> bool {
        self.state.lock().then_close
    }

    /// What the helper's window says from now on.
    pub fn set_words(&self, words: WindowWords) {
        self.state.lock().words = words;
    }

    pub fn check_status(&self) -> CheckStatus {
        self.state.lock().check
    }

    /// See [`State::rechecking`].
    pub fn rechecking(&self) -> bool {
        self.state.lock().rechecking()
    }

    /// What `version` says about itself in `lang`, and in English. The line may
    /// be drawing just as a check finishes: never the words of another release.
    pub fn news_for(&self, version: &str, lang: Lang) -> Option<(News, News)> {
        let state = self.state.lock();
        let release = state
            .available()
            .filter(|release| release.version == version)?;
        let english = release.news.get(Lang::En.code())?;
        let here = release.news.get(lang.code()).unwrap_or(english);
        Some((here.clone(), english.clone()))
    }

    /// An iPad is connected, and an update would cut it off.
    pub fn would_interrupt(&self) -> bool {
        self.in_place && self.state.lock().streaming
    }

    /// A newer version, unless automatic checks are off and nobody asked.
    pub fn available_version(&self) -> Option<String> {
        let state = self.state.lock();
        state
            .available()
            .filter(|_| (state.auto || state.manual_check) && !state.recheck)
            .map(|r| r.version.clone())
    }

    pub fn set_auto(&self, auto: bool) {
        let due = self.with(|state| {
            state.auto = auto;
            state.due(now_secs(), CHECK_INTERVAL)
        });
        if due {
            self.send(Some(Command::Check { manual: false }));
        }
    }

    /// Turning Beta updates on looks for the newest one, also while another
    /// check runs, which may have begun without it.
    pub fn set_beta(&self, beta: bool) {
        self.with(|state| {
            state.beta_updates = beta;
            if beta {
                state.begin_check(true);
            }
        });
        if beta {
            self.send(Some(Command::Check { manual: true }));
        }
    }

    pub fn check_now(&self) {
        let checking = self.with(|state| {
            let busy = state.check == CheckStatus::Checking;
            state.begin_check(true);
            busy
        });
        if !checking {
            self.send(Some(Command::Check { manual: true }));
        }
    }

    pub fn update_now(&self) {
        let command = self.with(State::update_now);
        self.send(command);
    }

    pub fn when_done(&self) {
        self.with(State::when_done);
    }

    pub fn update_and_close(&self) {
        let command = self.with(State::update_and_close);
        self.send(command);
    }

    pub fn force_now(&self) {
        let command = self.with(State::force_now);
        self.send(command);
    }

    pub fn cancel(&self) {
        self.with(State::cancel);
    }

    pub fn later(&self) -> Option<Again> {
        self.with(|state| state.later(now_secs()))
    }

    /// Advances a queued update and hands a ready installer to the worker,
    /// which starts the helper. `true` means close the app now: the helper has
    /// taken over, or Update and close came to nothing. Until then the app
    /// stays open, whatever the helper does.
    pub fn tick(&self, streaming: bool) -> bool {
        let command = self.with(|state| state.tick(streaming, Instant::now()));
        self.send(command);
        let ready = self.with(|state| state.take_ready(streaming));
        self.send(ready);
        self.with(|state| std::mem::take(&mut state.close))
    }
}

/// Without a worker the launch check never answers, so the saved release is
/// offered as it is offline instead of waiting for that check for good.
fn start_worker(
    state: &Mutex<State>,
    spawn: impl FnOnce() -> std::io::Result<std::thread::JoinHandle<()>>,
) {
    if let Err(error) = spawn() {
        tracing::warn!(%error, "Could not start the update worker");
        state.lock().recheck = false;
    }
}

struct Worker {
    state: Arc<Mutex<State>>,
    path: Option<PathBuf>,
    endpoints: Endpoints,
    session: SharedSession,
    wake: Wake,
}

impl Worker {
    fn run(self, rx: mpsc::Receiver<Command>) {
        // Failures count too: offline, each iPad would ask again.
        let mut settings_read = None;
        loop {
            let command = match rx.recv_timeout(Duration::from_secs(30 * 60)) {
                Ok(Command::Settings) | Err(mpsc::RecvTimeoutError::Timeout)
                    if self.state.lock().due(now_secs(), CHECK_INTERVAL) =>
                {
                    Command::Check { manual: false }
                }
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            match command {
                Command::Check { manual } => {
                    let beta = {
                        let mut state = self.state.lock();
                        state.begin_check(manual);
                        state.beta_updates
                    };
                    (self.wake)();
                    wait_while_checks_held();
                    let beta = beta.then(|| fetch_beta(&self.endpoints));
                    let result = (self.read_manifest())
                        .and_then(|data| parse_manifest(&data, &self.endpoints));
                    self.update(|state| {
                        if let Some(beta) = beta {
                            state.finish_beta(beta);
                        }
                        state.finish_check(now_secs(), manual, result)
                    });
                    (self.wake)();
                }
                Command::Settings => {
                    let now = now_secs();
                    let old = |read: u64| now.saturating_sub(read) >= SETTINGS_INTERVAL;
                    if settings_read.is_none_or(old)
                        && self.state.lock().due(now, SETTINGS_INTERVAL)
                    {
                        settings_read = Some(now);
                        wait_while_checks_held();
                        if let Err(error) = self.read_manifest() {
                            tracing::info!(?error, "Could not read the settings again");
                        }
                    }
                }
                Command::Download(release) => {
                    // A Beta published since the check replaces the offer
                    // here, rather than failing the download's hash check.
                    if release.is_beta() {
                        let latest = fetch_beta(&self.endpoints);
                        self.update(|state| state.recheck_beta(latest));
                    }
                    if !self.update(|state| state.download_starts(&release)) {
                        (self.wake)();
                        continue;
                    }
                    let state = self.state.clone();
                    let wake = self.wake.clone();
                    let mut last = Instant::now();
                    let result = download(
                        &self.endpoints,
                        &release,
                        &download_dir(),
                        |received, total| {
                            let wanted = state.lock().progress(received, total);
                            if last.elapsed() > Duration::from_millis(100) {
                                last = Instant::now();
                                wake();
                            }
                            wanted
                        },
                    );
                    self.update(|state| state.download_finished(result));
                    (self.wake)();
                }
                Command::Install(path, release, words) => {
                    self.install(&path, &release, &words);
                    (self.wake)();
                }
            }
        }
    }

    fn read_manifest(&self) -> Result<Vec<u8>, UpdateError> {
        let data = get_json(&self.endpoints.manifest, "application/json")?;
        // Per-PC settings apply from the next app run, all but one.
        crate::remote_config::save_fetched(&data);
        Ok(data)
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        changing(&self.state, self.path.as_deref(), change)
    }

    /// Hands over to the helper. Under the session lock: either a client is
    /// already streaming (go back to waiting, unless the user chose Stop and
    /// update, which ends that stream), or new clients are refused until the
    /// host closes or the handoff fails.
    fn install(&self, path: &Path, release: &Release, words: &WindowWords) {
        let (before, after) = handoff_pause();
        std::thread::sleep(before);
        // Read on its own: the update state is never locked inside the session.
        let stop_stream = self.state.lock().force;
        let started = {
            let mut session = self.session.lock();
            session.begin_update(stop_stream)
        };
        std::thread::sleep(if started { after } else { Duration::ZERO });
        if !started {
            tracing::info!(
                "An iPad connected before the update started; waiting for the stream to stop"
            );
            self.update(|state| state.requeue(path.to_path_buf()));
            return;
        }
        match start_install(path, release, words) {
            Ok(()) => {
                tracing::info!(version = %release.version, "Update helper took over; closing");
                self.update(State::install_started);
            }
            Err(error) => {
                self.session.lock().end_update();
                self.update(|state| state.install_failed(&error));
            }
        }
    }
}

#[cfg(test)]
mod tests;
