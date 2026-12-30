use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use super::*;

const SHA: &str = "b276602bd54a0eec9459b9f6d91f67669fa533600d47456f30cabb36449cf0a5";

fn manifest(version: &str, installer: &str, sha256: &str) -> Vec<u8> {
    serde_json::json!({
        "schema": 1,
        "windows": { "version": version, "installer": installer, "sha256": sha256 },
        "ipad": { "version": version, "build": 170, "testflight": "https://testflight.apple.com/join/ppc9QfXc" },
        "future_field": true
    })
    .to_string()
    .into_bytes()
}

fn production_installer(version: &str) -> String {
    format!("https://github.com/sidebandstudio/EternalMonitor/releases/download/v{version}/EternalMonitor-Setup.exe")
}

fn release(version: &str) -> Release {
    Release {
        version: version.into(),
        installer: production_installer(version),
        sha256: SHA.into(),
        news: BTreeMap::new(),
        rollout: None,
    }
}

#[test]
fn versions_compare_as_semver_and_ignore_previews_build_metadata_and_garbage() {
    assert_eq!(newer_stable("v1.10.0", "1.9.9"), Some("1.10.0".into()));
    assert_eq!(newer_stable("0.3.2", "0.3.1"), Some("0.3.2".into()));
    // A preview build is older than its stable release.
    assert_eq!(newer_stable("v0.3.0", "0.3.0-rc.1"), Some("0.3.0".into()));
    // Build metadata does not make a version newer.
    assert_eq!(newer_stable("0.3.1+ci.9", "0.3.1"), None);
    assert_eq!(
        newer_stable("0.3.2+ci.9", "0.3.1+local"),
        Some("0.3.2".into())
    );
    for candidate in [
        "v0.3.0",
        "v0.2.0",
        "v0.4.0-rc.1",
        "v0.4",
        "0.4.0.1",
        "",
        "https://example.com",
        "garbage",
    ] {
        assert_eq!(newer_stable(candidate, "0.3.0"), None, "{candidate}");
    }
    assert_eq!(newer_stable("0.4.0", "not a version"), None);
}

/// The stable comparison never names a Beta; a Beta build reads the Beta
/// channel separately (see the Beta channel tests at the end).
#[test]
fn newer_stable_never_names_a_beta_and_a_beta_gets_the_next_stable_release() {
    // scripts/nightly.py versions the nightly Beta channel <next>-beta.<YYYYMMDD>.<run>.
    let beta = "0.3.4-beta.20261030.12";
    assert_eq!(newer_stable(beta, "0.3.3"), None);
    assert_eq!(newer_stable(&format!("v{beta}"), "0.3.3"), None);
    assert_eq!(newer_stable("0.3.3", beta), None);
    assert_eq!(newer_stable("0.3.4", beta), Some("0.3.4".into()));
    assert_eq!(newer_stable("0.3.4", "0.3.4-beta.1"), Some("0.3.4".into()));
    // Dated builds sort above the hand-made 0.3.4-beta.1, below 0.3.4.
    let parse = |v: &str| semver::Version::parse(v).unwrap();
    assert!(parse("0.3.4-beta.1") < parse(beta));
    assert!(parse(beta) < parse("0.3.4-beta.20261031.13"));
    assert!(parse(beta) < parse("0.3.4"));
}

#[test]
fn manifest_must_name_a_stable_github_installer_with_a_sha256() {
    let endpoints = Endpoints::production();
    let parsed = parse_manifest(
        &manifest("0.3.2", &production_installer("0.3.2"), &SHA.to_uppercase()),
        &endpoints,
    )
    .unwrap();
    assert_eq!(parsed, release("0.3.2"), "hash is normalised to lowercase");

    let bad = [
        manifest("0.3.2-rc.1", &production_installer("0.3.2-rc.1"), SHA),
        manifest("0.3.2+build", &production_installer("0.3.2+build"), SHA),
        manifest("0.3", &production_installer("0.3"), SHA),
        manifest("0.3.2", &production_installer("0.3.1"), SHA),
        manifest("0.3.2", "https://evil.example/EternalMonitor-Setup.exe", SHA),
        manifest(
            "0.3.2",
            "http://github.com/sidebandstudio/EternalMonitor/releases/download/v0.3.2/EternalMonitor-Setup.exe",
            SHA,
        ),
        manifest("0.3.2", &production_installer("0.3.2"), ""),
        manifest("0.3.2", &production_installer("0.3.2"), &SHA[..63]),
        manifest("0.3.2", &production_installer("0.3.2"), &SHA.replace('b', "g")),
        br#"{"schema":2,"windows":{"version":"0.3.2","installer":"x","sha256":"y"}}"#.to_vec(),
        br#"{"schema":1,"ipad":{"version":"0.3.2","build":170}}"#.to_vec(),
        b"<html>not json</html>".to_vec(),
    ];
    for data in bad {
        assert!(
            matches!(
                parse_manifest(&data, &endpoints),
                Err(UpdateError::BadManifest(_))
            ),
            "{}",
            String::from_utf8_lossy(&data)
        );
    }
}

/// `news` is optional and read leniently: what can't be shown is left out,
/// and the update itself is offered in any case.
#[test]
fn manifest_reads_what_the_release_says_about_itself() {
    let endpoints = Endpoints::production();
    let with = |windows: serde_json::Value| {
        let mut entry = serde_json::json!({
            "version": "0.3.2",
            "installer": production_installer("0.3.2"),
            "sha256": SHA,
        });
        for (key, value) in windows.as_object().unwrap() {
            entry[key] = value.clone();
        }
        let data = serde_json::json!({ "schema": 1, "windows": entry, "ipad": { "later": 1 } });
        parse_manifest(data.to_string().as_bytes(), &endpoints).unwrap()
    };
    // Unknown fields, and those only older versions read, are ignored.
    let plain = with(serde_json::json!({ "size": 9, "note": "Fixes it.", "recommended": true }));
    assert_eq!(plain, release("0.3.2"));
    let told = with(serde_json::json!({ "news": {
        "en": { "reason": "  Write with the Pencil. ", "things": [
            ["new", "Write with the Pencil"], ["fixed", "Sound comes back"],
            ["other", "x"], ["new", 7], ["new"], "new", ["better", "Two\nlines"],
        ] },
        "de": { "reason": "Schreib mit dem Pencil." },
        "ja": { "things": [] },
        "tlh": { "reason": "Qapla'" },
    } }));
    let english = &told.news["en"];
    assert_eq!(english.reason, "Write with the Pencil.");
    assert_eq!(
        english.things,
        [
            (Kind::New, "Write with the Pencil".to_string()),
            (Kind::Fixed, "Sound comes back".to_string()),
        ]
    );
    assert_eq!(told.news.keys().collect::<Vec<_>>(), ["de", "en"]);

    for bad in [
        "",
        "   ",
        "Two\nlines",
        // Separators and invisible format characters.
        "Two\u{2028}lines",
        "Two\u{2029}paragraphs",
        "Zero\u{200B}width",
        "Reversed \u{202E}text",
        "Soft\u{00AD}hyphen",
        "\u{FEFF}Sound comes back.",
        "Bell\u{7}",
        &"x".repeat(201),
    ] {
        let news = serde_json::json!({ "news": { "en": { "reason": bad } } });
        assert_eq!(with(news), release("0.3.2"), "{bad:?}");
    }
    for bad in [
        serde_json::json!(null),
        serde_json::json!("soon"),
        serde_json::json!(["en"]),
        serde_json::json!({ "en": "soon" }),
        serde_json::json!({ "en": { "reason": 7 } }),
    ] {
        assert_eq!(
            with(serde_json::json!({ "news": bad })),
            release("0.3.2"),
            "{bad}"
        );
    }
}

/// `update-state.json` as the versions before wrote it still loads, and its
/// Later counts as the first one.
#[test]
fn saved_state_of_older_versions_still_loads() {
    let old = |later: serde_json::Value| {
        let old = serde_json::json!({
            "checked_at": 10,
            "latest": {
                "version": "0.3.3",
                "installer": production_installer("0.3.3"),
                "sha256": SHA,
                "recommended": true,
                "note": "Fixes it.",
            },
            "later": later,
            "notified": "0.3.3",
            "popup": ["0.3.3", 10],
            "beta_notified": 10,
            "pending": null,
        });
        serde_json::from_value::<Saved>(old).unwrap()
    };
    let saved = old(serde_json::json!(null));
    assert_eq!(saved.latest, Some(release("0.3.3")));
    assert!(state(saved).notice(11).is_some());
    let waited = state(old(serde_json::json!(["0.3.3", 10])));
    assert_eq!(waited.notice(10 + 7 * DAY - 1), None);
    assert!(waited.notice(10 + 7 * DAY).is_some());
}

/// What each version saved (`tests/fixtures/old`) is still there after this
/// one saved it, but for what only its old notices needed.
#[test]
fn saved_state_of_every_version_is_kept() {
    use serde_json::Value;
    fn without_the_old_notices(state: &Value) -> Value {
        let mut state = state.clone();
        for gone in ["notified", "popup", "beta_notified"] {
            state.as_object_mut().unwrap().remove(gone);
        }
        for release in ["latest", "beta"] {
            if let Some(release) = state.get_mut(release).and_then(Value::as_object_mut) {
                release.remove("recommended");
                release.remove("note");
            }
        }
        state
    }
    /// All of `old` is in `new`, which may have more.
    fn is_in(old: &Value, new: &Value) -> bool {
        match (old, new) {
            (Value::Object(old), Value::Object(new)) => old
                .iter()
                .all(|(key, old)| new.get(key).is_some_and(|new| is_in(old, new))),
            _ => old == new,
        }
    }
    let dir = std::env::temp_dir().join(format!("eternal-old-updates-{}", std::process::id()));
    let mine = dir.join("update-state.json");
    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/old");
    let mut versions = 0;
    for version in std::fs::read_dir(old).unwrap() {
        let file = version.unwrap().path().join("changed/update-state.json");
        let read = |path: &Path| std::fs::read(path).ok();
        let Some(before) = read(&file) else {
            continue; // Before updates came through the app.
        };
        save(Some(&mine), &load(Some(&file)));
        let before: Value = serde_json::from_slice(&before).unwrap();
        let after: Value = serde_json::from_slice(&read(&mine).unwrap()).unwrap();
        assert!(
            is_in(&without_the_old_notices(&before), &after),
            "{}: {after:#}",
            file.display()
        );
        versions += 1;
    }
    assert!(versions >= 8, "{versions}");
    std::fs::remove_dir_all(dir).unwrap();
}

fn github(tag: &str, body: &str, url: &str, size: u64, extra: serde_json::Value) -> Vec<u8> {
    let mut asset = serde_json::json!({
        "name": "EternalMonitor-Setup.exe", "size": size, "browser_download_url": url
    });
    if let Some(digest) = extra.get("digest") {
        asset["digest"] = digest.clone();
    }
    serde_json::json!({
        "tag_name": tag,
        "draft": extra.get("draft").cloned().unwrap_or(false.into()),
        "prerelease": extra.get("prerelease").cloned().unwrap_or(false.into()),
        "body": body,
        "assets": [asset],
    })
    .to_string()
    .into_bytes()
}

fn body(sha: &str) -> String {
    format!("EternalMonitor v0.3.2\n\n**EternalMonitor-Setup.exe SHA-256:**\n```\n{sha}\n```")
}

#[test]
fn github_release_must_publish_the_same_sha256_and_installer() {
    let release = release("0.3.2");
    let url = release.installer.clone();
    let none = serde_json::json!({});
    assert_eq!(
        check_github_release(
            &github("v0.3.2", &body(&SHA.to_uppercase()), &url, 9, none.clone()),
            &release
        ),
        Ok(9)
    );
    let digest = serde_json::json!({ "digest": format!("sha256:{SHA}") });
    assert_eq!(
        check_github_release(&github("v0.3.2", &body(SHA), &url, 9, digest), &release),
        Ok(9)
    );

    let other = "0".repeat(64);
    let rejected = [
        github("v0.3.2", &body(&other), &url, 9, none.clone()),
        github("v0.3.2", "No hash here", &url, 9, none.clone()),
        github("v0.3.2", &format!("Checksum {SHA}"), &url, 9, none.clone()),
        github("v0.3.1", &body(SHA), &url, 9, none.clone()),
        github(
            "v0.3.2",
            &body(SHA),
            &url,
            9,
            serde_json::json!({ "draft": true }),
        ),
        github(
            "v0.3.2",
            &body(SHA),
            &url,
            9,
            serde_json::json!({ "prerelease": true }),
        ),
        github(
            "v0.3.2",
            &body(SHA),
            "https://github.com/x/y/z.exe",
            9,
            none.clone(),
        ),
        github("v0.3.2", &body(SHA), &url, 0, none.clone()),
        github(
            "v0.3.2",
            &body(SHA),
            &url,
            MAX_INSTALLER_BYTES + 1,
            none.clone(),
        ),
        github(
            "v0.3.2",
            &body(SHA),
            &url,
            9,
            serde_json::json!({ "digest": format!("sha256:{other}") }),
        ),
    ];
    for data in rejected {
        assert!(
            matches!(
                check_github_release(&data, &release),
                Err(UpdateError::UnsafeDownload(_))
            ),
            "{}",
            String::from_utf8_lossy(&data)
        );
    }
}

/// The release workflow publishes `.github/release-body.md` with the hash in
/// it. People arriving from 0.3.0 and 0.3.1's "View release" read it, and
/// this updater must still find the hash.
#[test]
fn the_published_release_body_carries_the_installer_hash() {
    // A Windows checkout (core.autocrlf) has CRLF line endings. release.yml
    // turns them back into LF before publishing; compare the same text here.
    let template = include_str!("../../../.github/release-body.md").replace("\r\n", "\n");
    assert_eq!(template.matches("{{SHA256}}").count(), 1);
    // Get-FileHash prints uppercase hex. The parser must also take CRLF.
    let body = template.replace("{{SHA256}}", &SHA.to_uppercase());
    let release = release("0.3.2");
    for body in [body.clone(), body.replace('\n', "\r\n")] {
        assert_eq!(published_sha256(&body).as_deref(), Some(SHA));
        let data = github(
            "v0.3.2",
            &body,
            &release.installer,
            9,
            serde_json::json!({}),
        );
        assert_eq!(check_github_release(&data, &release), Ok(9));
    }
    // The label comes before any other 64-digit hex the page might show.
    assert_eq!(template.matches("SHA-256").count(), 1);
    assert!(template.contains("**EternalMonitor-Setup.exe SHA-256:**\n```\n{{SHA256}}\n```"));
    for words in [
        "**Recommended for Windows users.**",
        "download **EternalMonitor-Setup.exe** below and run it",
        "It installs over your current version and keeps your settings.",
        "[EternalMonitor on the App Store](https://apps.apple.com/app/id6774838098)",
        "If you joined the beta, check TestFlight for updates.",
        "(https://eternalmonitor.dev/download.html)",
        "RELEASE_NOTES.md",
    ] {
        assert!(template.contains(words), "{words}");
    }
    assert!(!template.contains("Protocol v2"), "stale v0.1.x note");
}

#[test]
fn only_https_on_allowed_hosts_is_downloaded() {
    let endpoints = Endpoints::production();
    for url in [
        "https://github.com/sidebandstudio/EternalMonitor/releases/download/v1/EternalMonitor-Setup.exe",
        "https://objects.githubusercontent.com/x",
        "https://release-assets.githubusercontent.com/x?sig=1",
        "https://GitHub.com/x",
    ] {
        assert!(allowed_url(url, &endpoints), "{url}");
    }
    for url in [
        "http://github.com/x",
        "https://github.com.evil.example/x",
        "https://evil.example/github.com",
        "https://user@github.com/x",
        "ftp://github.com/x",
        "/relative",
        "",
    ] {
        assert!(!allowed_url(url, &endpoints), "{url}");
    }
    let local = Endpoints::local("http://127.0.0.1:8765").unwrap();
    assert!(allowed_url("http://127.0.0.1:8765/x", &local));
    assert!(!allowed_url("http://github.com/x", &local));
    assert_eq!(
        resolve_redirect("https://github.com/a/b", "/c?d=1").as_deref(),
        Some("https://github.com/c?d=1")
    );
    assert_eq!(
        resolve_redirect("https://github.com/a", "//evil.example/x"),
        None
    );
    assert_eq!(resolve_redirect("https://github.com/a", "c"), None);
}

// ── A fake release server ───────────────────────────────────────────────────

type Reply = (u16, Vec<(String, String)>, Vec<u8>);
type Route = Box<dyn Fn(&str, &str) -> Reply + Send>;

/// Serves `route(base, path)` on a loopback port until the test ends.
fn serve(route: Route) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let own = base.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            if reader.read_line(&mut request).is_err() {
                continue;
            }
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) <= 2 {
                    break;
                }
            }
            let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
            let (status, headers, body) = route(&own, &path);
            let mut head = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (name, value) in headers {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
            head.push_str("\r\n");
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    base
}

