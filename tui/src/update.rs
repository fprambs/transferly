//! Updates of the terminal client: whether GitHub has a newer release, when to ask again, and the one-line installer that replaces
//! the binary. It only ever contacts GitHub, and a failed check stays silent.

use std::time::Duration;

use url::Url;

/// The latest release of Transferly, as the GitHub API gives it.
pub const RELEASES: &str = "https://api.github.com/repos/fprambs/transferly/releases/latest";

/// The installers published with every release.
const DOWNLOADS: &str = "https://github.com/fprambs/transferly/releases/latest/download";

/// How long to wait between two checks, in seconds.
const DAY: i64 = 24 * 60 * 60;

/// The version of this binary.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Tells whether a day passed since the last check, or none was made yet.
#[must_use]
pub fn due(last: Option<i64>, now: i64) -> bool {
    last.is_none_or(|last| now - last >= DAY)
}

/// Splits a version such as `1.2.3-rc.1` into its numbers and whether it is a final release.
fn parts(version: &str) -> Option<([u64; 3], bool)> {
    let version = version.trim_start_matches('v');
    let (core, pre) = version
        .split_once('-')
        .map_or((version, None), |(core, pre)| (core, Some(pre)));
    let mut numbers = core.split('.').map(str::parse::<u64>);
    let parsed = [
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
    ];
    Some((parsed, pre.is_none()))
}

/// Tells whether `latest` is newer than `current`; a final release is newer than its own prereleases, and versions that cannot be
/// read are never newer.
#[must_use]
pub fn newer(current: &str, latest: &str) -> bool {
    match (parts(current), parts(latest)) {
        (Some(current), Some(latest)) => latest > current,
        _ => false,
    }
}

/// The newest release on GitHub when it is newer than `current`, or nothing when it is not or the check fails.
pub async fn latest(releases: &Url, current: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Release {
        tag_name: String,
    }
    let client = reqwest::Client::builder()
        .user_agent(concat!("transferly-tui/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let release: Release = client
        .get(releases.clone())
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    let version = release.tag_name.trim_start_matches('v').to_owned();
    newer(current, &version).then_some(version)
}

/// The program and arguments that run the installer of the latest release for this system.
#[must_use]
pub fn installer(windows: bool) -> (&'static str, Vec<String>) {
    if windows {
        let script = format!("irm {DOWNLOADS}/transferly-tui-installer.ps1 | iex");
        (
            "powershell",
            vec![
                "-ExecutionPolicy".to_owned(),
                "Bypass".to_owned(),
                "-c".to_owned(),
                script,
            ],
        )
    } else {
        let script = format!(
            "curl --proto '=https' --tlsv1.2 -LsSf {DOWNLOADS}/transferly-tui-installer.sh | sh"
        );
        ("sh", vec!["-c".to_owned(), script])
    }
}

/// Runs `transferly-tui update`: says whether there is a newer release and, if there is, runs the installer with `install`.
///
/// # Errors
///
/// Writing to `out` fails.
#[rustfmt::skip]
pub async fn command(
    out: &mut dyn std::io::Write,
    releases: &Url,
    install: &dyn Fn() -> bool,
) -> std::io::Result<bool> {
    let Some(version) = latest(releases, VERSION).await else {
        writeln!(out, "transferly-tui {VERSION} is the latest version, or GitHub could not be reached.")?;
        return Ok(true);
    };
    writeln!(out, "Installing transferly-tui {version} (this is {VERSION})…")?;
    let installed = install();
    if !installed {
        writeln!(out, "The installer failed; try again or download it from the release page.")?;
    }
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// A check is due after a day or when none was made.
    #[test]
    fn waits_a_day() {
        assert!(due(None, 10));
        assert!(!due(Some(10), 10 + DAY - 1));
        assert!(due(Some(10), 10 + DAY));
    }

    /// Versions compare by their numbers and a final release beats its prereleases.
    #[test]
    fn compares_versions() {
        assert!(newer("1.0.0", "v1.0.1"));
        assert!(newer("1.0.0-rc.1", "1.0.0"));
        assert!(newer("1.9.9", "2.0.0"));
        assert!(!newer("1.0.0", "1.0.0"));
        assert!(!newer("1.0.0", "1.0.0-rc.2"));
        assert!(!newer("1.0.0", "1.0"));
        assert!(!newer("1.0.0", "1.x.0"));
        assert!(!newer("bad", "1.0.0"));
    }

    /// The installer runs through sh or PowerShell with the script of the latest release.
    #[test]
    fn builds_the_installer() {
        let (program, args) = installer(false);
        assert_eq!(program, "sh");
        assert!(args[1].ends_with("transferly-tui-installer.sh | sh"));
        let (program, args) = installer(true);
        assert_eq!(program, "powershell");
        assert!(args[3].starts_with("irm ") && args[3].ends_with("installer.ps1 | iex"));
    }

    /// Serves a release with the given status and tag.
    async fn releases(status: u16, tag: &str) -> (MockServer, Url) {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/latest"))
            .and(header(
                "user-agent",
                concat!("transferly-tui/", env!("CARGO_PKG_VERSION")),
            ))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(serde_json::json!({"tag_name": tag})),
            )
            .mount(&server)
            .await;
        let url = Url::parse(&format!("{}/latest", server.uri())).expect("url");
        (server, url)
    }

    /// Only a newer release is offered; older ones and failures say nothing.
    #[tokio::test]
    async fn asks_github_for_the_latest_release() {
        let (_server, url) = releases(200, "v99.0.0").await;
        assert_eq!(latest(&url, "1.0.0").await.as_deref(), Some("99.0.0"));
        assert_eq!(latest(&url, "99.0.0").await, None);
        let (_failing, url) = releases(500, "v99.0.0").await;
        assert_eq!(latest(&url, "1.0.0").await, None);
        let broken = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&broken)
            .await;
        let url = Url::parse(&broken.uri()).expect("url");
        assert_eq!(latest(&url, "1.0.0").await, None);
        let closed = Url::parse("http://127.0.0.1:9/latest").expect("url");
        assert_eq!(latest(&closed, "1.0.0").await, None);
    }

    /// The command installs a newer release and says when it is already the latest or the installer fails.
    #[tokio::test]
    async fn updates_from_the_command_line() {
        let (_server, url) = releases(200, "v99.0.0").await;
        let mut out = Vec::new();
        assert!(command(&mut out, &url, &|| true).await.expect("written"));
        assert!(String::from_utf8_lossy(&out).contains("Installing transferly-tui 99.0.0"));
        let mut out = Vec::new();
        assert!(!command(&mut out, &url, &|| false).await.expect("written"));
        assert!(String::from_utf8_lossy(&out).contains("The installer failed"));
        let (_old, url) = releases(200, "v0.0.1").await;
        let mut out = Vec::new();
        assert!(command(&mut out, &url, &|| false).await.expect("written"));
        assert!(String::from_utf8_lossy(&out).contains("is the latest version"));
    }
}
