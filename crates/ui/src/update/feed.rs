//! Feed location and GitHub release redirect policy shared by every platform updater.

use reqwest::Url;
use semver::Version;

type UpdateResult<T> = Result<T, String>;

fn fail(error: impl std::fmt::Display) -> String {
    error.to_string()
}

pub(crate) fn feed_directory(value: &str) -> UpdateResult<Url> {
    let directory = Url::parse(value).map_err(fail)?;
    if directory.scheme() != "https"
        || directory.host_str().is_none()
        || !directory.username().is_empty()
        || directory.password().is_some()
        || directory.query().is_some()
        || directory.fragment().is_some()
    {
        return Err("the update feed must be a public HTTPS directory".into());
    }
    Url::parse(&format!("{}/", directory.as_str().trim_end_matches('/'))).map_err(fail)
}

/// The feed used by release builds that do not name one. It redirects to the GitHub release.
pub(crate) const DEFAULT_FEED: &str = "https://updates.q22.my.id/";

/// Tried once when the configured feed cannot be reached.
pub(crate) const FALLBACK_FEED: &str =
    "https://github.com/xadips/voidview/releases/latest/download/";

/// The configured feed followed by the GitHub fallback, unless they are the same.
pub(crate) fn feeds_with_fallback(feed: &str) -> UpdateResult<Vec<Url>> {
    let mut feeds = vec![feed_directory(feed)?];
    let fallback = feed_directory(FALLBACK_FEED)?;
    if feeds[0] != fallback {
        feeds.push(fallback);
    }
    Ok(feeds)
}

// Only this exact public GitHub feed gets release redirect handling.
pub(super) fn github_latest_repo(directory: &Url) -> Option<(&str, &str)> {
    if !github_origin(directory, "github.com")
        || directory.query().is_some()
        || directory.fragment().is_some()
    {
        return None;
    }
    let parts: Vec<_> = directory.path().split('/').collect();
    match parts.as_slice() {
        ["", owner, repo, "releases", "latest", "download", ""]
            if [owner, repo].iter().all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            }) =>
        {
            Some((owner, repo))
        }
        _ => None,
    }
}

fn github_origin(url: &Url, host: &str) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(host)
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
}

pub(super) fn tagged_manifest(
    base: &Url,
    location: &str,
    owner: &str,
    repo: &str,
    feed_file: &str,
) -> UpdateResult<(Url, Version)> {
    // GitHub may return an absolute URL or an origin-relative Location.
    // Reject path escapes before URL parsing can normalize them.
    if location.contains(['%', '\\']) || location.split('/').any(|part| part == "." || part == "..")
    {
        return Err("invalid GitHub release redirect".into());
    }
    let url = base
        .join(location)
        .map_err(|_| "invalid GitHub release redirect")?;
    if !github_origin(&url, "github.com") || url.query().is_some() || url.fragment().is_some() {
        return Err("invalid GitHub release redirect".into());
    }
    let parts: Vec<_> = url.path().split('/').collect();
    let tag = match parts.as_slice() {
        [
            "",
            actual_owner,
            actual_repo,
            "releases",
            "download",
            tag,
            file,
        ] if *actual_owner == owner && *actual_repo == repo && *file == feed_file => *tag,
        _ => return Err("invalid GitHub release redirect".into()),
    };
    let version = tag
        .strip_prefix('v')
        .and_then(|v| Version::parse(v).ok())
        .filter(|v| v.pre.is_empty() && v.build.is_empty() && tag == format!("v{v}"))
        .ok_or("invalid GitHub release tag")?;
    Ok((url, version))
}

/// Redirects a feed request may follow before it is refused.
pub(super) const MAX_REDIRECTS: usize = 5;

/// Where a feed request stands in a redirect chain. Plain hops (a maintainer domain, a CDN) are
/// only held to HTTPS and the hop limit; the GitHub stages keep the repo, tag and asset binding.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Stage {
    Plain,
    Latest { owner: String, repo: String },
    Tagged(Version),
    Assets,
}

/// Whether `url` is the public `releases/latest/download/<feed_file>` entry point.
pub(super) fn stage_of(url: &Url, feed_file: &str) -> Stage {
    let latest = url
        .join("./")
        .ok()
        .filter(|_| url.path().rsplit('/').next() == Some(feed_file))
        .and_then(|directory| {
            github_latest_repo(&directory).map(|(o, r)| (o.to_owned(), r.to_owned()))
        });
    match latest {
        Some((owner, repo)) => Stage::Latest { owner, repo },
        None => Stage::Plain,
    }
}