fn sha_of(data: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, data).as_ref())
}

/// A fake site and GitHub release for `published`. The installer URL
/// redirects to `redirect` (default: a blob on the same host) which serves
/// `served`.
fn fake_release(published: &[u8], served: Vec<u8>, redirect: Option<&str>) -> (Endpoints, Release) {
    let sha = sha_of(published);
    let size = published.len() as u64;
    let redirect = redirect.map(str::to_string);
    let api_sha = sha.clone();
    let base = serve(Box::new(move |base, path| {
        let installer = format!("{base}/releases/download/v0.3.2/EternalMonitor-Setup.exe");
        if path.ends_with("/releases/tags/v0.3.2") {
            let release = github(
                "v0.3.2",
                &body(&api_sha),
                &installer,
                size,
                serde_json::json!({}),
            );
            return (200, vec![], release);
        }
        if path.ends_with("/EternalMonitor-Setup.exe") {
            let target = redirect.clone().unwrap_or_else(|| "/assets/blob".into());
            return (302, vec![("Location".into(), target)], Vec::new());
        }
        if path == "/assets/blob" {
            return (200, vec![], served.clone());
        }
        (404, vec![], Vec::new())
    }));
    let endpoints = Endpoints::local(&base).unwrap();
    let release = Release {
        version: "0.3.2".into(),
        installer: format!("{base}/releases/download/v0.3.2/EternalMonitor-Setup.exe"),
        sha256: sha,
        ..release("0.3.2")
    };
    (endpoints, release)
}

fn download_case(endpoints: &Endpoints, release: &Release) -> Result<PathBuf, UpdateError> {
    let dir = std::env::temp_dir().join(format!(
        "eternal-update-test-{}-{}",
        std::process::id(),
        &sha_of(release.installer.as_bytes())[..12]
    ));
    let result = download(endpoints, release, &dir, |_, _| true);
    if result.is_err() {
        let leftovers = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
        assert_eq!(leftovers, 0, "a failed download must leave nothing to run");
        let _ = std::fs::remove_dir_all(&dir);
    }
    result
}

#[test]
fn download_follows_redirects_and_verifies_the_installer() {
    let payload = b"MZ fake installer".to_vec();
    let (endpoints, release) = fake_release(&payload, payload.clone(), None);
    let mut progress = Vec::new();
    let dir = std::env::temp_dir().join(format!("eternal-update-ok-{}", std::process::id()));
    let path = download(&endpoints, &release, &dir, |received, total| {
        progress.push((received, total));
        true
    })
    .unwrap();
    assert_eq!(progress.last(), Some(&(17, 17)));
    assert_eq!(std::fs::read(&path).unwrap(), payload);
    // Each update gets a fresh, randomly named folder.
    let folder = path.parent().unwrap();
    assert_eq!(folder.parent(), Some(dir.as_path()));
    assert_eq!(folder.file_name().unwrap().len(), 16);
    let again = download(&endpoints, &release, &dir, |_, _| true).unwrap();
    assert_ne!(again.parent(), path.parent());
    assert!(!path.exists(), "the previous update's folder is removed");
    assert!(eternal_updater::open_verified(&again, &release.sha256).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn hash_mismatch_is_refused() {
    let (endpoints, release) =
        fake_release(b"MZ fake installer", b"MZ evil installer".to_vec(), None);
    let error = download_case(&endpoints, &release).unwrap_err();
    assert!(
        matches!(&error, UpdateError::UnsafeDownload(why) if why.contains("SHA-256")),
        "{error}"
    );
}

#[test]
fn larger_than_published_is_refused() {
    let mut bigger = b"MZ fake installer".to_vec();
    bigger.extend_from_slice(&[0; 4096]);
    let (endpoints, release) = fake_release(b"MZ fake installer", bigger, None);
    assert!(matches!(
        download_case(&endpoints, &release),
        Err(UpdateError::UnsafeDownload(_))
    ));
}

#[test]
fn redirect_to_an_unexpected_host_is_refused() {
    let payload = b"MZ fake installer".to_vec();
    let (endpoints, release) = fake_release(
        &payload,
        payload.clone(),
        Some("http://localhost.evil.example/blob"),
    );
    let error = download_case(&endpoints, &release).unwrap_err();
    assert!(
        matches!(&error, UpdateError::UnsafeDownload(why) if why.contains("host not allowed")),
        "{error}"
    );
}

#[test]
fn website_and_github_hashes_must_agree() {
    let payload = b"MZ fake installer".to_vec();
    let (endpoints, mut release) = fake_release(&payload, payload.clone(), None);
    release.sha256 = "1".repeat(64);
    assert!(matches!(
        download_case(&endpoints, &release),
        Err(UpdateError::UnsafeDownload(_))
    ));
}

#[test]
fn offline_check_is_a_network_error() {
    let endpoints = Endpoints::local("http://127.0.0.1:9").unwrap();
    assert!(matches!(
        fetch_manifest(&endpoints),
        Err(UpdateError::Request(_))
    ));
}

#[test]
fn manifest_is_fetched_from_the_configured_site() {
    let base = serve(Box::new(|base, path| match path {
        "/latest.json" => (
            200,
            vec![],
            manifest(
                "0.3.2",
                &format!("{base}/releases/download/v0.3.2/EternalMonitor-Setup.exe"),
                SHA,
            ),
        ),
        _ => (404, vec![], Vec::new()),
    }));
    let endpoints = Endpoints::local(&base).unwrap();
    assert_eq!(fetch_manifest(&endpoints).unwrap().version, "0.3.2");
    let missing = Endpoints {
        manifest: format!("{base}/missing.json"),
        ..endpoints
    };
    assert!(matches!(
        fetch_manifest(&missing),
        Err(UpdateError::Request(CheckProblem::Http(404)))
    ));
}

// ── State machine ───────────────────────────────────────────────────────────

const DAY: u64 = 24 * 60 * 60;

fn state(saved: Saved) -> State {
    State::new("0.3.1", true, saved)
}

#[test]
fn a_check_that_finds_a_new_version_offers_it() {
    let mut s = state(Saved::default());
    assert!(s.due(1000, STARTUP_INTERVAL));
    assert_eq!(s.notice(1000), None);
    s.begin_check(false);
    assert_eq!(s.check, CheckStatus::Checking);
    s.finish_check(1000, false, Ok(release("0.3.2")));
    assert_eq!(s.check, CheckStatus::Available);
    assert_eq!(s.notice(1000), Some(Notice::Available("0.3.2".into())));
    assert!(!s.due(1000 + STARTUP_INTERVAL - 1, STARTUP_INTERVAL));
    assert!(!s.due(1000 + DAY - 1, CHECK_INTERVAL));
    assert!(s.due(1000 + DAY, CHECK_INTERVAL));
}

#[test]
fn failed_checks_are_throttled_and_keep_the_last_good_answer() {
    let mut s = state(Saved::default());
    s.finish_check(10, false, Ok(release("0.3.2")));
    s.finish_check(10 + DAY, false, Err(UpdateError::Network("offline".into())));
    assert_eq!(s.check, CheckStatus::Failed(CheckProblem::Network));
    assert_eq!(s.notice(10 + DAY), Some(Notice::Available("0.3.2".into())));
    assert!(!s.due(11 + DAY, STARTUP_INTERVAL));
    // The installed version is current: no offer, "up to date".
    s.finish_check(10 + 2 * DAY, false, Ok(release("0.3.1")));
    assert_eq!(s.check, CheckStatus::UpToDate);
    assert_eq!(s.notice(10 + 2 * DAY), None);
}

#[test]
fn automatic_setting_is_respected() {
    let mut s = State::new("0.3.1", false, Saved::default());
    assert!(
        !s.due(1000, STARTUP_INTERVAL),
        "no automatic checks when off"
    );
    s.finish_check(1000, false, Ok(release("0.3.2")));
    assert_eq!(
        s.notice(1000),
        None,
        "a cached result stays hidden when off"
    );
    // Check now shows the answer even with automatic checks off.
    s.begin_check(true);
    s.finish_check(1001, true, Ok(release("0.3.2")));
    assert_eq!(s.notice(1001), Some(Notice::Available("0.3.2".into())));
}

/// Later: a week, then a month, then only the small "Update" at the top.
#[test]
fn later_waits_a_week_then_a_month_then_stays_small() {
    let path =
        std::env::temp_dir().join(format!("eternal-update-state-{}.json", std::process::id()));
    let offered = Some(Notice::Available("0.3.2".into()));
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(release("0.3.2")));
    assert_eq!(s.later(2000), Some(Again::InAWeek));
    assert_eq!(s.notice(2001), None);
    assert!(!s.quiet(2001));
    // Settings still says it is ready.
    assert!(s.available().is_some());
    save(Some(&path), &s.saved);

    // A restart keeps the week.
    let mut s = state(load(Some(&path)));
    std::fs::remove_file(path).unwrap();
    assert_eq!(s.notice(2000 + 7 * DAY - 1), None);
    assert_eq!(s.notice(2000 + 7 * DAY), offered);
    assert_eq!(s.later(10 * DAY), Some(Again::InAMonth));
    assert_eq!(s.notice(40 * DAY - 1), None);
    assert_eq!(s.notice(40 * DAY), offered);
    assert_eq!(s.later(40 * DAY), Some(Again::Never));
    assert_eq!(s.notice(400 * DAY), None);
    assert!(s.quiet(400 * DAY));
    // The small button brings the line back, until the next Later.
    s.reopened = true;
    assert_eq!(s.notice(41 * DAY), offered);
    assert!(!s.quiet(41 * DAY));
    assert_eq!(s.later(41 * DAY), Some(Again::Never));
    assert!(s.quiet(41 * DAY));
    // Check now shows it too.
    s.begin_check(true);
    s.finish_check(42 * DAY, true, Ok(release("0.3.2")));
    assert_eq!(s.notice(42 * DAY), offered);
    // Installed: the next one starts over.
    let done = State::new(
        "0.3.2",
        true,
        Saved {
            pending: Some(("0.3.1".into(), "0.3.2".into())),
            ..s.saved.clone()
        },
    );
    assert_eq!(done.saved.laters, 0);
}

/// Another version doesn't end the pause of the one before, but it is asked
/// about again even after the last Later.
#[test]
fn a_newer_version_waits_out_the_pause_and_is_offered_again() {
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(release("0.3.2")));
    s.later(1000);
    s.finish_check(2000, false, Ok(release("0.3.3")));
    assert_eq!(s.notice(2000), None);
    let next = Some(Notice::Available("0.3.3".into()));
    assert_eq!(s.notice(1000 + 7 * DAY), next);

    s.saved.laters = 3;
    s.saved.later = Some(("0.3.2".into(), 1000));
    // The small "Update" at the top stays until then.
    assert!(s.quiet(2000));
    assert_eq!(s.notice(1000 + 30 * DAY), next);
    assert!(!s.quiet(1000 + 30 * DAY));
    assert_eq!(s.later(31 * DAY), Some(Again::InAMonth));
}

/// A Later from a clock that was far ahead doesn't hide the offer for years.
#[test]
fn later_survives_a_clock_that_was_wrong() {
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(release("0.3.2")));
    s.later(100 * DAY);
    assert_eq!(s.notice(100 * DAY - 60), None);
    s.later(u64::MAX / 2);
    assert!(s.notice(100 * DAY).is_some());
}

/// Closing the window asks once per version, and only when an update could
/// run at once.
#[test]
fn closing_the_window_asks_about_the_update_once() {
    let mut s = state(Saved::default());
    assert!(!s.asks_at_close(1000));
    s.finish_check(1000, false, Ok(release("0.3.2")));
    s.streaming = true;
    assert!(!s.asks_at_close(1000));
    s.streaming = false;
    assert!(s.asks_at_close(1000));
    assert!(!s.asks_at_close(1001));
    let mut restarted = state(s.saved.clone());
    assert!(!restarted.asks_at_close(1002));
    restarted.finish_check(1003, false, Ok(release("0.3.3")));
    assert!(restarted.asks_at_close(1003));
    // After Later it doesn't.
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(release("0.3.2")));
    s.later(1000);
    assert!(!s.asks_at_close(1001));
}

/// Update and close: the app doesn't come back, and closes even when the
/// update can't start.
#[test]
fn update_and_close_closes_in_any_case() {
    let ready = || {
        let mut s = state(Saved::default());
        s.finish_check(1000, false, Ok(release("0.3.2")));
        assert!(matches!(s.update_and_close(), Some(Command::Download(_))));
        s
    };
    let mut s = ready();
    s.download_finished(Ok(PathBuf::from("setup.exe")));
    let Some(Command::Install(_, _, words)) = s.take_ready(false) else {
        panic!("no install");
    };
    assert!(words.stays_closed);
    s.install_started();
    assert!(s.close);

    let mut s = ready();
    s.download_finished(Err(UpdateError::Network("offline".into())));
    assert!(s.close);
    let mut s = ready();
    s.download_finished(Ok(PathBuf::from("setup.exe")));
    taken(&mut s, false).unwrap();
    s.install_failed(&UpdateError::Launch("denied".into()));
    assert!(s.close);
    // Cancelled: the app stays, and a later update opens it again.
    let mut s = ready();
    s.cancel();
    assert!(!s.close && !s.then_close);
}

/// Another release took its place: the app closes without either, once.
#[test]
fn update_and_close_is_over_when_the_release_was_replaced() {
    let replaced = |downloaded: bool| {
        let mut s = state(Saved::default());
        s.finish_check(1000, false, Ok(release("0.3.2")));
        let Some(Command::Download(chosen)) = s.update_and_close() else {
            panic!("no download");
        };
        if downloaded {
            s.download_finished(Ok(PathBuf::from("setup.exe")));
        }
        s.finish_check(1001, false, Ok(release("0.3.3")));
        if downloaded {
            assert_eq!(taken(&mut s, false), None);
        } else {
            assert!(!s.download_starts(&chosen));
        }
        s
    };
    for downloaded in [false, true] {
        let mut s = replaced(downloaded);
        assert!(std::mem::take(&mut s.close), "it closes");
        assert_eq!((&s.phase, &s.saved.pending), (&Phase::Idle, &None));
        // Should it still be there, an ordinary update opens it again.
        assert!(s.update_now().is_some());
        s.download_finished(Ok(PathBuf::from("setup.exe")));
        let Some(Command::Install(_, _, words)) = s.take_ready(false) else {
            panic!("no install");
        };
        assert!(!words.stays_closed);
        assert!(!s.close);
    }
}

/// The manifest's `windows.rollout` with the example's start,
/// 2026-11-02T00:00:00Z, over a week.
const ROLLOUT_START: u64 = 1_793_577_600;

fn staged(version: &str) -> Release {
    Release {
        rollout: Some(Rollout {
            start: ROLLOUT_START,
            days: 7,
        }),
        ..release(version)
    }
}

/// An install placed `share` of the way through the week's ramp.
fn install_at(share: f64) -> Saved {
    install_at_for(share, "0.3.2")
}

fn install_at_for(share: f64, version: &str) -> Saved {
    let id = (0u32..)
        .map(|i| format!("{i:032x}"))
        .find(|id| {
            let at = crate::remote_config::bucket(id, version) as f64 / u64::MAX as f64;
            (at - share).abs() < 0.01
        })
        .unwrap();
    Saved {
        rollout_id: Some(id),
        ..Saved::default()
    }
}

/// A staged release reaches each install's prompt on its day. Settings, Check now, Update now and a version mismatch never
/// wait for it.
#[test]
fn a_staged_release_waits_only_for_the_automatic_prompt() {
    let turn = ROLLOUT_START + 7 * DAY / 2;
    let mut s = state(install_at(0.5));
    s.finish_check(turn - DAY, false, Ok(staged("0.3.2")));
    assert_eq!(s.check, CheckStatus::Available);
    assert_eq!(s.notice(turn - DAY), None);
    assert!(s.available().is_some(), "Settings says it is ready");
    // Its turn comes between checks: the prompt shows at once.
    assert_eq!(s.notice(turn + 60), Some(Notice::Available("0.3.2".into())));
    s.finish_check(turn + 60, false, Ok(staged("0.3.2")));

    // Check now shows it whatever the turn, and Update now works.
    let mut asked = state(install_at(0.9));
    asked.begin_check(true);
    asked.finish_check(ROLLOUT_START, true, Ok(staged("0.3.2")));
    assert_eq!(
        asked.notice(ROLLOUT_START),
        Some(Notice::Available("0.3.2".into()))
    );
    let mut waiting = state(install_at(0.9));
    waiting.finish_check(ROLLOUT_START, false, Ok(staged("0.3.2")));
    assert_eq!(waiting.notice(ROLLOUT_START), None);
    assert!(matches!(
        waiting.update_now(),
        Some(Command::Download(r)) if r.version == "0.3.2"
    ));

    // The last day: everyone.
    let mut last = state(install_at(0.99));
    let end = ROLLOUT_START + 7 * DAY;
    last.finish_check(end, false, Ok(staged("0.3.2")));
    // Without a rollout, at once, as before.
    let mut plain = state(install_at(0.99));
    plain.finish_check(ROLLOUT_START, false, Ok(release("0.3.2")));
}

