//! Where releases come from: the GitHub release pages of the repository.

use std::time::Duration;

use futures_util::StreamExt;
use reqwest::{redirect, Client};
use semver::Version;

use super::UpdateError;

/// How long opening a connection may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a read may wait for data.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The most redirects a download follows (GitHub sends one, to its storage).
const MAX_REDIRECTS: usize = 5;
/// The largest file downloaded.
const MAX_DOWNLOAD: usize = 200 * 1024 * 1024;

/// The release pages under `base` (`https://github.com/<owner>/<repo>`).
pub struct Source {
    base: String,
    /// Follows no redirect: the answer of `releases/latest` is one.
    pages: Client,
    /// Follows a few redirects, HTTPS only unless built for tests.
    files: Client,
}

impl Source {
    /// The repository's GitHub releases, over HTTPS only.
    pub fn github() -> Result<Source, UpdateError> {
        Source::new(super::REPO_URL, true)
    }

    /// Releases under `base`. `https_only` is false only in tests, which
    /// serve plain HTTP on a local port.
    pub fn new(base: &str, https_only: bool) -> Result<Source, UpdateError> {
        let client = |policy| {
            let tls = crate::net::tls_config().map_err(UpdateError::new)?;
            Client::builder()
                .use_preconfigured_tls(tls)
                .connect_timeout(CONNECT_TIMEOUT)
                .read_timeout(READ_TIMEOUT)
                .user_agent(concat!("databasetui/", env!("CARGO_PKG_VERSION")))
                .redirect(policy)
                .https_only(https_only)
                .build()
                .map_err(|e| UpdateError::new(format!("cannot start the HTTP client: {e}")))
        };
        let follow = redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if https_only && attempt.url().scheme() != "https" {
                attempt.error("redirect away from HTTPS")
            } else {
                attempt.follow()
            }
        });
        Ok(Source {
            base: base.trim_end_matches('/').to_owned(),
            pages: client(redirect::Policy::none())?,
            files: client(follow)?,
        })
    }

    /// The version of the latest release, read from where
    /// `releases/latest` redirects (`.../releases/tag/vX.Y.Z`): no API
    /// quota, no JSON.
    pub async fn latest(&self) -> Result<Version, UpdateError> {
        let url = format!("{}/releases/latest", self.base);
        let resp = self
            .pages
            .get(&url)
            .send()
            .await
            .map_err(|e| UpdateError::new(format!("cannot reach {url}: {}", describe(&e))))?;
        let status = resp.status();
        if !status.is_redirection() {
            return Err(UpdateError::new(format!(
                "{url} answered {status} instead of a redirect to the latest release"
            )));
        }
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        tag_from_location(location).ok_or_else(|| {
            UpdateError::new(format!("unexpected latest release location: {location:?}"))
        })
    }

    /// Downloads `name` from release `version`.
    pub async fn download(&self, version: &Version, name: &str) -> Result<Vec<u8>, UpdateError> {
        let url = format!("{}/releases/download/v{version}/{name}", self.base);
        let failed = |e: &reqwest::Error| {
            UpdateError::new(format!("download failed: {url}: {}", describe(e)))
        };
        let resp = self.files.get(&url).send().await.map_err(|e| failed(&e))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(UpdateError::new(format!(
                "download failed: {url}: {status}"
            )));
        }
        let mut body = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| failed(&e))?;
            if body.len() + chunk.len() > MAX_DOWNLOAD {
                return Err(UpdateError::new(format!("download too large: {url}")));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

/// The release version in a `Location` such as
/// `https://github.com/o/r/releases/tag/v1.2.3`: only `vMAJOR.MINOR.PATCH`,
/// with no pre-release or build part (it becomes part of download URLs).
pub fn tag_from_location(location: &str) -> Option<Version> {
    let (_, tag) = location.rsplit_once("/releases/tag/")?;
    let tag = tag.split(['?', '#']).next()?;
    let v = Version::parse(tag.strip_prefix('v')?).ok()?;
    (v.pre.is_empty() && v.build.is_empty()).then_some(v)
}

/// A transport error's message, with its causes.
fn describe(e: &reqwest::Error) -> String {
    let mut msg = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        source = s.source();
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_from_redirect_location() {
        let v = |s| tag_from_location(s).map(|v| v.to_string());
        assert_eq!(
            v("https://github.com/brabao/DatabaseTUI/releases/tag/v0.9.0").as_deref(),
            Some("0.9.0")
        );
        assert_eq!(
            v("/brabao/DatabaseTUI/releases/tag/v1.10.2?x=1").as_deref(),
            Some("1.10.2")
        );
        // Not a plain release tag.
        assert_eq!(v("https://github.com/o/r/releases/tag/0.9.0"), None);
        assert_eq!(v("https://github.com/o/r/releases/tag/v0.9.0-rc.1"), None);
        assert_eq!(v("https://github.com/o/r/releases/tag/v0.9"), None);
        assert_eq!(v("https://github.com/o/r/releases/tag/v0.9.0/../x"), None);
        assert_eq!(v("https://github.com/o/r/releases"), None);
        assert_eq!(v(""), None);
    }
}