/// Redirects may not downgrade to plain HTTP when the feed is HTTPS-only.
pub(super) fn redirect_allowed(next: &Url, https_only: bool) -> bool {
    !https_only || next.scheme() == "https"
}

/// Validates one redirect `location` served at `url` and returns where it leads.
pub(super) fn next_hop(
    stage: &Stage,
    url: &Url,
    location: &str,
    feed_file: &str,
    https_only: bool,
) -> UpdateResult<(Url, Stage)> {
    match stage {
        Stage::Latest { owner, repo } => {
            let (next, version) = tagged_manifest(url, location, owner, repo, feed_file)?;
            Ok((next, Stage::Tagged(version)))
        }
        Stage::Tagged(_) => {
            let next = url
                .join(location)
                .map_err(|_| "GitHub asset redirect refused")?;
            if github_asset_redirect(&next, 1) {
                Ok((next, Stage::Assets))
            } else {
                Err("GitHub asset redirect refused".into())
            }
        }
        Stage::Assets => Err("GitHub asset redirect refused".into()),
        Stage::Plain => {
            let next = url.join(location).map_err(|_| "invalid update redirect")?;
            if !redirect_allowed(&next, https_only) {
                return Err("update redirect to a non-HTTPS URL refused".into());
            }
            if next.host_str().is_none()
                || !next.username().is_empty()
                || next.password().is_some()
                || next.fragment().is_some()
            {
                return Err("invalid update redirect".into());
            }
            let stage = stage_of(&next, feed_file);
            Ok((next, stage))
        }
    }
}

pub(super) fn verify_tag_version(tag: Option<&Version>, version: &Version) -> UpdateResult<()> {
    if tag.is_some_and(|tag| tag != version) {
        return Err("GitHub release tag does not match the update feed".into());
    }
    Ok(())
}