/// Review round 2: a start 15 days out counted as a typo (shown today) and
/// became a valid start the next day (hidden). Once an install's prompt
/// shows for a release it stays, through later days and a clock set back.
#[test]
fn a_prompt_that_showed_keeps_showing_for_that_release() {
    let today = ROLLOUT_START - 15 * DAY;
    let mut s = state(install_at(0.5));
    s.finish_check(today, false, Ok(staged("0.3.2")));
    assert_eq!(s.notice(today), Some(Notice::Available("0.3.2".into())));
    assert_eq!(s.saved.rollout_reached.as_deref(), Some("0.3.2"));
    for later in [today + DAY, today + 5 * DAY, ROLLOUT_START, today - DAY] {
        assert_eq!(
            s.notice(later),
            Some(Notice::Available("0.3.2".into())),
            "{later}"
        );
    }
    // A restart keeps it.
    let restarted = state(s.saved.clone());
    assert!(restarted.notice(today + DAY).is_some());
    // The next staged release waits for its own turn.
    let mut next = state(s.saved.clone());
    let before = ROLLOUT_START - DAY;
    next.finish_check(before, false, Ok(staged("0.3.3")));
    assert_eq!(next.notice(before), None);
    assert_eq!(next.saved.rollout_reached.as_deref(), Some("0.3.2"));
}

/// Review round 2: a cached rollout skipped the manifest's limits, so
/// `days: 365` hid the prompt for a year, and extreme values overflowed.
#[test]
fn a_saved_rollout_out_of_range_is_no_rollout() {
    let saved = |rollout: serde_json::Value| {
        let mut latest = serde_json::to_value(release("0.3.2")).unwrap();
        latest["rollout"] = rollout;
        serde_json::from_value::<Saved>(serde_json::json!({
            "checked_at": 10,
            "latest": latest,
        }))
        .unwrap()
    };
    for bad in [
        serde_json::json!({ "start": ROLLOUT_START, "days": 15 }),
        serde_json::json!({ "start": ROLLOUT_START, "days": 365 }),
        serde_json::json!({ "start": ROLLOUT_START, "days": u64::MAX }),
        serde_json::json!({ "start": "2026-11-02T00:00:00Z", "days": 7 }),
        serde_json::json!({ "start": -1, "days": 7 }),
        serde_json::json!("garbage"),
        serde_json::json!(null),
    ] {
        let loaded = saved(bad.clone());
        assert_eq!(loaded.latest.as_ref().unwrap().rollout, None, "{bad}");
        assert_eq!(loaded.checked_at, Some(10), "the rest loads");
        let s = state(Saved {
            rollout_id: Some("0".repeat(32)),
            ..loaded
        });
        assert!(s.notice(ROLLOUT_START).is_some(), "{bad}");
    }
    // In range, and extreme starts, load and never overflow.
    let ok = saved(serde_json::json!({ "start": ROLLOUT_START, "days": 14 }));
    assert_eq!(ok.latest.unwrap().rollout.map(|r| r.days), Some(14));
    let far = saved(serde_json::json!({ "start": u64::MAX, "days": 14 }));
    let s = state(Saved {
        rollout_id: Some("0".repeat(32)),
        ..far
    });
    assert!(s.notice(u64::MAX).is_some() && s.notice(0).is_some());
}

/// Each install gets its id once, keeps it, and an older state file without
/// one gets a new one.
#[test]
fn the_rollout_id_is_made_once_and_kept() {
    let s = state(Saved::default());
    let id = s.saved.rollout_id.clone().unwrap();
    assert_eq!(id.len(), 32);
    assert_eq!(state(s.saved.clone()).saved.rollout_id, Some(id.clone()));
    assert_ne!(state(Saved::default()).saved.rollout_id, Some(id));
}

/// The example manifest with every new field, as 0.3.3's parser (copied
/// here) and this one read it: old apps see the same release.
#[test]
fn todays_parser_still_reads_a_manifest_with_the_new_fields() {
    #[derive(Deserialize)]
    struct Manifest033 {
        schema: u32,
        windows: Option<Windows033>,
    }
    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct Windows033 {
        version: String,
        installer: String,
        sha256: String,
        #[serde(default)]
        recommended: serde_json::Value,
        #[serde(default)]
        note: serde_json::Value,
    }
    let example = include_str!("../../../proto/testdata/latest_remote_config.json");
    let old: Manifest033 = serde_json::from_str(example).unwrap();
    let windows = old.windows.unwrap();
    assert_eq!((old.schema, windows.version.as_str()), (1, "0.3.4"));
    assert_eq!(windows.installer, production_installer("0.3.4"));

    let parsed = parse_manifest(example.as_bytes(), &Endpoints::production()).unwrap();
    assert_eq!(parsed.version, "0.3.4");
    assert_eq!(
        parsed.rollout,
        Some(Rollout {
            start: ROLLOUT_START,
            days: 7
        })
    );
    // A bad rollout is no rollout: the release itself still parses.
    let mut bad: serde_json::Value = serde_json::from_str(example).unwrap();
    bad["windows"]["rollout"] = serde_json::json!({ "start": "soon", "days": 99 });
    let parsed = parse_manifest(bad.to_string().as_bytes(), &Endpoints::production()).unwrap();
    assert_eq!(parsed.rollout, None);
    // And today's live manifest has none.
    let live = include_str!("../../../docs/latest.json");
    let parsed = parse_manifest(live.as_bytes(), &Endpoints::production()).unwrap();
    assert_eq!(parsed.rollout, None);
}

#[test]
fn an_ipad_app_older_than_0_3_2_is_told_to_update() {
    use eternal_wire::v2::control::{
        FEATURE_CHECKS_UPDATES, FEATURE_SUPPORTS_NACK, FEATURE_WANTS_AUDIO, FEATURE_WANTS_INPUT,
    };
    // Every bit an 0.3.1 iPad sends, and none.
    let old = FEATURE_WANTS_INPUT | FEATURE_WANTS_AUDIO | FEATURE_SUPPORTS_NACK;
    assert!(ipad_app_out_of_date(old));
    assert!(ipad_app_out_of_date(0));
    assert!(!ipad_app_out_of_date(old | FEATURE_CHECKS_UPDATES));
    assert!(!ipad_app_out_of_date(FEATURE_CHECKS_UPDATES));
    assert_eq!(
        IPAD_OUT_OF_DATE,
        (
            "Your iPad app is out of date",
            "Update it on your iPad, and you get everything new."
        )
    );
}

#[test]
fn update_waits_for_the_stream_to_stop() {
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(release("0.3.2")));
    let start = Instant::now();

    s.when_done();
    assert_eq!(s.notice(1000), Some(Notice::Queued));
    assert!(s.tick(true, start).is_none());
    assert!(s.tick(false, start).is_none());
    // A quick reconnect restarts the wait.
    assert!(s.tick(true, start + Duration::from_secs(2)).is_none());
    assert!(s.tick(false, start + Duration::from_secs(3)).is_none());
    assert!(matches!(
        s.tick(false, start + Duration::from_secs(6)),
        Some(Command::Download(r)) if r.version == "0.3.2"
    ));
    s.progress(50, 200);
    assert_eq!(s.notice(1000), Some(Notice::Downloading(Some(0.25))));
    s.download_finished(Ok(PathBuf::from("setup.exe")));
    // A stream started during the download: wait again, keep the file.
    assert!(taken(&mut s, true).is_none());
    assert_eq!(s.phase, Phase::Queued(Some(PathBuf::from("setup.exe"))));
    assert!(s.tick(false, start + Duration::from_secs(10)).is_none());
    assert!(s.tick(false, start + Duration::from_secs(14)).is_none());
    assert_eq!(s.phase, Phase::Ready(PathBuf::from("setup.exe")));
    let (path, release) = taken(&mut s, false).unwrap();
    assert_eq!(
        (path.to_str(), release.version.as_str()),
        (Some("setup.exe"), "0.3.2")
    );
    assert_eq!(s.phase, Phase::Installing);
    assert_eq!(s.saved.pending, Some(("0.3.1".into(), "0.3.2".into())));
}

/// A check can replace the offered release while one is downloading or
/// waiting for a stream to end. The file never goes to the helper with
/// another release's hash: the update stops at its handoff and the window
/// offers the new answer.
#[test]
fn a_release_found_mid_update_stops_it_and_is_offered() {
    let a = release("0.3.2");
    let b = Release {
        sha256: "1".repeat(64),
        ..release("0.3.3")
    };
    let path_a = PathBuf::from("setup-0.3.2.exe");

    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(a.clone()));
    s.begin_check(false);
    assert!(matches!(s.update_now(), Some(Command::Download(r)) if r == a));
    s.finish_check(1001, false, Ok(b.clone()));
    assert_eq!(s.notice(1001), Some(Notice::Downloading(None)));
    s.download_finished(Ok(path_a.clone()));
    assert_eq!(taken(&mut s, false), None);
    assert_eq!((&s.phase, &s.chosen), (&Phase::Idle, &None));
    assert_eq!(s.saved.pending, None);
    assert_eq!(s.gate.holder(), None);
    assert_eq!(s.notice(1001), Some(Notice::Available("0.3.3".into())));
    assert!(matches!(s.update_now(), Some(Command::Download(r)) if r == b));

    // The same answer again changes nothing.
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(a.clone()));
    s.update_now();
    s.download_finished(Ok(path_a.clone()));
    assert!(taken(&mut s, true).is_none(), "waits for the stream");
    s.finish_check(1001, false, Ok(a.clone()));
    let start = Instant::now();
    assert!(s.tick(false, start).is_none());
    assert!(s.tick(false, start + Duration::from_secs(4)).is_none());
    assert_eq!(taken(&mut s, false), Some((path_a.clone(), a.clone())));

    // Taken back while the download waited for the stream: nothing is
    // offered and nothing downloads.
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(a.clone()));
    s.when_done();
    s.finish_check(1001, false, Ok(release("0.3.1")));
    let start = Instant::now();
    assert!(s.tick(false, start).is_none());
    assert!(s.tick(false, start + Duration::from_secs(4)).is_none());
    assert_eq!(s.phase, Phase::Idle);
    assert_eq!(s.notice(1001), None);
}

/// "When I'm done" and "Do it now" start what was chosen, or nothing.
#[test]
fn a_queued_update_never_becomes_another_one() {
    let chosen = release("0.3.2");
    let news = Release {
        news: BTreeMap::from([("en".into(), Default::default())]),
        ..chosen.clone()
    };
    let another_file = Release {
        installer: production_installer("0.3.3"),
        ..chosen.clone()
    };
    let another_hash = Release {
        sha256: "1".repeat(64),
        ..chosen.clone()
    };
    let download = |command| match command? {
        Command::Download(release) => Some(release),
        _ => panic!("no download"),
    };
    let starts = |s: &mut State, at_once: bool| {
        if at_once {
            return s.force_now();
        }
        let start = Instant::now();
        assert!(s.tick(false, start).is_none());
        s.tick(false, start + Duration::from_secs(4))
    };
    for at_once in [false, true] {
        for (found, same) in [
            (chosen.clone(), true),
            (news.clone(), true),
            (release("0.3.3"), false),
            (another_file.clone(), false),
            (another_hash.clone(), false),
        ] {
            let mut s = state(Saved::default());
            s.finish_check(1000, false, Ok(chosen.clone()));
            s.when_done();
            s.finish_check(1001, false, Ok(found.clone()));
            let downloads = download(starts(&mut s, at_once));
            if same {
                assert_eq!(downloads, Some(chosen.clone()));
                assert_eq!(s.notice(1001), Some(Notice::Downloading(None)));
            } else {
                assert_eq!(downloads, None, "{found:?}");
                assert_eq!((&s.phase, &s.chosen), (&Phase::Idle, &None));
                let offers = Some(Notice::Available(found.version.clone()));
                assert_eq!(s.notice(1001), offers, "it is asked about");
            }
        }

        // A finished version was chosen, and a Beta comes, asked for since.
        let mut s = State::new("0.3.4", true, Saved::default());
        s.finish_check(1000, false, Ok(release("0.3.5")));
        s.when_done();
        s.beta_updates = true;
        let next = "0.3.6-beta.20261201.40";
        s.finish_beta(Ok(beta(next)));
        s.finish_check(1001, true, Ok(release("0.3.5")));
        assert_eq!(download(starts(&mut s, at_once)), None);
        assert_eq!(s.notice(1001), Some(Notice::Available(next.into())));
    }
}

/// After a failed update the window offers Try again while the launch check
/// of the saved release runs. Until it answers, Try again starts nothing; a
/// download already asked for checks the release again before it starts.
#[test]
fn try_again_waits_for_the_launch_check_of_a_saved_release() {
    let now = 100_000;
    let failed = || {
        let (mut saved, dir) = pending_saved("0.3.1", "0.3.2", Some("setup_exit=5\ncancelled=1\n"));
        saved.checked_at = Some(now - RECHECK_OFFER);
        let mut s = state(saved);
        std::fs::remove_dir_all(dir).unwrap();
        assert!(s.launch_check(now));
        s
    };
    // Withdrawn on the website.
    let mut s = failed();
    assert_eq!(failed_as(&s), Failure::Stopped);
    assert!(s.rechecking());
    assert!(s.update_now().is_none(), "Try again waits");
    assert!(matches!(s.phase, Phase::Failed(_)));
    s.finish_check(now + 1, false, Ok(release("0.3.1")));
    assert!(!s.rechecking());
    assert!(s.update_now().is_none(), "nothing newer to install");
    // Replaced by a newer release: that one is installed.
    let mut s = failed();
    s.finish_check(now + 1, false, Ok(release("0.3.3")));
    assert!(matches!(s.update_now(), Some(Command::Download(r)) if r.version == "0.3.3"));
    // Offline: the saved release, as before.
    let mut s = failed();
    s.finish_check(now + 1, false, Err(UpdateError::Network("offline".into())));
    assert!(matches!(s.update_now(), Some(Command::Download(r)) if r.version == "0.3.2"));

    // Through the worker: a download asked for before a check replaced the
    // release stops without a request and the new answer is offered. The
    // fake site answers nothing, so a download that went ahead would fail.
    let site = serve(Box::new(|_, _| (404, vec![], Vec::new())));
    let mut s = failed();
    s.finish_check(now + 1, false, Err(UpdateError::Network("offline".into())));
    let Some(Command::Download(chosen)) = s.update_now() else {
        panic!("no download");
    };
    s.finish_check(now + 2, false, Ok(release("0.3.3")));
    let mut worker = worker(
        s,
        Arc::new(Mutex::new(crate::transport::session::Session::new(1))),
    );
    worker.endpoints = Endpoints::local(&site).unwrap();
    let state = worker.state.clone();
    let (tx, rx) = mpsc::channel();
    tx.send(Command::Download(chosen)).unwrap();
    drop(tx);
    worker.run(rx);
    let s = state.lock();
    assert_eq!((&s.phase, &s.chosen), (&Phase::Idle, &None));
    assert_eq!(s.notice(now + 2), Some(Notice::Available("0.3.3".into())));
}

#[test]
fn a_worker_that_cannot_start_does_not_hold_the_saved_release() {
    let now = 100_000;
    let mut s = state(Saved {
        latest: Some(release("0.3.2")),
        checked_at: Some(now - RECHECK_OFFER),
        ..Saved::default()
    });
    assert!(s.launch_check(now));
    assert!(s.rechecking());
    let s = Mutex::new(s);
    start_worker(&s, || Err(std::io::Error::other("no threads left")));
    let s = s.lock();
    assert!(!s.rechecking());
    assert_eq!(s.notice(now), Some(Notice::Available("0.3.2".into())));
}

#[test]
fn update_now_while_streaming_can_be_forced_or_cancelled() {
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(release("0.3.2")));
    s.when_done();
    s.cancel();
    assert_eq!(s.notice(1000), Some(Notice::Available("0.3.2".into())));
    s.when_done();
    assert!(matches!(s.force_now(), Some(Command::Download(_))));
    s.download_finished(Ok(PathBuf::from("setup.exe")));
    assert!(taken(&mut s, true).is_some(), "forced: the stream may end");
}

#[test]
fn failures_show_a_plain_message_and_can_be_retried() {
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(release("0.3.2")));
    assert!(s.update_now().is_some());
    assert!(s.update_now().is_none(), "one download at a time");
    s.download_finished(Err(UpdateError::UnsafeDownload("SHA-256 mismatch".into())));
    assert_eq!(s.notice(1000), Some(Notice::Failed(Failure::Damaged)));
    assert!(s.update_now().is_some(), "Try again");
    s.download_finished(Ok(PathBuf::from("setup.exe")));
    taken(&mut s, false).unwrap();
    s.install_failed(&UpdateError::Launch("denied".into()));
    assert_eq!(s.saved.pending, None);
    assert_eq!(s.notice(1000), Some(Notice::Failed(Failure::Start)));
    for error in [
        UpdateError::Network("x".into()),
        UpdateError::BadManifest("x".into()),
    ] {
        assert_eq!(Failure::from(&error), Failure::Download);
    }
}

#[test]
fn relaunch_reports_whether_the_update_finished() {
    let pending = |from: &str, to: &str| Saved {
        pending: Some((from.into(), to.into())),
        latest: Some(release(to)),
        ..Saved::default()
    };
    let updated = State::new("0.3.2", true, pending("0.3.1", "0.3.2"));
    assert_eq!(updated.notice(0), Some(Notice::Updated));
    assert_eq!(updated.saved.pending, None);
    assert_eq!(updated.updated_from.as_deref(), Some("0.3.1"));

    let failed = State::new("0.3.1", true, pending("0.3.1", "0.3.2"));
    assert_eq!(failed.notice(0), Some(Notice::Failed(Failure::Unknown)));
    assert_eq!(failed.saved.pending, None, "reported once");
}

#[test]
fn setup_runs_silently_with_a_progress_window() {
    for flag in [
        "/SILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/CLOSEAPPLICATIONS",
        "/SP-",
    ] {
        assert!(SETUP_FLAGS.contains(&flag), "{flag}");
    }
    assert!(
        !SETUP_FLAGS.contains(&"/VERYSILENT"),
        "people see a progress window"
    );
}

/// A stand-in helper: a shell script with the given body.
#[cfg(unix)]
fn fake_helper(body: &str) -> std::process::Child {
    std::process::Command::new("/bin/sh")
        .args(["-c", body])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

#[cfg(unix)]
fn wait_ready(mut child: std::process::Child, timeout: Duration) -> Result<(), UpdateError> {
    let stdout = child.stdout.take().unwrap();
    await_ready(stdout, timeout, move || {
        let _ = child.kill();
        let _ = child.wait();
    })
}

#[cfg(unix)]
#[test]
fn the_app_closes_only_after_the_helper_takes_over() {
    let quick = Duration::from_millis(500);
    assert_eq!(
        wait_ready(fake_helper("echo ready; sleep 1"), quick),
        Ok(())
    );
    // Exits without a word, as when a policy blocks the helper.
    assert_eq!(
        wait_ready(fake_helper("exit 1"), quick),
        Err(UpdateError::Launch("the update helper stopped".into()))
    );
    // The installer changed before the helper could lock it.
    assert!(matches!(
        wait_ready(
            fake_helper("echo 'error: installer SHA-256 is 00'; exit 3"),
            quick
        ),
        Err(UpdateError::UnsafeDownload(_))
    ));
    // Silent and still running: it is stopped, and the app stays.
    let stuck = fake_helper("sleep 30");
    let pid = stuck.id() as i32;
    assert!(wait_ready(stuck, quick).is_err());
    assert_ne!(
        unsafe { libc::kill(pid, 0) },
        0,
        "the stuck helper is stopped"
    );
}

/// What the worker is given to install, without the words of the window.
fn taken(state: &mut State, streaming: bool) -> Option<(PathBuf, Release)> {
    match state.take_ready(streaming)? {
        Command::Install(path, release, _) => Some((path, release)),
        _ => panic!("not an install"),
    }
}

/// Setup installs into its own folder and the helper starts the exe that
/// asked, so a copy anywhere else would come back as the old version.
#[test]
fn the_install_lookup_uses_the_app_id_setup_records() {
    // Inno turns `{{` into `{` and keeps the rest of AppId as written.
    let iss = include_str!("../../../installer/EternalMonitor.iss");
    let app_id = iss
        .lines()
        .find_map(|line| line.strip_prefix("AppId="))
        .expect("EternalMonitor.iss sets AppId")
        .trim()
        .replace("{{", "{");
    assert!(
        UNINSTALL_KEY.ends_with(&format!("\\{app_id}_is1")),
        "{UNINSTALL_KEY} is not Setup's entry for AppId {app_id}"
    );
}

#[test]
fn the_installed_host_is_the_exe_setup_installs() {
    let iss = include_str!("../../../installer/EternalMonitor.iss");
    let source = format!(r#"Source: "{{#StagingDir}}\{INSTALLED_EXE}"; DestDir: "{{app}}";"#);
    assert!(
        iss.lines().any(|line| line.starts_with(&source)),
        "EternalMonitor.iss does not install {INSTALLED_EXE} into {{app}}"
    );
}

#[test]
fn only_the_installed_copy_installs_updates_in_place() {
    let installed = Path::new("C:\\")
        .join("Program Files")
        .join("EternalMonitor");
    let exe = installed.join("EternalMonitor-host.exe");
    assert!(installs_in_place(&exe, Some(&installed)));
    let trailing = PathBuf::from(format!(
        "{}{}",
        installed.display(),
        std::path::MAIN_SEPARATOR
    ));
    assert!(installs_in_place(&exe, Some(&trailing)));
    let other_case = PathBuf::from(installed.to_string_lossy().to_uppercase());
    assert!(installs_in_place(&exe, Some(&other_case)));

    // A renamed copy beside the installed host: Setup replaces
    // EternalMonitor-host.exe, and the helper would start this one again.
    let renamed = installed.join("EternalMonitor-host-old.exe");
    assert!(!installs_in_place(&renamed, Some(&installed)));
    // A build from source copied into the install folder.
    let other_name = installed.join("eternal-host.exe");
    assert!(!installs_in_place(&other_name, Some(&installed)));
    // Setup's own exe, spelled differently.
    assert!(installs_in_place(
        &installed.join("ETERNALMONITOR-HOST.EXE"),
        Some(&installed)
    ));
    let verbatim = PathBuf::from(format!(r"\\?\{}", exe.display()));
    assert!(installs_in_place(&verbatim, Some(&installed)));

    // The zip from the release page, unpacked in Downloads.
    let portable = Path::new("C:\\")
        .join("Users")
        .join("A B")
        .join("Downloads")
        .join("EternalMonitor")
        .join("EternalMonitor-host.exe");
    assert!(!installs_in_place(&portable, Some(&installed)));
    // A build from source.
    let built = Path::new("C:\\")
        .join("src")
        .join("target")
        .join("release")
        .join("eternal-host.exe");
    assert!(!installs_in_place(&built, Some(&installed)));
    // Never installed: Setup would install into Program Files.
    assert!(!installs_in_place(&portable, None));
    assert!(!installs_in_place(&exe, None));
}

/// The registry can record the install folder by its short (8.3) name.
#[cfg(windows)]
#[test]
fn a_short_install_folder_name_matches_the_installed_host() {
    use std::os::windows::process::CommandExt;
    let installed =
        std::env::temp_dir().join(format!("EternalMonitor install {}", std::process::id()));
    std::fs::create_dir_all(&installed).unwrap();
    let exe = installed.join("EternalMonitor-host.exe");
    std::fs::write(&exe, b"").unwrap();
    std::fs::write(installed.join("EternalMonitor-host-old.exe"), b"").unwrap();
    let output = std::process::Command::new("cmd")
        .raw_arg(format!(
            "/c for %I in (\"{}\") do @echo %~sI",
            installed.display()
        ))
        .output()
        .unwrap();
    let short = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let results = [
        installs_in_place(&exe, Some(&short)),
        installs_in_place(&short.join("EternalMonitor-host.exe"), Some(&installed)),
        installs_in_place(&short.join("EternalMonitor-host-old.exe"), Some(&installed)),
    ];
    std::fs::remove_dir_all(&installed).unwrap();
    if short == installed {
        eprintln!("8.3 names are off for {}; skipped", installed.display());
        return;
    }
    assert_eq!(results, [true, true, false], "{}", short.display());
}

#[test]
fn helper_arguments_survive_windows_quoting() {
    let args = eternal_updater::HelperArgs {
        installer: PathBuf::from(
            r"C:\Users\A B\AppData\Local\EternalMonitor\updates\0a\EternalMonitor-Setup-0.3.2.exe",
        ),
        sha256: "0".repeat(64),
        app: PathBuf::from(r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe"),
        app_args: Vec::new(),
        host_pid: 42,
        log: PathBuf::from(r"C:\Users\A B\x\"),
    };
    let line = helper_command_line(Path::new(r"C:\u\EternalMonitor-updater.exe"), &args);
    assert!(
        line.starts_with(r"C:\u\EternalMonitor-updater.exe --installer "),
        "{line}"
    );
    assert!(
        line.contains(r#" "C:\Program Files\EternalMonitor\EternalMonitor-host.exe""#),
        "{line}"
    );
    // A trailing backslash is doubled so it doesn't escape the closing quote.
    assert!(line.ends_with(r#""C:\Users\A B\x\\""#), "{line}");
    assert_eq!(quote_arg("plain"), "plain");
    assert_eq!(quote_arg(""), "\"\"");
    assert_eq!(quote_arg(r#"a"b"#), r#""a\"b""#);
}

#[test]
fn a_stream_that_starts_during_the_handoff_sends_the_update_back_to_waiting() {
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(release("0.3.2")));
    s.update_now();
    s.download_finished(Ok(PathBuf::from("setup.exe")));
    let (path, _) = taken(&mut s, false).unwrap();
    assert_eq!(s.phase, Phase::Installing);
    // The worker found an iPad had connected; it gives the installer back.
    s.requeue(path.clone());
    assert_eq!(s.phase, Phase::Queued(Some(path)));
    assert_eq!(s.saved.pending, None);
    assert!(!s.close, "nothing closes");
    assert_eq!(s.notice(1000), Some(Notice::Queued));
    // When the stream stops, the same verified download is used again.
    let start = Instant::now();
    assert!(s.tick(false, start).is_none());
    assert!(s.tick(false, start + Duration::from_secs(4)).is_none());
    assert!(matches!(s.phase, Phase::Ready(_)));
}

struct StreamSource;

impl crate::transport::session::ConfigSource for StreamSource {
    fn stream_config(&self) -> eternal_wire::v2::control::StreamConfig {
        eternal_wire::v2::control::StreamConfig {
            stream_epoch: 1,
            width: 1280,
            height: 720,
            fps: 60,
            codec: 0,
            flags: 0,
            bitrate_bps: 10_000_000,
        }
    }

    fn host_name(&self) -> String {
        "TEST-HOST".into()
    }
}

/// A session with one iPad streaming from `peer`.
fn streaming_session(peer: crate::transport::link::PeerId) -> SharedSession {
    use eternal_wire::v2::control::{ControlMessage, Hello2, CAP_DECODE_H264};
    let mut session = crate::transport::session::Session::new(1);
    let hello = ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 1,
        listen_port: 50000,
        decoder_caps: CAP_DECODE_H264,
        feature_caps: 0,
        screen_px_w: 2420,
        screen_px_h: 1668,
        screen_pt_w: 1210,
        screen_pt_h: 834,
        refresh_hz: 120,
        device_name: "Test iPad".into(),
        device_id: 0,
        preferred_fps: 0,
        auth_token: [0; 16],
        pairing_code: 0,
    });
    let admitted = session.handle_control(peer, 0, hello, &StreamSource, Instant::now());
    assert_eq!(admitted.new_target, Some(peer));
    Arc::new(Mutex::new(session))
}

fn worker(state: State, session: SharedSession) -> Worker {
    Worker {
        state: Arc::new(Mutex::new(state)),
        path: None,
        endpoints: Endpoints::production(),
        session,
        wake: Arc::new(|| {}),
    }
}

/// Through the worker, as the GUI hands it over: without Stop and update a
/// streaming iPad keeps its stream and the update waits; with it, the stream
/// ends with a goodbye the iPad shows, and the handoff goes ahead.
#[test]
fn stop_and_update_ends_the_stream_and_hands_over() {
    use eternal_wire::v2::control::{parse_control, ByeReason, ControlMessage};
    let peer = crate::transport::link::PeerId::udp(([10, 0, 0, 5], 50000).into());
    let setup = PathBuf::from("setup.exe");
    let ready = |force: bool| {
        let mut s = state(Saved::default());
        s.finish_check(1000, false, Ok(release("0.3.2")));
        s.when_done();
        if force {
            s.force_now();
        }
        s.download_finished(Ok(setup.clone()));
        if !force {
            // The stream stopped for a moment, then an iPad connected again
            // just before the handoff.
            s.phase = Phase::Ready(setup.clone());
        }
        let (path, release) = taken(&mut s, false).unwrap();
        (s, path, release)
    };

    let (s, path, release) = ready(false);
    let waiting = worker(s, streaming_session(peer));
    waiting.install(&path, &release, &WindowWords::default());
    assert_eq!(
        waiting.state.lock().phase,
        Phase::Queued(Some(setup.clone()))
    );
    assert!(waiting.session.lock().is_active(), "the stream goes on");

    let (s, path, release) = ready(true);
    let forced = worker(s, streaming_session(peer));
    forced.install(&path, &release, &WindowWords::default());
    let state = forced.state.lock();
    assert!(
        !matches!(state.phase, Phase::Queued(_)),
        "Stop and update was sent back to waiting: {:?}",
        state.phase
    );
    // There is no helper next to the test binary, so the handoff itself fails
    // after the stream has ended; the app shows that and stays open.
    assert_eq!(state.phase, Phase::Failed(Failure::Start));
    let mut session = forced.session.lock();
    assert!(!session.is_active(), "the stream ended");
    let sent = session.tick(&StreamSource, false, Instant::now());
    assert!(sent.client_lost);
    assert!(sent.replies.is_empty());
    let goodbye = sent.goodbye.expect("a goodbye");
    let (to, datagram) = (goodbye.peer, goodbye.bye);
    assert_eq!(to, peer);
    assert!(matches!(
        parse_control(&datagram),
        Ok((header, ControlMessage::Bye(ByeReason::HostShuttingDown))) if header.session_id != 0
    ));
    assert!(
        session
            .tick(&StreamSource, false, Instant::now())
            .goodbye
            .is_none(),
        "said once"
    );
}

#[test]
fn a_failed_helper_keeps_the_app_open_with_a_message() {
    let mut s = state(Saved::default());
    s.finish_check(1000, false, Ok(release("0.3.2")));
    s.update_now();
    s.download_finished(Ok(PathBuf::from("setup.exe")));
    taken(&mut s, false).unwrap();
    assert!(!s.close, "nothing closes before the helper answers");
    assert_eq!(s.notice(1000), Some(Notice::Installing));
    s.install_failed(&UpdateError::Launch("the update helper stopped".into()));
    assert!(!s.close);
    assert_eq!(s.saved.pending, None);
    assert_eq!(s.notice(1000), Some(Notice::Failed(Failure::Start)));
    // Try again, and this time the helper answers.
    s.update_now();
    s.download_finished(Ok(PathBuf::from("setup.exe")));
    taken(&mut s, false).unwrap();
    s.install_started();
    assert!(s.close);
}

/// The update and "Restart EternalMonitor" share one handoff gate: a ready
/// update waits while a restart hands over, and holds the gate until it goes
/// back to waiting or fails.
#[test]
fn an_update_and_a_restart_never_hand_over_together() {
    use crate::handoff::{Gate, Handoff};
    let gate = Gate::default();
    let ready = || {
        let mut s = state(Saved::default());
        s.gate = gate.clone();
        s.finish_check(1000, false, Ok(release("0.3.2")));
        s.update_now();
        s.download_finished(Ok(PathBuf::from("setup.exe")));
        s
    };

    // A restart first: the update stays ready, saying it installs.
    gate.claim(Handoff::Restart).unwrap();
    let mut s = ready();
    assert_eq!(taken(&mut s, false), None);
    assert_eq!(s.phase, Phase::Ready(PathBuf::from("setup.exe")));
    assert_eq!(s.saved.pending, None);
    assert_eq!(s.notice(1000), Some(Notice::Installing));
    // The restart failed and this copy stays: the update goes ahead.
    gate.release(Handoff::Restart);
    assert!(taken(&mut s, false).is_some());

    // The update first: a restart is refused until it fails.
    assert_eq!(gate.claim(Handoff::Restart), Err(Handoff::Update));
    s.install_failed(&UpdateError::Launch("the update helper stopped".into()));
    assert_eq!(gate.holder(), None);

    // An iPad connected just before the handoff: back to waiting, and a
    // restart may go meanwhile.
    let mut s = ready();
    let (path, _) = taken(&mut s, false).unwrap();
    assert_eq!(gate.holder(), Some(Handoff::Update));
    s.requeue(path);
    assert_eq!(gate.holder(), None);

    // A helper that took over keeps it while this copy closes.
    let mut s = ready();
    taken(&mut s, false).unwrap();
    s.install_started();
    assert!(s.close);
    assert_eq!(gate.claim(Handoff::Restart), Err(Handoff::Update));
}

#[test]
fn the_helper_is_copied_out_and_held_unchanged() {
    let dir = std::env::temp_dir().join(format!("eternal-stage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("install")).unwrap();
    std::fs::create_dir_all(dir.join("update")).unwrap();
    let source = dir.join("install/EternalMonitor-updater.exe");
    std::fs::write(&source, b"MZ helper").unwrap();
    let (copy, held) = stage_helper(&source, &dir.join("update")).unwrap();
    assert_eq!(copy, dir.join("update/EternalMonitor-updater.exe"));
    assert_eq!(std::fs::read(&copy).unwrap(), b"MZ helper");
    #[cfg(windows)]
    assert!(
        std::fs::write(&copy, b"MZ evil").is_err(),
        "held while it starts"
    );
    drop(held);
    assert!(stage_helper(&dir.join("install/missing.exe"), &dir.join("update")).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mismatch_names_the_older_side() {
    assert_eq!(older_side(2, 2), None);
    assert_eq!(older_side(1, 3), None);
    assert_eq!(older_side(3, 4), Some(OlderSide::Pc));
    assert_eq!(older_side(1, 1), Some(OlderSide::Ipad));
    let (title, body) = mismatch_text(OlderSide::Pc);
    assert!(title.contains("this PC") && body.contains("Update now"));
    let (title, body) = mismatch_text(OlderSide::Ipad);
    assert!(title.contains("iPad") && body.contains("TestFlight"));

    let log = MismatchLog::default();
    log.note_protocol(2, 2);
    assert_eq!(log.recent(), None);
    log.note_protocol(3, 3);
    assert_eq!(log.recent(), Some(OlderSide::Pc));
    log.note_legacy();
    assert_eq!(log.recent(), Some(OlderSide::Ipad));
    log.clear();
    assert_eq!(log.recent(), None);
}

#[test]
fn an_updater_that_is_off_never_checks_offers_or_installs() {
    let updater = Updater::off();
    assert_eq!(updater.notice(), None);
    assert_eq!(updater.available_version(), None);
    assert!(!updater.installs_in_place());
    // Every request goes nowhere: there is no worker to check, download or
    // start Setup, and nothing is saved.
    updater.set_auto(true);
    updater.check_now();
    updater.update_now();
    updater.force_now();
    assert!(!updater.tick(false));
    assert_eq!(updater.notice(), None);
    assert_eq!(updater.available_version(), None);
    assert!(updater.path.is_none());
}

// ── Recovery from a failed start or update ──────────────────────────────────

/// The lines `run` logs, without ANSI colours.
fn logged(run: impl FnOnce()) -> String {
    #[derive(Clone)]
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl Write for Sink {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let out = Arc::new(Mutex::new(Vec::new()));
    let sink = Sink(out.clone());
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || sink.clone())
        .finish();
    crate::logging::prepare_log_capture();
    tracing::subscriber::with_default(subscriber, run);
    let text = String::from_utf8(out.lock().clone()).unwrap();
    text
}

#[test]
fn the_failure_message_offers_only_a_newer_stable_version() {
    let offline = || Some(Err(UpdateError::Network("offline".into())));
    // The website names a newer version.
    let live = failure_offer("0.3.4", None, Some(Ok(release("0.3.5"))));
    assert_eq!(live.version.as_deref(), Some("0.3.5"));
    assert_eq!((live.source, live.fetch), ("live", "ok"));
    assert_eq!(
        live.describe(),
        "Update offer on the failure message: offered version=0.3.5 source=live fetch=ok"
    );
    // The same version is not offered.
    let equal = failure_offer("0.3.5", Some(&release("0.3.5")), Some(Ok(release("0.3.5"))));
    assert_eq!(equal.version, None);
    assert_eq!(
        equal.describe(),
        "Update offer on the failure message: not offered source=live fetch=ok"
    );
    // A preview is never offered, saved or fetched (the manifest refuses it).
    let preview = failure_offer("0.3.4", Some(&release("0.3.5-beta.1")), None);
    assert_eq!(preview.version, None);
    let bad = parse_manifest(
        &manifest("0.3.5-beta.1", &production_installer("0.3.5-beta.1"), SHA),
        &Endpoints::production(),
    );
    assert!(bad.is_err());
    assert_eq!(failure_offer("0.3.4", None, Some(bad)).version, None);
    // Update checks off: no request, the saved release only.
    let off = failure_offer("0.3.4", Some(&release("0.3.5")), None);
    assert_eq!(off.version.as_deref(), Some("0.3.5"));
    assert_eq!((off.source, off.fetch), ("saved", "off"));
    // The website can't be reached: the saved release.
    let failed = failure_offer("0.3.4", Some(&release("0.3.5")), offline());
    assert_eq!(failed.version.as_deref(), Some("0.3.5"));
    assert_eq!(
        failed.describe(),
        "Update offer on the failure message: offered version=0.3.5 source=saved fetch=failed"
    );
    let nothing = failure_offer("0.3.4", None, offline());
    assert_eq!((nothing.version, nothing.source), (None, "none"));
    // A release taken back on the website is not offered from the saved one.
    let taken_back = failure_offer("0.3.4", Some(&release("0.3.5")), Some(Ok(release("0.3.4"))));
    assert_eq!(taken_back.version, None);
}

#[test]
fn the_failure_message_check_is_validated_and_bounded() {
    let base = serve(Box::new(|base, path| match path {
        "/latest.json" => (
            200,
            vec![],
            manifest(
                "0.3.5",
                &format!("{base}/releases/download/v0.3.5/EternalMonitor-Setup.exe"),
                SHA,
            ),
        ),
        _ => (404, vec![], Vec::new()),
    }));
    let endpoints = Endpoints::local(&base).unwrap();
    let soon = || Instant::now() + Duration::from_secs(3);
    let fetched = fetch_by(endpoints.clone(), soon()).unwrap();
    assert_eq!(fetched.version, "0.3.5");
    // The installer must be where the manifest checks say.
    let elsewhere = Endpoints {
        installer_prefix: "https://example.invalid/".into(),
        ..endpoints
    };
    assert!(matches!(
        fetch_by(elsewhere, soon()),
        Err(UpdateError::BadManifest(_))
    ));
    // A site that accepts the connection and never answers: the saved
    // release by the deadline, which counts from before the request.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let stuck = Endpoints::local(&format!("http://127.0.0.1:{port}")).unwrap();
    let lookup = FailureLookup {
        saved: Some(release("99.0.0")),
        checks: true,
    };
    assert_eq!(
        lookup.saved_offer().describe(),
        "Update offer on the failure message: offered version=99.0.0 source=saved fetch=failed"
    );
    // Not before the deadline, and at it rather than at a later limit (the
    // failure message's 3 s FAILURE_CHECK, ureq's 10 s connect timeout) or
    // after a second wait as long as the first. The rest is for a loaded
    // runner to schedule the return, where 150 ms was tight.
    let wait = Duration::from_secs(1);
    let started = Instant::now();
    let deadline = started + wait;
    let offer = lookup.finish_from(stuck.clone(), deadline);
    let took = started.elapsed();
    assert_eq!(
        offer.describe(),
        "Update offer on the failure message: offered version=99.0.0 source=saved fetch=failed"
    );
    // The wait itself can end a moment early.
    assert!(
        took + Duration::from_millis(20) >= wait && took < wait * 18 / 10,
        "{took:?}"
    );
    // A deadline already past makes no request.
    assert!(fetch_by(stuck, Instant::now()).is_err());
    drop(silent);
}

fn pending_saved(from: &str, to: &str, result: Option<&str>) -> (Saved, PathBuf) {
    // Each call its own folder: the clock alone repeats for calls in the same
    // microsecond, and one test's update then reads or removes another's
    // result.
    static FOLDERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "eternal-update-result-{}-{}",
        std::process::id(),
        FOLDERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    // A failed run of an earlier process with this id may have left one.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(eternal_updater::RESULT_FILE);
    if let Some(text) = result {
        std::fs::write(&path, text).unwrap();
    }
    let saved = Saved {
        pending: Some((from.into(), to.into())),
        pending_result: Some(path),
        latest: Some(release(to)),
        ..Saved::default()
    };
    (saved, dir)
}

fn failed_as(state: &State) -> Failure {
    match state.notice(0) {
        Some(Notice::Failed(failure)) => failure,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_finished_update_is_logged_with_setup_s_exit_code() {
    let (saved, dir) = pending_saved("0.3.4", "0.3.5", Some("setup_exit=0\n"));
    let mut state = None;
    let log = logged(|| state = Some(State::new("0.3.5", true, saved)));
    let state = state.unwrap();
    assert!(
        log.contains("INFO") && log.contains("Update finished from=0.3.4 to=0.3.5 setup_exit=0"),
        "{log}"
    );
    assert_eq!(state.notice(0), Some(Notice::Updated));
    assert_eq!(
        (&state.saved.pending, &state.saved.pending_result),
        (&None, &None)
    );
    // From a helper that leaves no result, the line has no exit code.
    let (saved, other) = pending_saved("0.3.3", "0.3.4", None);
    let log = logged(|| drop(State::new("0.3.4", true, saved)));
    assert!(log.contains("Update finished from=0.3.3 to=0.3.4"), "{log}");
    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_dir_all(other).unwrap();
}

/// Setup replaces the app before it repairs the virtual display driver, so
/// the new version runs even when Setup then fails. Only Setup's 0, or no
/// result from an older helper, counts as a finished update.
#[test]
fn a_setup_that_failed_after_installing_the_new_version_is_reported() {
    let case = |current: &str, result: Option<&str>| {
        let (saved, dir) = pending_saved("0.3.4", "0.3.5", result);
        let mut state = None;
        let log = logged(|| state = Some(State::new(current, true, saved)));
        std::fs::remove_dir_all(dir).unwrap();
        let state = state.unwrap();
        assert_eq!(
            (&state.saved.pending, &state.saved.pending_result),
            (&None, &None),
            "reported once"
        );
        (log, state.notice(0))
    };
    // 0 and the new version: finished.
    let (log, notice) = case("0.3.5", Some("setup_exit=0\n"));
    assert!(
        log.contains("INFO") && log.contains("Update finished from=0.3.4 to=0.3.5 setup_exit=0"),
        "{log}"
    );
    assert_eq!(notice, Some(Notice::Updated));
    // 20, the driver repair, after the new version was installed.
    let (log, notice) = case("0.3.5", Some("setup_exit=20\n"));
    assert!(
        log.contains("WARN")
            && log.contains("Update finished with problems from=0.3.4 to=0.3.5 setup_exit=20"),
        "{log}"
    );
    assert!(!log.contains("Update finished from"), "{log}");
    assert_eq!(notice, Some(Notice::Incomplete(LeftOut::SecondScreen)));
    // Any other failure after the new version was installed.
    let (log, notice) = case("0.3.5", Some("setup_exit=4\n"));
    assert!(
        log.contains("Update finished with problems from=0.3.4 to=0.3.5 setup_exit=4"),
        "{log}"
    );
    assert_eq!(notice, Some(Notice::Incomplete(LeftOut::Other)));
    // A confirmed cancellation and the old version still running.
    let (log, notice) = case("0.3.4", Some("setup_exit=5\ncancelled=1\n"));
    assert!(
        log.contains("WARN")
            && log.contains("Update did not finish from=0.3.4 to=0.3.5 setup_exit=5"),
        "{log}"
    );
    assert_eq!(notice, Some(Notice::Failed(Failure::Stopped)));
    // No result from an older helper and the new version: finished.
    let (log, notice) = case("0.3.5", None);
    assert!(
        log.contains("INFO") && log.contains("Update finished from=0.3.4 to=0.3.5"),
        "{log}"
    );
    assert_eq!(notice, Some(Notice::Updated));
    // It shows once: OK clears it.
    let (saved, dir) = pending_saved("0.3.4", "0.3.5", Some("setup_exit=20\n"));
    let mut state = State::new("0.3.5", true, saved);
    std::fs::remove_dir_all(dir).unwrap();
    state.later(0);
    assert_eq!(state.notice(0), None);
}

#[test]
fn unverified_display_tasks_warn_once_without_reoffering_the_installed_version() {
    let (saved, dir) = pending_saved("0.3.4", "0.3.5", Some("setup_exit=21\n"));
    let mut state = State::new("0.3.5", true, saved);
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(state.notice(0), Some(Notice::Incomplete(LeftOut::Other)));
    assert_eq!(state.saved.pending, None);
    assert_eq!(state.saved.pending_result, None);
    state.later(0);
    state.finish_check(1000, false, Ok(release("0.3.5")));
    assert_eq!(state.notice(1000), None);
    state.finish_check(2000, false, Ok(release("0.3.6")));
    assert_eq!(state.notice(2000), Some(Notice::Available("0.3.6".into())));
}

#[test]
fn a_failed_update_is_logged_and_explained_from_the_helper_s_result() {
    let case = |result: Option<&str>| {
        let (saved, dir) = pending_saved("0.3.4", "0.3.5", result);
        let mut state = None;
        let log = logged(|| state = Some(State::new("0.3.4", true, saved)));
        std::fs::remove_dir_all(dir).unwrap();
        let state = state.unwrap();
        assert_eq!(state.saved.pending, None, "reported once");
        (log, failed_as(&state))
    };
    // No result file: an older helper.
    let (log, failure) = case(None);
    assert!(
        log.contains("WARN")
            && log.contains("Update did not finish from=0.3.4 to=0.3.5 reason=\"no-result\""),
        "{log}"
    );
    assert_eq!(failure, Failure::Unknown);
    for (result, line, expected) in [
        // Declined permission prompt or Cancel before installing.
        (
            "setup_exit=2\n",
            "setup_exit=2 files_in_use=false",
            Failure::Refused,
        ),
        // An older helper could also get 5 from a suppressed error.
        (
            "setup_exit=5\n",
            "setup_exit=5 files_in_use=false",
            Failure::Setup,
        ),
        // Cancel while installing.
        (
            "setup_exit=5\ncancelled=1\n",
            "setup_exit=5 files_in_use=false",
            Failure::Stopped,
        ),
        // The same code after a file in use.
        (
            "setup_exit=5\nfiles_in_use=1\n",
            "setup_exit=5 files_in_use=true",
            Failure::FilesInUse {
                agent_possible: true,
            },
        ),
        (
            "setup_exit=7\nfiles_in_use=1\nfile_busy=avcodec-61.dll 32 service\n",
            "file=\"avcodec-61.dll\" win_error=32 holder=\"service\"",
            Failure::FilesInUse {
                agent_possible: false,
            },
        ),
        // Another copy did not close, so Setup never ran.
        (
            "reason=another-copy-open\n",
            "reason=another-copy-open",
            Failure::StillOpen,
        ),
        (
            "reason=host-still-open\n",
            "reason=host-still-open",
            Failure::StillOpen,
        ),
        ("setup_exit=4\n", "setup_exit=4", Failure::Setup),
        (
            "reason=setup-not-started\n",
            "reason=setup-not-started",
            Failure::Start,
        ),
    ] {
        let (log, failure) = case(Some(result));
        assert!(log.contains(line), "{log}");
        assert_eq!(failure, expected, "{result}");
    }
}

#[test]
fn the_launch_reports_a_previous_update_once_before_the_window() {
    let (mut saved, dir) = pending_saved("0.3.4", "0.3.5", Some("setup_exit=5\ncancelled=1\n"));
    let previous = take_pending("0.3.4", &mut saved);
    assert_eq!(
        previous,
        Some(("0.3.4".into(), Previous::Failed(Failure::Stopped)))
    );
    assert_eq!(
        (saved.pending.clone(), saved.pending_result.clone()),
        (None, None)
    );
    // The window's state shows what the launch took, and logs nothing again.
    let mut state = None;
    let log = logged(|| state = Some(State::resume("0.3.4", true, saved, previous)));
    assert!(!log.contains("Update did not finish"), "{log}");
    assert_eq!(failed_as(&state.unwrap()), Failure::Stopped);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_handoff_records_where_the_helper_writes_its_result() {
    let mut s = state(Saved::default());
    s.finish_check(10, false, Ok(release("0.3.2")));
    s.update_now();
    let setup = PathBuf::from("updates")
        .join("0a1b")
        .join("EternalMonitor-Setup-0.3.2.exe");
    s.download_finished(Ok(setup.clone()));
    taken(&mut s, false).unwrap();
    assert_eq!(
        s.saved.pending_result,
        Some(setup.with_file_name(eternal_updater::RESULT_FILE))
    );
    s.install_failed(&UpdateError::Launch("x".into()));
    assert_eq!(
        (s.saved.pending.clone(), s.saved.pending_result.clone()),
        (None, None)
    );
}

#[test]
fn a_saved_release_is_checked_again_before_it_is_offered() {
    let saved = |checked_at| Saved {
        checked_at: Some(checked_at),
        latest: Some(release("0.3.2")),
        ..Saved::default()
    };
    let now = 100_000;
    // Checked minutes ago: offered at once, no extra request.
    let mut fresh = state(saved(now - 60));
    assert!(!fresh.launch_check(now));
    assert_eq!(fresh.notice(now), Some(Notice::Available("0.3.2".into())));
    // Older: checked again, and nothing is offered until it answers.
    let mut stale = state(saved(now - RECHECK_OFFER));
    assert!(stale.launch_check(now));
    assert_eq!(stale.notice(now), None);
    // The website took the release back: it is not offered.
    stale.finish_check(now + 1, false, Ok(release("0.3.1")));
    assert_eq!(stale.notice(now + 1), None);
    // Offline: the saved release is offered as before.
    let mut offline = state(saved(now - 2 * RECHECK_OFFER));
    assert!(offline.launch_check(now));
    offline.finish_check(now + 1, false, Err(UpdateError::Network("offline".into())));
    assert_eq!(
        offline.notice(now + 1),
        Some(Notice::Available("0.3.2".into()))
    );
    // Nothing to offer, or checks off: only the hourly rule applies.
    let mut current = state(Saved {
        checked_at: Some(now - RECHECK_OFFER),
        latest: Some(release("0.3.1")),
        ..Saved::default()
    });
    assert!(!current.launch_check(now));
    let mut off = State::new("0.3.1", false, saved(now - DAY));
    assert!(!off.launch_check(now));
}

#[test]
fn the_update_funnel_is_logged_without_identifiers() {
    let mut s = state(Saved::default());
    let log = logged(|| {
        s.finish_check(10, false, Ok(release("0.3.2")));
        s.update_now();
    });
    assert!(
        log.contains("Update available version=0.3.2 manual=false"),
        "{log}"
    );
    assert!(
        log.contains("Update now clicked version=0.3.2 streaming=false"),
        "{log}"
    );
    let log = logged(|| {
        state(Saved::default()).finish_check(10, true, Ok(release("0.3.1")));
    });
    assert!(
        log.contains("Update check found no newer version manual=true"),
        "{log}"
    );
}

// ── The Beta channel ────────────────────────────────────────────────────────

/// The newest Beta in these tests, and the Beta build they run as.
const BETA: &str = "0.3.5-beta.20261107.26";
const OLD_BETA: &str = "0.3.5-beta.20261105.20";

fn beta_installer() -> String {
    "https://github.com/sidebandstudio/EternalMonitor/releases/download/beta/EternalMonitor-Setup-beta.exe".into()
}

fn beta(version: &str) -> Release {
    Release {
        version: version.into(),
        installer: beta_installer(),
        sha256: SHA.into(),
        news: BTreeMap::new(),
        rollout: None,
    }
}

/// The beta release's body exactly as scripts/nightly.py publishes it, for
/// `version` and `sha` (test_nightly.py checks the fixture is nightly.py's).
fn beta_body(version: &str, sha: &str) -> String {
    let fixture =
        include_str!("../../../scripts/fixtures/beta-release-body.md").replace("\r\n", "\n");
    assert_eq!(fixture.matches("0.3.5-beta.20261107.26").count(), 1);
    assert_eq!(fixture.matches(&"ab".repeat(32)).count(), 1);
    fixture
        .replace("0.3.5-beta.20261107.26", version)
        .replace(&"ab".repeat(32), sha)
}

/// The fixed `beta` release as the GitHub API returns it, with one installer
/// at `url` whose GitHub digest is `digest`, and the manifest and signature
/// beside it. `extra` overrides release fields; its `asset` entry overrides
/// the installer's, and `drop` lists assets to leave out.
fn beta_github(
    body: &str,
    url: &str,
    size: u64,
    digest: &str,
    extra: serde_json::Value,
) -> Vec<u8> {
    let mut asset = serde_json::json!({
        "name": "EternalMonitor-Setup-beta.exe",
        "size": size,
        "browser_download_url": url,
        "digest": format!("sha256:{digest}"),
    });
    let mut release = serde_json::json!({
        "tag_name": "beta", "draft": false, "prerelease": true, "body": body,
    });
    let mut drop = Vec::new();
    for (key, value) in extra.as_object().unwrap() {
        if key == "asset" {
            for (key, value) in value.as_object().unwrap() {
                asset[key] = value.clone();
            }
        } else if key == "drop" {
            drop = value.as_array().unwrap().clone();
        } else {
            release[key] = value.clone();
        }
    }
    let folder = url.rsplit_once('/').unwrap().0;
    let mut assets = vec![asset];
    for name in [BETA_MANIFEST_NAME, BETA_SIGNATURE_NAME] {
        if !drop.contains(&name.into()) {
            assets.push(serde_json::json!({
                "name": name, "size": 64, "browser_download_url": format!("{folder}/{name}"),
            }));
        }
    }
    release["assets"] = serde_json::json!(assets);
    release.to_string().into_bytes()
}

fn beta_state(saved: Saved) -> State {
    State::new(OLD_BETA, true, saved)
}

#[test]
fn beta_versions_order_by_semver_across_beta_stable_and_dated_forms() {
    for version in [
        BETA,
        "0.3.4-beta.1",
        "1.0.0-beta.2",
        "0.3.5-beta.20261107.26+ci.1",
    ] {
        assert!(is_beta(version), "{version}");
    }
    for version in [
        "0.3.5",
        "0.3.5-rc.1",
        "0.3.5-betas.1",
        "0.3.5-beta",
        "v0.3.5-beta.1",
        "0.3-beta.1",
        "",
        "garbage",
    ] {
        assert!(!is_beta(version), "{version}");
    }
    let newer_than = [
        // A later night, or a later run the same night.
        ("0.3.5-beta.20261108.27", BETA),
        (BETA, "0.3.5-beta.20261107.25"),
        // Numbers compare as numbers, not text.
        ("0.3.5-beta.20261107.100", BETA),
        // Dated builds sort above the hand-made -beta.1, below the release.
        (BETA, "0.3.5-beta.1"),
        ("0.3.5", BETA),
        (BETA, "0.3.4"),
        ("0.3.6-beta.20261201.40", "0.3.5"),
    ];
    for (candidate, current) in newer_than {
        assert!(newer(candidate, current), "{candidate} > {current}");
        assert!(!newer(current, candidate), "{current} < {candidate}");
    }
    for (candidate, current) in [
        (BETA, BETA),
        // A higher run on an earlier night is older.
        ("0.3.5-beta.20261106.30", BETA),
        // Build metadata does not make a version newer.
        ("0.3.5-beta.20261107.26+ci.2", BETA),
        ("garbage", BETA),
        (BETA, "garbage"),
    ] {
        assert!(!newer(candidate, current), "{candidate} vs {current}");
    }
}

#[test]
fn the_beta_release_names_its_version_and_hash_in_the_body_nightly_writes() {
    let endpoints = Endpoints::production();
    let body = beta_body(BETA, &SHA.to_uppercase());
    // A body edited on Windows may have CRLF line endings.
    for body in [body.clone(), body.replace('\n', "\r\n")] {
        let data = beta_github(&body, &beta_installer(), 9, SHA, serde_json::json!({}));
        let listing = parse_beta(&data, &endpoints).unwrap();
        assert_eq!((listing.release, listing.size), (beta(BETA), 9));
    }
}

#[test]
fn a_beta_with_a_missing_or_malformed_version_or_hash_is_refused() {
    let endpoints = Endpoints::production();
    let url = beta_installer();
    let none = || serde_json::json!({});
    let body = beta_body(BETA, SHA);
    let no_version = body.replace(
        "Version 0.3.5-beta.20261107.26, from the Beta channel",
        "From the Beta channel",
    );
    let two_versions = format!("Version 0.3.5-beta.20261108.27, from the Beta channel\n{body}");
    let no_hash = body.replace(SHA, "");
    let two_hashes = format!(
        "{body}\nSHA-256 of EternalMonitor-Setup-beta.exe:\n\n```\n{}\n```\n",
        "0".repeat(64)
    );
    let malformed = [
        beta_github(&beta_body("0.3.5", SHA), &url, 9, SHA, none()),
        beta_github(&beta_body("0.3.5-rc.1", SHA), &url, 9, SHA, none()),
        beta_github(&beta_body("0.3.5-beta.1+ci.2", SHA), &url, 9, SHA, none()),
        beta_github(&beta_body("0.3.5-beta.01", SHA), &url, 9, SHA, none()),
        beta_github(
            &beta_body("v0.3.5-beta.20261107.26", SHA),
            &url,
            9,
            SHA,
            none(),
        ),
        beta_github(&no_version, &url, 9, SHA, none()),
        beta_github(&two_versions, &url, 9, SHA, none()),
        beta_github(&no_hash, &url, 9, SHA, none()),
        beta_github(&beta_body(BETA, &SHA[..63]), &url, 9, SHA, none()),
        beta_github(
            &beta_body(BETA, &SHA.replace('b', "g")),
            &url,
            9,
            SHA,
            none(),
        ),
        beta_github(&two_hashes, &url, 9, SHA, none()),
        beta_github(&body, &url, 9, SHA, serde_json::json!({ "body": null })),
        // The installer and the signed manifest's files must be there.
        beta_github(
            &body,
            &url,
            9,
            SHA,
            serde_json::json!({ "asset": { "name": "EternalMonitor-Setup.exe" } }),
        ),
        beta_github(
            &body,
            &url,
            9,
            SHA,
            serde_json::json!({ "drop": ["beta-manifest.txt"] }),
        ),
        beta_github(
            &body,
            &url,
            9,
            SHA,
            serde_json::json!({ "drop": ["beta-manifest.sig"] }),
        ),
        b"<html>rate limited</html>".to_vec(),
    ];
    for data in malformed {
        assert!(
            matches!(
                parse_beta(&data, &endpoints),
                Err(UpdateError::BadManifest(_))
            ),
            "{}",
            String::from_utf8_lossy(&data)
        );
    }
    let other = "0".repeat(64);
    let unsafe_releases = [
        beta_github(
            &body,
            &url,
            9,
            SHA,
            serde_json::json!({ "tag_name": "v0.3.5" }),
        ),
        beta_github(&body, &url, 9, SHA, serde_json::json!({ "draft": true })),
        beta_github(
            &body,
            &url,
            9,
            SHA,
            serde_json::json!({ "prerelease": false }),
        ),
        // GitHub's digest of the installer must be there and agree.
        beta_github(
            &body,
            &url,
            9,
            SHA,
            serde_json::json!({ "asset": { "digest": null } }),
        ),
        beta_github(&body, &url, 9, &other, none()),
        // Mid-publish: the new installer is up, the body still names the old one.
        beta_github(&beta_body(BETA, &other), &url, 9, SHA, none()),
        beta_github(&body, &url.replace("https:", "http:"), 9, SHA, none()),
        beta_github(&body, &production_installer("0.3.5"), 9, SHA, none()),
        beta_github(&body, &url, 0, SHA, none()),
        beta_github(&body, &url, MAX_INSTALLER_BYTES + 1, SHA, none()),
    ];
    for data in unsafe_releases {
        assert!(
            matches!(
                parse_beta(&data, &endpoints),
                Err(UpdateError::UnsafeDownload(_))
            ),
            "{}",
            String::from_utf8_lossy(&data)
        );
    }
}

#[test]
fn a_stable_install_is_never_offered_a_beta() {
    for current in ["0.3.4", "0.3.4-rc.1"] {
        let mut s = State::new(current, true, Saved::default());
        assert!(!s.beta_updates, "{current}");
        // Even with a Beta saved (an install that was a Beta before).
        s.finish_beta(Ok(beta(BETA)));
        s.finish_check(1000, false, Ok(release("0.3.3")));
        assert_eq!(s.notice(1000), None);
        assert!(s.update_now().is_none());
        // The next stable release is offered as before.
        s.finish_check(1000 + DAY, false, Ok(release("0.3.5")));
        assert_eq!(
            s.notice(1000 + DAY),
            Some(Notice::Available("0.3.5".into()))
        );
    }
}

#[test]
fn a_beta_install_is_offered_the_newer_beta_and_never_an_older_one() {
    let mut s = beta_state(Saved::default());
    assert!(s.beta_updates);
    s.finish_beta(Ok(beta(BETA)));
    s.finish_check(1000, false, Ok(release("0.3.4")));
    assert_eq!(s.check, CheckStatus::Available);
    assert_eq!(s.notice(1000), Some(Notice::Available(BETA.into())));
    match s.update_now() {
        Some(Command::Download(release)) => assert_eq!(release, beta(BETA)),
        _ => panic!("Update now downloads the Beta"),
    }

    for version in [
        OLD_BETA,
        "0.3.5-beta.20261104.30",
        "0.3.4-beta.20261020.3",
        "0.3.5-beta.1",
    ] {
        let mut s = beta_state(Saved::default());
        s.finish_beta(Ok(beta(version)));
        s.finish_check(1000, false, Ok(release("0.3.4")));
        assert_eq!(s.check, CheckStatus::UpToDate, "{version}");
        assert_eq!(s.notice(1000), None, "{version}");
        assert!(s.update_now().is_none(), "{version}");
    }
}

#[test]
fn a_newer_stable_release_wins_over_the_beta() {
    let mut s = beta_state(Saved::default());
    s.finish_beta(Ok(beta(BETA)));
    s.finish_check(1000, false, Ok(release("0.3.5")));
    assert_eq!(s.notice(1000), Some(Notice::Available("0.3.5".into())));
    assert_eq!(
        s.available().map(|release| release.installer.clone()),
        Some(production_installer("0.3.5"))
    );
    // A Beta of the release after it is newer still.
    s.finish_beta(Ok(beta("0.3.6-beta.20261201.40")));
    s.finish_check(1000 + DAY, false, Ok(release("0.3.5")));
    assert_eq!(
        s.notice(1000 + DAY),
        Some(Notice::Available("0.3.6-beta.20261201.40".into()))
    );
}

#[test]
fn a_refused_beta_is_not_offered_and_offline_keeps_the_last_one() {
    let endpoints = Endpoints::production();
    let mut s = beta_state(Saved::default());
    s.finish_beta(Ok(beta(BETA)));
    s.finish_check(1000, false, Ok(release("0.3.4")));
    // Offline: the saved Beta is still offered.
    s.finish_beta(Err(UpdateError::Network("offline".into())));
    s.finish_check(
        1000 + DAY,
        false,
        Err(UpdateError::Network("offline".into())),
    );
    assert_eq!(s.notice(1000 + DAY), Some(Notice::Available(BETA.into())));
    // A release with no hash replaces it: neither is offered.
    let no_hash = beta_github(
        &beta_body(BETA, ""),
        &beta_installer(),
        9,
        SHA,
        serde_json::json!({}),
    );
    s.finish_beta(parse_beta(&no_hash, &endpoints).map(|listing| listing.release));
    s.finish_check(1000 + 2 * DAY, false, Ok(release("0.3.4")));
    assert_eq!(s.saved.beta, None);
    assert!(matches!(s.check, CheckStatus::Failed(_)));
    assert_eq!(s.notice(1000 + 2 * DAY), None);
    // So does one whose installer GitHub hashes differently.
    s.finish_beta(Ok(beta(BETA)));
    let swapped = beta_github(
        &beta_body(BETA, SHA),
        &beta_installer(),
        9,
        &"0".repeat(64),
        serde_json::json!({}),
    );
    s.finish_beta(parse_beta(&swapped, &endpoints).map(|listing| listing.release));
    assert_eq!(s.saved.beta, None);
}

/// "You have the latest version" is said only when everything asked for
/// answered.
#[test]
fn a_beta_that_could_not_be_looked_for_is_no_latest_version() {
    let offline = || Err(UpdateError::Network("offline".into()));
    let mut wants = State::new("0.3.4", true, Saved::default());
    wants.beta_updates = true;
    for mut s in [wants, beta_state(Saved::default())] {
        s.finish_beta(offline());
        s.finish_check(1000, true, Ok(release("0.3.4")));
        assert_eq!(s.check, CheckStatus::Failed(CheckProblem::Network));
        assert_eq!(s.notice(1000), None);
        // Asked again with GitHub back.
        s.finish_beta(Ok(beta(OLD_BETA)));
        s.finish_check(2000, true, Ok(release("0.3.4")));
        if s.current == OLD_BETA {
            assert_eq!(s.check, CheckStatus::UpToDate);
        } else {
            assert_eq!(s.check, CheckStatus::Available);
        }
        // What was found before is offered as ever.
        s.finish_beta(Ok(beta(BETA)));
        s.finish_check(3000, true, Ok(release("0.3.4")));
        s.finish_beta(offline());
        s.finish_check(4000, true, Ok(release("0.3.4")));
        assert_eq!(s.check, CheckStatus::Failed(CheckProblem::Network));
        assert_eq!(s.notice(4000), Some(Notice::Available(BETA.into())));
        // Betas were turned off while the check ran.
        s.finish_beta(offline());
        s.beta_updates = false;
        s.finish_check(5000, true, Ok(release("0.3.4")));
        assert_eq!(s.check, CheckStatus::UpToDate);
    }
}

/// A finished version whose user turned on "Get Beta updates": the same
/// offer and the same refusals as on a Beta, and the way back.
#[test]
fn a_finished_version_that_wants_betas_gets_only_signed_ones() {
    let stable = |saved| {
        let mut s = State::new("0.3.4", true, saved);
        s.beta_updates = true;
        s
    };
    let payload = b"MZ fake beta installer";
    let (_, fetched) = fetch_site(BetaSite::signed(BETA, payload));
    let mut s = stable(Saved::default());
    s.finish_beta(Ok(fetched.unwrap()));
    s.finish_check(1000, true, Ok(release("0.3.4")));
    // Asked, never by itself.
    assert_eq!(s.notice(1000), Some(Notice::Available(BETA.into())));
    assert_eq!(s.phase, Phase::Idle);
    assert!(matches!(s.update_now(), Some(Command::Download(r)) if r.version == BETA));
    s.cancel();

    // Signed by somebody else: the production key refuses the test key's.
    let (endpoints, _) = serve_beta(Arc::new(Mutex::new(BetaSite::signed(BETA, payload))));
    let forged = fetch_beta(&Endpoints {
        beta_key: BETA_PUBLIC_KEY,
        ..endpoints
    });
    let mut refused = stable(Saved::default());
    refused.finish_beta(forged);
    refused.finish_check(1000, true, Ok(release("0.3.4")));
    assert_eq!(refused.notice(1000), None);
    // Nor one older than the newest seen.
    s.finish_beta(Ok(beta("0.3.5-beta.20261106.22")));
    s.finish_check(2000, true, Ok(release("0.3.4")));
    assert_eq!(s.notice(2000), None);

    // Installed, and then the finished version of it comes, in its turn.
    let mut saved = s.saved.clone();
    saved.pending = Some(("0.3.4".into(), BETA.into()));
    saved.rollout_id = install_at_for(0.5, "0.3.5").rollout_id;
    let mut s = State::new(BETA, true, saved);
    assert_eq!(s.notice(2000), Some(Notice::Updated));
    s.later(2000);
    s.finish_beta(Ok(beta(BETA)));
    s.finish_check(ROLLOUT_START, false, Ok(staged("0.3.5")));
    assert_eq!(s.notice(ROLLOUT_START), None);
    let turn = ROLLOUT_START + 4 * DAY;
    assert_eq!(s.notice(turn), Some(Notice::Available("0.3.5".into())));
    // Taken back before anyone clicked.
    s.finish_check(turn, false, Ok(release("0.3.4")));
    assert_eq!(s.notice(turn), None);
    s.finish_check(turn, false, Ok(release("0.3.5")));
    assert!(s.update_now().is_some());

    // Back on a finished version the next Beta is offered, and with the
    // switch off only the next finished version.
    let mut saved = s.saved.clone();
    saved.pending = Some((BETA.into(), "0.3.5".into()));
    let mut s = State::new("0.3.5", true, saved);
    s.beta_updates = true;
    s.later(turn);
    let next = "0.3.6-beta.20261201.40";
    s.finish_beta(Ok(beta(next)));
    s.finish_check(turn, false, Ok(release("0.3.5")));
    assert_eq!(s.notice(turn), Some(Notice::Available(next.into())));
    s.beta_updates = false;
    assert_eq!(s.notice(turn), None);
    s.finish_check(turn, false, Ok(release("0.3.6")));
    assert_eq!(s.notice(turn), Some(Notice::Available("0.3.6".into())));
}

/// Through the worker: with the switch off no request goes to the Betas.
/// The pages an automatic check of `version` asks the website and GitHub for.
fn asked_by(version: &str, gets_betas: bool) -> Vec<String> {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let site = serve(Box::new(move |_, path| {
        seen.lock().push(path.to_string());
        (404, vec![], Vec::new())
    }));
    let mut s = State::new(version, true, Saved::default());
    s.beta_updates = gets_betas;
    let mut worker = worker(
        s,
        Arc::new(Mutex::new(crate::transport::session::Session::new(1))),
    );
    worker.endpoints = Endpoints::local(&site).unwrap();
    let (tx, rx) = mpsc::channel();
    tx.send(Command::Check { manual: false }).unwrap();
    drop(tx);
    worker.run(rx);
    let asked = asked.lock().clone();
    assert!(asked.contains(&"/latest.json".to_string()), "{asked:?}");
    asked
}

#[test]
fn a_finished_version_never_asks_for_betas_by_itself() {
    for wants in [false, true] {
        let asked = asked_by("0.3.4", wants);
        let betas = asked.iter().any(|path| path.contains("beta"));
        assert_eq!(betas, wants, "{asked:?}");
    }
}

/// From the settings a finished version left behind to what the next one asks
/// for, at its first start and at every one after it.
#[test]
fn old_settings_of_a_finished_version_never_lead_to_the_beta() {
    use crate::settings::SettingsFile;
    for beta_updates in ["true", "false"] {
        let old = format!(
            r#"{{"bitrate_mbps":15,"target_fps":60,"start_on_boot":true,"check_for_updates":true,"beta_updates":{beta_updates}}}"#
        );
        let mut settings: SettingsFile = serde_json::from_str(&old).unwrap();
        for start in 1..=2 {
            assert!(!settings.try_beta, "start {start} of {old}");
            let asked = asked_by("0.4.0", settings.gets_betas("0.4.0"));
            println!("start {start}, beta_updates {beta_updates}: asked for {asked:?}");
            assert!(!asked.iter().any(|path| path.contains("beta")), "{asked:?}");
            // As the window saves them.
            let saved = serde_json::to_string(&settings).unwrap();
            settings = serde_json::from_str(&saved).unwrap();
        }
    }
}

#[test]
fn turning_beta_updates_off_offers_only_stable_releases() {
    let mut s = beta_state(Saved::default());
    s.finish_beta(Ok(beta(BETA)));
    s.finish_check(1000, false, Ok(release("0.3.4")));
    assert_eq!(s.notice(1000), Some(Notice::Available(BETA.into())));
    s.beta_updates = false;
    assert_eq!(s.notice(1000), None);
    s.finish_check(1000 + DAY, false, Ok(release("0.3.5")));
    assert_eq!(
        s.notice(1000 + DAY),
        Some(Notice::Available("0.3.5".into()))
    );
}

#[test]
fn later_on_a_beta_covers_the_next_nights_too() {
    let mut s = beta_state(Saved::default());
    s.finish_beta(Ok(beta(BETA)));
    s.finish_check(1000, false, Ok(release("0.3.4")));
    assert_eq!(s.later(1000), Some(Again::InAWeek));
    let next = "0.3.5-beta.20261108.27";
    s.finish_beta(Ok(beta(next)));
    s.finish_check(2000, false, Ok(release("0.3.4")));
    assert_eq!(s.notice(1000 + 7 * DAY - 1), None);
    assert_eq!(
        s.notice(1000 + 7 * DAY),
        Some(Notice::Available(next.into()))
    );
}

#[test]
fn relaunch_after_a_beta_update_reports_whether_it_finished() {
    let saved = Saved {
        pending: Some((OLD_BETA.into(), BETA.into())),
        beta: Some(beta(BETA)),
        ..Saved::default()
    };
    let updated = State::new(BETA, true, saved.clone());
    assert_eq!(updated.notice(0), Some(Notice::Updated));
    let failed = State::new(OLD_BETA, true, saved);
    assert!(
        matches!(failed.notice(0), Some(Notice::Failed(_))),
        "{:?}",
        failed.notice(0)
    );
}

/// A published, test-only seed (scripts/test_sign_beta_manifest.py signs
/// with it too).
const TEST_SEED: [u8; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31,
];

fn test_key() -> ring::signature::Ed25519KeyPair {
    ring::signature::Ed25519KeyPair::from_seed_unchecked(&TEST_SEED).unwrap()
}

fn test_public_key() -> [u8; 32] {
    use ring::signature::KeyPair;
    test_key().public_key().as_ref().try_into().unwrap()
}

/// What the fake GitHub publishes for the Beta: `version` with `published`
/// as its installer, which downloads as `served`; the manifest and
/// signature, or `None` for no such asset. With `status`, the listed
/// manifest's download answers that HTTP status instead.
#[derive(Clone)]
struct BetaSite {
    version: String,
    published: Vec<u8>,
    served: Vec<u8>,
    manifest: Option<Vec<u8>>,
    signature: Option<Vec<u8>>,
    status: Option<u16>,
}

impl BetaSite {
    /// Signed with the test key.
    fn signed(version: &str, published: &[u8]) -> Self {
        let mut site = Self {
            version: version.into(),
            published: published.to_vec(),
            served: published.to_vec(),
            manifest: None,
            signature: None,
            status: None,
        };
        site.sign(BetaManifest {
            version: version.into(),
            sha256: sha_of(published),
            size: published.len() as u64,
        });
        site
    }

    fn sign(&mut self, manifest: BetaManifest) {
        let text = manifest.text().into_bytes();
        self.signature = Some(test_key().sign(&text).as_ref().to_vec());
        self.manifest = Some(text);
    }
}

/// Serves `site` like GitHub, and a latest.json naming 0.3.4, until the
/// test ends. The endpoints trust the test key. Counts reads of the Beta.
fn serve_beta(site: Arc<Mutex<BetaSite>>) -> (Endpoints, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = reads.clone();
    let base = serve(Box::new(move |base, path| {
        let site = site.lock().clone();
        let folder = format!("{base}/releases/download/beta");
        let found = |data: Option<Vec<u8>>| match data {
            Some(data) => (200, vec![], data),
            None => (404, vec![], Vec::new()),
        };
        match path {
            "/latest.json" => (
                200,
                vec![],
                manifest(
                    "0.3.4",
                    &format!("{base}/releases/download/v0.3.4/EternalMonitor-Setup.exe"),
                    SHA,
                ),
            ),
            "/repos/sidebandstudio/EternalMonitor/releases/tags/beta" => {
                counted.fetch_add(1, Ordering::SeqCst);
                let sha = sha_of(&site.published);
                let mut drop = Vec::new();
                if site.manifest.is_none() {
                    drop.push(BETA_MANIFEST_NAME);
                }
                if site.signature.is_none() {
                    drop.push(BETA_SIGNATURE_NAME);
                }
                let listing = beta_github(
                    &beta_body(&site.version, &sha),
                    &format!("{folder}/EternalMonitor-Setup-beta.exe"),
                    site.published.len() as u64,
                    &sha,
                    serde_json::json!({ "drop": drop }),
                );
                (200, vec![], listing)
            }
            // Downloads redirect to an asset host, as on GitHub.
            "/releases/download/beta/EternalMonitor-Setup-beta.exe" => (
                302,
                vec![("Location".into(), "/assets/installer".into())],
                Vec::new(),
            ),
            "/releases/download/beta/beta-manifest.txt" => (
                302,
                vec![("Location".into(), "/assets/manifest".into())],
                Vec::new(),
            ),
            "/assets/installer" => (200, vec![], site.served),
            "/assets/manifest" => match site.status {
                Some(status) => (status, vec![], Vec::new()),
                None => found(site.manifest),
            },
            "/releases/download/beta/beta-manifest.sig" => found(site.signature),
            _ => (404, vec![], Vec::new()),
        }
    }));
    let endpoints = Endpoints {
        beta_key: test_public_key(),
        ..Endpoints::local(&base).unwrap()
    };
    (endpoints, reads)
}

fn fetch_site(site: BetaSite) -> (Endpoints, Result<Release, UpdateError>) {
    let (endpoints, _) = serve_beta(Arc::new(Mutex::new(site)));
    let result = fetch_beta(&endpoints);
    (endpoints, result)
}

#[test]
fn the_beta_manifest_parses_only_in_its_canonical_form() {
    let fixture = include_str!("../../../scripts/fixtures/beta-manifest.txt").replace("\r\n", "\n");
    let parsed = BetaManifest::parse(fixture.as_bytes()).unwrap();
    assert_eq!(
        parsed,
        BetaManifest {
            version: BETA.into(),
            sha256: "ab".repeat(32),
            size: 63_301_683,
        }
    );
    assert_eq!(parsed.text(), fixture);
    let variants = [
        fixture.replace('\n', "\r\n"),
        fixture.trim_end().to_string(),
        format!("{fixture}\n"),
        format!("{fixture}note=x\n"),
        fixture.replace("manifest 1", "manifest 2"),
        fixture.replace(&"ab".repeat(32), &"AB".repeat(32)),
        fixture.replace(&"ab".repeat(32), &"ab".repeat(31)),
        fixture.replace("size=63301683", "size=063301683"),
        fixture.replace("size=63301683", "size= 63301683"),
        fixture.replace("size=63301683", "size=-1"),
        fixture.replace("Setup-beta.exe", "Setup.exe"),
        fixture.replace(BETA, "0.3.5"),
        fixture.replace(BETA, "0.3.5-beta.01"),
        fixture.replace(BETA, &format!("{BETA}+ci.1")),
        fixture.replace("version=", "version = "),
        fixture.replace("sha256=", "sha256:"),
    ];
    for text in variants {
        assert_eq!(BetaManifest::parse(text.as_bytes()), None, "{text:?}");
    }
    assert_eq!(BetaManifest::parse(b"\xff\xfe"), None);
}

/// Ed25519 is deterministic: ring signs the fixture to the bytes OpenSSL
/// made with the same test seed, the way scripts/sign_beta_manifest.py signs.
#[test]
fn a_manifest_signed_by_the_release_script_verifies_here() {
    let manifest =
        include_str!("../../../scripts/fixtures/beta-manifest.txt").replace("\r\n", "\n");
    let signature = include_bytes!("../../../scripts/fixtures/beta-manifest.test.sig");
    assert_eq!(test_key().sign(manifest.as_bytes()).as_ref(), signature);
    let listing = BetaListing {
        release: Release {
            sha256: "ab".repeat(32),
            ..beta(BETA)
        },
        size: 63_301_683,
        manifest: String::new(),
        signature: String::new(),
    };
    assert_eq!(
        check_beta_manifest(&listing, manifest.as_bytes(), signature, &test_public_key()),
        Ok(())
    );
    // Not by the production key.
    assert!(matches!(
        check_beta_manifest(&listing, manifest.as_bytes(), signature, &BETA_PUBLIC_KEY),
        Err(UpdateError::UnsafeDownload(_))
    ));
}

#[test]
fn the_pinned_key_is_the_published_public_key() {
    assert_eq!(
        hex(&BETA_PUBLIC_KEY),
        "82c2af21c685d2c042c51f72a34c78bdb5d004bad89e75a8306a43224d16ec5a"
    );
    assert_eq!(Endpoints::production().beta_key, BETA_PUBLIC_KEY);
    assert_eq!(
        Endpoints::local("http://127.0.0.1:1").unwrap().beta_key,
        BETA_PUBLIC_KEY
    );
}

#[test]
fn a_beta_is_offered_only_with_a_valid_signed_manifest() {
    let payload = b"MZ fake beta installer";
    let (_, fetched) = fetch_site(BetaSite::signed(BETA, payload));
    let fetched = fetched.unwrap();
    assert_eq!(
        (fetched.version.as_str(), fetched.sha256.as_str()),
        (BETA, sha_of(payload).as_str())
    );
    let mut s = beta_state(Saved::default());
    s.finish_beta(Ok(fetched));
    s.finish_check(1000, false, Ok(release("0.3.4")));
    assert_eq!(s.notice(1000), Some(Notice::Available(BETA.into())));

    let good = BetaSite::signed(BETA, payload);
    let manifest = |version: &str, sha256: String, size: usize| BetaManifest {
        version: version.into(),
        sha256,
        size: size as u64,
    };
    let mut flipped = good.clone();
    flipped.manifest.as_mut().unwrap()[40] ^= 1;
    let mut other_sha = good.clone();
    other_sha.sign(manifest(BETA, "0".repeat(64), payload.len()));
    let mut other_size = good.clone();
    other_size.sign(manifest(BETA, sha_of(payload), payload.len() + 1));
    let mut other_version = good.clone();
    other_version.sign(manifest(
        "0.3.5-beta.20261108.27",
        sha_of(payload),
        payload.len(),
    ));
    let mut crlf = good.clone();
    let text = String::from_utf8(good.manifest.clone().unwrap())
        .unwrap()
        .replace('\n', "\r\n");
    crlf.signature = Some(test_key().sign(text.as_bytes()).as_ref().to_vec());
    crlf.manifest = Some(text.into_bytes());
    let mut short = good.clone();
    short.signature.as_mut().unwrap().pop();
    let mut no_signature = good.clone();
    no_signature.signature = None;
    let mut no_manifest = good.clone();
    no_manifest.manifest = None;
    // The nightly published a new build that nobody has signed yet.
    let mut unsigned_build = good.clone();
    unsigned_build.version = "0.3.5-beta.20261108.27".into();
    unsigned_build.published = b"MZ next beta installer".to_vec();
    let cases = [
        ("flipped byte", flipped),
        ("manifest sha differs from the body", other_sha),
        ("manifest size differs from the asset", other_size),
        ("manifest version differs from the body", other_version),
        ("signed, but not canonical", crlf),
        ("63-byte signature", short),
        ("missing signature", no_signature),
        ("missing manifest", no_manifest),
        ("unsigned new build", unsigned_build),
    ];
    for (name, site) in cases {
        let (_, fetched) = fetch_site(site);
        assert!(
            matches!(
                fetched,
                Err(UpdateError::UnsafeDownload(_)
                    | UpdateError::BadManifest(_)
                    | UpdateError::NotOffered)
            ),
            "{name}: {fetched:?}"
        );
        // A build waiting for its signature is an everyday thing on GitHub.
        let waits = name == "unsigned new build";
        assert_eq!(fetched == Err(UpdateError::NotOffered), waits, "{name}");
        // No offer, and the Beta saved before is not offered either.
        let mut s = beta_state(Saved {
            beta: Some(beta(BETA)),
            ..Saved::default()
        });
        s.finish_beta(fetched);
        s.finish_check(1000, false, Ok(release("0.3.4")));
        assert_eq!(s.notice(1000), None, "{name}");
        assert_eq!(s.check == CheckStatus::UpToDate, waits, "{name}");
    }

    // Signed with another key: the production key does not trust the test key.
    let (endpoints, _) = serve_beta(Arc::new(Mutex::new(good)));
    let production = Endpoints {
        beta_key: BETA_PUBLIC_KEY,
        ..endpoints
    };
    assert!(
        matches!(fetch_beta(&production), Err(UpdateError::UnsafeDownload(why)) if why.contains("signature")),
    );
}

#[test]
fn a_signed_beta_that_is_not_newer_is_not_offered() {
    for version in [OLD_BETA, "0.3.5-beta.20261104.30", "0.3.4-beta.1"] {
        let (_, fetched) = fetch_site(BetaSite::signed(version, b"MZ old beta installer"));
        let mut s = beta_state(Saved::default());
        s.finish_beta(fetched);
        assert_eq!(
            s.saved.beta.as_ref().map(|r| r.version.as_str()),
            Some(version)
        );
        s.finish_check(1000, false, Ok(release("0.3.4")));
        assert_eq!(s.notice(1000), None, "{version}");
    }
}

#[test]
fn a_beta_downloads_and_is_verified_like_a_stable_release() {
    let payload = b"MZ fake beta installer".to_vec();
    let (endpoints, release) = fetch_site(BetaSite::signed(BETA, &payload));
    let release = release.unwrap();
    let path = download_case(&endpoints, &release).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), payload);
    assert!(eternal_updater::open_verified(&path, &release.sha256).is_ok());
    std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();

    // The downloaded file must be the one the signed manifest names.
    let mut swapped = BetaSite::signed(BETA, &payload);
    swapped.served = b"MZ evil beta installer".to_vec();
    let (endpoints, release) = fetch_site(swapped);
    let error = download_case(&endpoints, &release.unwrap()).unwrap_err();
    assert!(
        matches!(&error, UpdateError::UnsafeDownload(why) if why.contains("SHA-256")),
        "{error}"
    );

    // The release now names another Beta than the one chosen.
    let (endpoints, release) = fetch_site(BetaSite::signed(BETA, &payload));
    let chosen = Release {
        version: OLD_BETA.into(),
        ..release.unwrap()
    };
    let error = download_case(&endpoints, &chosen).unwrap_err();
    assert!(
        matches!(&error, UpdateError::UnsafeDownload(why) if why.contains("changed")),
        "{error}"
    );
}

/// Through the worker against a fake website and GitHub: a stable install
/// never asks for the Beta, a Beta install offers it, and a Beta published
/// after the check replaces the offer before anything downloads.
#[test]
fn the_worker_reads_the_beta_only_for_a_beta_build_and_again_before_downloading() {
    use std::sync::atomic::Ordering;
    let site = Arc::new(Mutex::new(BetaSite::signed(
        BETA,
        b"MZ fake beta installer",
    )));
    let (endpoints, beta_reads) = serve_beta(site.clone());
    let run = |state: &Arc<Mutex<State>>, command: Command| {
        let (tx, rx) = mpsc::channel();
        tx.send(command).unwrap();
        drop(tx);
        Worker {
            state: state.clone(),
            path: None,
            endpoints: endpoints.clone(),
            session: Arc::new(Mutex::new(crate::transport::session::Session::new(1))),
            wake: Arc::new(|| {}),
        }
        .run(rx);
    };

    let stable = Arc::new(Mutex::new(State::new("0.3.4", true, Saved::default())));
    run(&stable, Command::Check { manual: false });
    assert_eq!(stable.lock().check, CheckStatus::UpToDate);
    assert_eq!(
        beta_reads.load(Ordering::SeqCst),
        0,
        "a stable install never asks"
    );

    let state = Arc::new(Mutex::new(beta_state(Saved::default())));
    run(&state, Command::Check { manual: false });
    assert_eq!(beta_reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        state.lock().notice(now_secs()),
        Some(Notice::Available(BETA.into()))
    );
    let Some(Command::Download(chosen)) = state.lock().update_now() else {
        panic!("Update now downloads the Beta");
    };
    let next = "0.3.5-beta.20261108.27";
    *site.lock() = BetaSite::signed(next, b"MZ next beta installer");
    run(&state, Command::Download(chosen));
    assert_eq!(beta_reads.load(Ordering::SeqCst), 2);
    let state = state.lock();
    assert_eq!(state.phase, Phase::Idle, "nothing downloaded");
    assert_eq!(
        state.notice(now_secs()),
        Some(Notice::Available(next.into()))
    );
}

#[test]
fn a_manifest_file_that_is_not_served_or_too_large_drops_the_beta() {
    let good = BetaSite::signed(BETA, b"MZ fake beta installer");
    let mut large = good.clone();
    large.manifest = Some(vec![b'a'; MAX_MANIFEST_BYTES as usize + 1]);
    let mut missing = good.clone();
    missing.status = Some(404);
    let mut failing = good.clone();
    failing.status = Some(500);
    for (name, site) in [("too large", large), ("404", missing), ("500", failing)] {
        let (_, fetched) = fetch_site(site);
        assert!(
            matches!(fetched, Err(UpdateError::BadManifest(_))),
            "{name}: {fetched:?}"
        );
        let mut s = beta_state(Saved {
            beta: Some(beta(BETA)),
            ..Saved::default()
        });
        s.finish_beta(fetched);
        assert_eq!(s.saved.beta, None, "{name}");
    }
}

#[test]
fn the_download_checks_the_signed_manifest_again() {
    let payload = b"MZ fake beta installer";
    let site = Arc::new(Mutex::new(BetaSite::signed(BETA, payload)));
    let (endpoints, _) = serve_beta(site.clone());
    let release = fetch_beta(&endpoints).unwrap();
    // Between the check and the download, the manifest stops verifying.
    site.lock().manifest.as_mut().unwrap()[40] ^= 1;
    let error = download_case(&endpoints, &release).unwrap_err();
    assert!(
        matches!(&error, UpdateError::UnsafeDownload(why) if why.contains("signature")),
        "{error}"
    );
    let mut unsigned = BetaSite::signed(BETA, payload);
    unsigned.signature = None;
    *site.lock() = unsigned;
    assert!(matches!(
        download_case(&endpoints, &release),
        Err(UpdateError::BadManifest(_))
    ));
}

#[test]
fn an_older_signed_beta_than_one_verified_before_is_refused() {
    let older = "0.3.5-beta.20261106.22";
    let next = "0.3.5-beta.20261108.27";
    let mut s = beta_state(Saved::default());
    s.finish_beta(Ok(beta(BETA)));
    s.finish_check(1000, false, Ok(release("0.3.4")));
    assert_eq!(s.notice(1000), Some(Notice::Available(BETA.into())));
    // A replayed older signed Beta, still newer than this build: no offer,
    // also after a restart.
    s.finish_beta(Ok(beta(older)));
    s.finish_check(2000, false, Ok(release("0.3.4")));
    assert_eq!(s.notice(2000), None);
    assert_eq!(s.check, CheckStatus::Failed(CheckProblem::Verification));
    assert_eq!(s.saved.beta_highest.as_deref(), Some(BETA));
    let mut s = beta_state(s.saved.clone());
    s.finish_beta(Ok(beta(older)));
    s.finish_check(3000, false, Ok(release("0.3.4")));
    assert_eq!(s.notice(3000), None);
    // The same Beta again, or a newer one, is offered.
    s.finish_beta(Ok(beta(BETA)));
    s.finish_check(4000, false, Ok(release("0.3.4")));
    assert_eq!(s.notice(4000), Some(Notice::Available(BETA.into())));
    s.finish_beta(Ok(beta(next)));
    s.finish_check(5000, false, Ok(release("0.3.4")));
    assert_eq!(s.notice(5000), Some(Notice::Available(next.into())));
    assert_eq!(s.saved.beta_highest.as_deref(), Some(next));
}

#[test]
fn beta_fixes_are_opt_in_and_match_the_exact_issue_and_source_build() {
    let list = br#"{"schema":1,"fixes":[{"issue":"second_screen_tasks","affected":["0.3.6","0.3.9"],"beta":"0.3.8-beta.7"}]}"#;
    let unexpected = || panic!("no manifest request for an unrelated issue or version");
    assert_eq!(
        matching_fix(list, "second_screen_tasks", "0.3.6", None, || Ok(
            "0.3.8-beta.7".into()
        ))
        .unwrap()
        .as_deref(),
        Some("0.3.8-beta.7")
    );
    for (issue, current) in [
        ("second_screen_tasks", "0.3.9"),
        ("second_screen_tasks", "0.3.7"),
        ("usb_service", "0.3.6"),
    ] {
        assert_eq!(
            matching_fix(list, issue, current, None, unexpected).unwrap(),
            None
        );
    }
    let stable =
        br#"{"schema":1,"fixes":[{"issue":"usb_service","affected":["0.3.6"],"beta":"0.3.8"}]}"#;
    assert_eq!(
        matching_fix(stable, "usb_service", "0.3.6", None, unexpected).unwrap(),
        None
    );
    assert!(matching_fix(b"{}", "usb_service", "0.3.6", None, unexpected).is_err());
    assert!(matching_fix(
        include_bytes!("../../../docs/beta-fixes.json"),
        "usb_service",
        "0.0.0",
        None,
        unexpected
    )
    .is_ok());
}

#[test]
fn a_stale_fix_cannot_hide_the_matching_verified_beta() {
    let list = br#"{"schema":1,"fixes":[
        {"issue":"second_screen_tasks","affected":["0.3.6"],"beta":"0.3.8-beta.7"},
        {"issue":"second_screen_tasks","affected":["0.3.6"],"beta":"0.3.8-beta.8"}
    ]}"#;
    let check = |published: &str| {
        matching_fix(list, "second_screen_tasks", "0.3.6", None, || {
            Ok(published.to_owned())
        })
        .unwrap()
    };
    assert_eq!(check("0.3.8-beta.8").as_deref(), Some("0.3.8-beta.8"));
    assert_eq!(check("0.3.8-beta.7").as_deref(), Some("0.3.8-beta.7"));
    assert_eq!(check("0.3.8-beta.9"), None);
    // Published again after this PC verified a newer one: refused, as the
    // updater does.
    for (highest, offered) in [
        ("0.3.8-beta.8", None),
        ("0.3.8-beta.7", Some("0.3.8-beta.7")),
    ] {
        let found = matching_fix(list, "second_screen_tasks", "0.3.6", Some(highest), || {
            Ok("0.3.8-beta.7".into())
        });
        assert_eq!(found.unwrap().as_deref(), offered);
    }
    assert!(
        matching_fix(list, "second_screen_tasks", "0.3.6", None, || {
            Err(UpdateError::BadManifest("verification failed".into()))
        })
        .is_err()
    );
}

/// Before the cable takes an iPad: only an old reading is repeated, once
/// however often it is asked for, and never against the user's choice.
#[test]
fn the_settings_are_read_again_before_the_cable_takes_an_ipad() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reads = Arc::new(AtomicUsize::new(0));
    let served = reads.clone();
    let base = serve(Box::new(move |_, _| {
        served.fetch_add(1, Ordering::SeqCst);
        (404, vec![], vec![])
    }));
    const HOUR: u64 = 60 * 60;
    for (hours, auto, expected, checked) in [
        (7, true, 1, false),
        (5, true, 0, false),
        (7, false, 0, false),
        // The daily check is due: that reads them, too.
        (25, true, 1, true),
    ] {
        let at = now_secs() - hours * HOUR;
        let state = State::new(
            "0.3.4",
            auto,
            Saved {
                checked_at: Some(at),
                ..Saved::default()
            },
        );
        let worker = Worker {
            endpoints: Endpoints::local(&base).unwrap(),
            ..worker(
                state,
                Arc::new(Mutex::new(crate::transport::session::Session::new(1))),
            )
        };
        let state = worker.state.clone();
        let (tx, rx) = mpsc::channel();
        for _ in 0..3 {
            tx.send(Command::Settings).unwrap();
        }
        drop(tx);
        reads.store(0, Ordering::SeqCst);
        worker.run(rx);
        assert_eq!(reads.load(Ordering::SeqCst), expected, "{hours} h, {auto}");
        assert_eq!(state.lock().saved.checked_at != Some(at), checked);
    }
}

#[test]
fn check_failures_leave_only_the_reason_in_diagnostics() {
    let mut s = beta_state(Saved::default());
    for error in [
        UpdateError::Network("192.0.2.4:1234\nextra line".into()),
        UpdateError::BadManifest("unexpected answer from 192.0.2.4".into()),
        UpdateError::UnsafeDownload("redirect to 192.0.2.4".into()),
    ] {
        let line = logged(|| s.finish_check(1000, true, Err(error.clone())));
        assert_eq!(line.lines().count(), 1);
        assert!(!line.contains("192.0.2.4"));
        assert!(line.contains("WARN"));
        assert!(!crate::telemetry::uploaded(&line).contains("192.0.2.4"));
        let both = logged(|| {
            s.finish_beta(Err(error.clone()));
            s.finish_check(2000, true, Err(UpdateError::Request(CheckProblem::Reset)));
        });
        assert_eq!(both.lines().count(), 1);
        assert!(both.contains("reason=Reset") && both.contains("beta="));
        assert!(!both.contains("192.0.2.4"));
        let beta = logged(|| s.recheck_beta(Err(error)));
        assert_eq!(beta.lines().count(), 1);
        assert!(!beta.contains("192.0.2.4"));
        assert!(beta.contains("WARN"));
    }
}

#[test]
fn the_request_failure_reaches_both_check_results() {
    use std::io::{Error, ErrorKind};
    use CheckProblem::*;
    let tls = || rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
    let io = |kind| ureq::Error::Io(Error::new(kind, "192.0.2.9"));
    for (error, reason) in [
        (io(ErrorKind::NetworkDown), Offline),
        (io(ErrorKind::NetworkUnreachable), Offline),
        (ureq::Error::HostNotFound, NameLookup),
        (ureq::Error::Io(Error::from_raw_os_error(11001)), NameLookup),
        (io(ErrorKind::PermissionDenied), AccessDenied),
        (io(ErrorKind::ConnectionRefused), Refused),
        (io(ErrorKind::ConnectionReset), Reset),
        (ureq::Error::Timeout(ureq::Timeout::Global), Timeout),
        (ureq::Error::Rustls(tls()), Certificate),
        (
            ureq::Error::Io(Error::new(ErrorKind::InvalidData, tls())),
            Certificate,
        ),
        (ureq::Error::Tls("handshake"), Tls),
        (ureq::Error::StatusCode(403), Http(403)),
        (ureq::Error::BodyExceedsLimit(256), UnexpectedReply),
        (ureq::Error::ConnectionFailed, Network),
    ] {
        let request = CheckProblem::request(error);
        let mut s = beta_state(Saved::default());
        let log = logged(|| s.finish_check(1000, true, Err(request.clone())));
        assert_eq!(s.check, CheckStatus::Failed(reason));
        assert!(crate::telemetry::uploaded(&log).contains(&format!("reason={reason:?}")));
        assert!(!log.contains("192.0.2.9"));
        s.finish_beta(Err(request));
        s.finish_check(2000, true, Ok(release("0.3.4")));
        assert_eq!(s.check, CheckStatus::Failed(reason));
        s.finish_beta(Ok(beta(OLD_BETA)));
        s.finish_check(3000, true, Ok(release("0.3.4")));
        assert_eq!(s.check, CheckStatus::UpToDate);
    }
}

#[test]
fn a_page_in_place_of_the_release_is_an_unexpected_reply() {
    let base = serve(Box::new(|_, _| {
        (200, vec![], b"<html>Sign in</html>".to_vec())
    }));
    let result = fetch_manifest(&Endpoints::local(&base).unwrap());
    let mut s = state(Saved::default());
    s.finish_check(1000, true, result);
    assert_eq!(s.check, CheckStatus::Failed(CheckProblem::UnexpectedReply));
    assert!(s.available().is_none());
}