pub(super) fn github_asset_redirect(url: &Url, previous: usize) -> bool {
    previous == 1
        && github_origin(url, "release-assets.githubusercontent.com")
        && url.fragment().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_release_redirects_are_bound_to_repo_tag_and_asset() {
        let directory =
            feed_directory("https://github.com/xadips/voidview/releases/latest/download/").unwrap();
        let (owner, repo) = github_latest_repo(&directory).unwrap();
        let good =
            "https://github.com/xadips/voidview/releases/download/v1.2.3/windows-update.json";
        let (manifest, version) =
            tagged_manifest(&directory, good, owner, repo, "windows-update.json").unwrap();
        assert_eq!(
            tagged_manifest(
                &directory,
                "/xadips/voidview/releases/download/v1.2.3/windows-update.json",
                owner,
                repo,
                "windows-update.json"
            )
            .unwrap()
            .0,
            manifest
        );
        assert_eq!(version, Version::parse("1.2.3").unwrap());
        assert!(verify_tag_version(Some(&version), &Version::parse("1.2.4").unwrap()).is_err());
        assert!(verify_tag_version(Some(&version), &version).is_ok());
        assert!(verify_tag_version(None, &version).is_ok());
        assert_eq!(
            manifest
                .join("./voidview-1.2.3-x86_64-pc-windows-msvc.zip")
                .unwrap()
                .as_str(),
            "https://github.com/xadips/voidview/releases/download/v1.2.3/voidview-1.2.3-x86_64-pc-windows-msvc.zip"
        );
        for invalid in [
            "https://github.com/other/voidview/releases/download/v1.2.3/windows-update.json",
            "https://github.com/xadips/other/releases/download/v1.2.3/windows-update.json",
            "https://github.com/xadips/voidview/releases/download/1.2.3/windows-update.json",
            "https://github.com/xadips/voidview/releases/download/v1.2.3-beta/windows-update.json",
            "https://github.com/xadips/voidview/releases/download/v01.2.3/windows-update.json",
            "https://github.com/xadips/voidview/releases/download/v1.2.3/other.json",
            "https://github.com/xadips/voidview/releases/download/v1.2.3/../v1.2.3/windows-update.json",
            "https://github.com/xadips/voidview/releases/download/v1.2.3/windows-update.json?secret=1",
            "https://github.com:444/xadips/voidview/releases/download/v1.2.3/windows-update.json",
            "https://user@github.com/xadips/voidview/releases/download/v1.2.3/windows-update.json",
            "http://github.com/xadips/voidview/releases/download/v1.2.3/windows-update.json",
        ] {
            assert!(
                tagged_manifest(&directory, invalid, owner, repo, "windows-update.json").is_err(),
                "{invalid}"
            );
        }
        assert!(
            github_latest_repo(&feed_directory("https://example.com/windows/").unwrap()).is_none()
        );
    }

    #[test]
    fn github_cdn_redirect_is_single_and_https_only() {
        let good = Url::parse("https://release-assets.githubusercontent.com/path?signature=secret")
            .unwrap();
        assert!(github_asset_redirect(&good, 1));
        assert!(!github_asset_redirect(&good, 2));
        for invalid in [
            "http://release-assets.githubusercontent.com/path",
            "https://release-assets.githubusercontent.com:444/path",
            "https://user@release-assets.githubusercontent.com/path",
            "https://release-assets.githubusercontent.com/path#fragment",
            "https://release-assets.githubusercontent.com.evil.example/path",
        ] {
            assert!(
                !github_asset_redirect(&Url::parse(invalid).unwrap(), 1),
                "{invalid}"
            );
        }
    }

    #[test]
    fn redirect_chain_keeps_github_binding_only_through_github() {
        let file = "linux-update.json";
        let hop = |stage: &Stage, url: &str, location: &str| {
            next_hop(stage, &Url::parse(url).unwrap(), location, file, true)
        };
        let plain = stage_of(
            &Url::parse("https://updates.example/linux-update.json").unwrap(),
            file,
        );
        assert_eq!(plain, Stage::Plain);
        let (latest_url, latest) = hop(
            &plain,
            "https://updates.example/linux-update.json",
            "https://github.com/xadips/voidview/releases/latest/download/linux-update.json",
        )
        .unwrap();
        assert!(matches!(latest, Stage::Latest { .. }));
        let (tag_url, tagged) = hop(
            &latest,
            latest_url.as_str(),
            "https://github.com/xadips/voidview/releases/download/v1.2.3/linux-update.json",
        )
        .unwrap();
        assert_eq!(tagged, Stage::Tagged(Version::parse("1.2.3").unwrap()));
        // The tag redirect must stay in the repository the latest redirect named.
        assert!(
            hop(
                &latest,
                latest_url.as_str(),
                "https://github.com/other/voidview/releases/download/v1.2.3/linux-update.json"
            )
            .is_err()
        );
        let (_, assets) = hop(
            &tagged,
            tag_url.as_str(),
            "https://release-assets.githubusercontent.com/a",
        )
        .unwrap();
        assert_eq!(assets, Stage::Assets);
        assert!(hop(&tagged, tag_url.as_str(), "https://example.com/a").is_err());
        assert!(
            hop(
                &assets,
                "https://release-assets.githubusercontent.com/a",
                "/b"
            )
            .is_err()
        );
    }

    #[test]
    fn plain_redirects_refuse_http_when_https_only() {
        let url = Url::parse("https://updates.example/linux-update.json").unwrap();
        let file = "linux-update.json";
        assert!(next_hop(&Stage::Plain, &url, "http://updates.example/x", file, true).is_err());
        assert!(next_hop(&Stage::Plain, &url, "http://updates.example/x", file, false).is_ok());
        assert!(
            next_hop(
                &Stage::Plain,
                &url,
                "https://user@example.com/x",
                file,
                true
            )
            .is_err()
        );
        assert!(next_hop(&Stage::Plain, &url, "/other/linux-update.json", file, true).is_ok());
        assert!(!redirect_allowed(
            &Url::parse("http://a.example/").unwrap(),
            true
        ));
    }

    #[test]
    fn default_feed_redirects_and_fallback_is_github_once() {
        assert_eq!(DEFAULT_FEED, "https://updates.q22.my.id/");
        assert!(FALLBACK_FEED.ends_with("/releases/latest/download/"));
        let feeds = feeds_with_fallback(DEFAULT_FEED).unwrap();
        assert_eq!(feeds.len(), 2);
        assert_eq!(feeds[1].as_str(), FALLBACK_FEED);
        assert_eq!(feeds_with_fallback(FALLBACK_FEED).unwrap().len(), 1);
        assert!(feeds_with_fallback("http://example.com/").is_err());
    }

    #[test]
    fn feed_url_is_a_public_https_directory() {
        assert_eq!(
            feed_directory("https://example.com/windows")
                .unwrap()
                .as_str(),
            "https://example.com/windows/"
        );
        assert!(feed_directory("http://example.com").is_err());
        assert!(feed_directory("https://user:token@example.com").is_err());
        assert!(feed_directory("https://example.com/?token=secret").is_err());
    }
}
