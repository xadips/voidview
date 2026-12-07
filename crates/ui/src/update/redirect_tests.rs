//! Feed redirects and the GitHub fallback against local HTTP servers: nothing here reaches the
//! network, and every manifest is signed by a throwaway key.

use std::net::TcpListener;
use std::sync::atomic::Ordering;

use super::*;
use crate::update::feed;

const VERSION: &str = "0.2.0";

struct Release {
    manifest: Vec<u8>,
    signature: Vec<u8>,
}

impl Release {
    fn signed(signer: &Signer) -> Self {
        let name = format!("{}.tar.gz", stem(VERSION));
        let manifest = serde_json::to_vec(&serde_json::json!({
            "version": VERSION,
            "filename": name,
            "sha256": "a".repeat(64),
            "size": 1,
        }))
        .unwrap();
        let signature = signer.sign(&manifest, &LINUX.trusted_comment(VERSION, &name));
        Self {
            manifest,
            signature,
        }
    }

    /// Serves the manifest and signature under `prefix`.
    fn files(&self, prefix: &str) -> BTreeMap<String, Vec<u8>> {
        BTreeMap::from([
            (
                format!("{prefix}{}", LINUX.feed_file),
                self.manifest.clone(),
            ),
            (
                format!("{prefix}{}", LINUX.signature_file),
                self.signature.clone(),
            ),
        ])
    }
}

fn files(map: BTreeMap<String, Vec<u8>>) -> Files {
    Arc::new(Mutex::new(map))
}

fn installed() -> Version {
    Version::parse(OLD).unwrap()
}

/// A loopback address nothing listens on.
fn dead_feed() -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    drop(listener);
    url.parse().unwrap()
}

#[test]
fn redirecting_feed_resolves_assets_from_the_final_url() {
    let signer = Signer::new();
    let release = Release::signed(&signer);
    let (target, target_hits) = serve_counted(&files(release.files("final/")));
    let entry = format!("REDIRECT {}final/{}", target, LINUX.feed_file);
    let (front, front_hits) = serve_counted(&files(BTreeMap::from([(
        LINUX.feed_file.to_owned(),
        entry.into_bytes(),
    )])));
    let checked = check_feeds(&LINUX, &[front], &installed(), false, &[signer.key()])
        .unwrap()
        .expect("update");
    assert_eq!(checked.directory.as_str(), format!("{target}final/"));
    assert_eq!(
        checked.archive_url().unwrap().as_str(),
        format!("{target}final/{}.tar.gz", stem(VERSION))
    );
    // The signature came from the redirect target; the front only answered the manifest.
    assert_eq!(front_hits.load(Ordering::Relaxed), 1);
    assert_eq!(target_hits.load(Ordering::Relaxed), 2);
}

fn chain(length: usize, signer: &Signer) -> Url {
    let release = Release::signed(signer);
    let mut map = release.files("end/");
    for hop in 0..length {
        let next = if hop + 1 == length {
            format!("/end/{}", LINUX.feed_file)
        } else {
            format!("/hop{}/{}", hop + 1, LINUX.feed_file)
        };
        map.insert(
            format!("hop{hop}/{}", LINUX.feed_file),
            format!("REDIRECT {next}").into_bytes(),
        );
    }
    map.insert(
        LINUX.feed_file.to_owned(),
        format!("REDIRECT /hop0/{}", LINUX.feed_file).into_bytes(),
    );
    serve(&files(map))
}

#[test]
fn five_redirects_are_followed_and_more_are_refused() {
    let signer = Signer::new();
    // The entry point redirects once, then `length` hops: 5 redirects in total is the limit.
    let ok = chain(4, &signer);
    assert!(check_feeds(&LINUX, &[ok], &installed(), false, &[signer.key()]).is_ok());
    let too_long = chain(5, &signer);
    match check_feeds(&LINUX, &[too_long], &installed(), false, &[signer.key()]) {
        Err(CheckError::Failed(error)) => assert!(error.contains("too many"), "{error}"),
        other => panic!("expected a redirect refusal, got {other:?}"),
    }
}

#[test]
fn redirect_to_plain_http_is_refused_for_https_only_feeds() {
    let url = Url::parse("https://updates.example/linux-update.json").unwrap();
    let error = feed::next_hop(
        &feed::Stage::Plain,
        &url,
        "http://updates.example/linux-update.json",
        LINUX.feed_file,
        true,
    )
    .unwrap_err();
    assert!(error.contains("non-HTTPS"), "{error}");
}

#[test]
fn unreachable_primary_falls_back() {
    let signer = Signer::new();
    let release = Release::signed(&signer);
    let fallback = serve(&files(release.files("")));
    for primary in [
        dead_feed(),
        serve(&files(BTreeMap::from([(
            LINUX.feed_file.to_owned(),
            b"ERROR".to_vec(),
        )]))),
    ] {
        let checked = check_feeds(
            &LINUX,
            &[primary, fallback.clone()],
            &installed(),
            false,
            &[signer.key()],
        )
        .unwrap()
        .expect("update");
        assert_eq!(checked.directory, fallback);
    }
}

#[test]
fn rejected_manifest_never_falls_back() {
    let signer = Signer::new();
    let release = Release::signed(&signer);
    let mut bad = release.files("");
    bad.insert(
        LINUX.signature_file.to_owned(),
        Release::signed(&Signer::new()).signature,
    );
    let primary = serve(&files(bad));
    let (fallback, fallback_hits) = serve_counted(&files(release.files("")));
    let error = check_feeds(
        &LINUX,
        &[primary, fallback],
        &installed(),
        false,
        &[signer.key()],
    )
    .expect_err("rejection");
    assert!(matches!(error, CheckError::Unverified(_)), "{error:?}");
    assert_eq!(fallback_hits.load(Ordering::Relaxed), 0);
}

#[test]
fn policy_rejection_does_not_fall_back_either() {
    let signer = Signer::new();
    let release = Release::signed(&signer);
    let mut map = release.files("");
    map.insert(LINUX.feed_file.to_owned(), b"{}".to_vec());
    let primary = serve(&files(map));
    let (fallback, fallback_hits) = serve_counted(&files(release.files("")));
    let error = check_feeds(
        &LINUX,
        &[primary, fallback],
        &installed(),
        false,
        &[signer.key()],
    )
    .expect_err("rejection");
    assert!(!matches!(error, CheckError::Unreachable(_)), "{error:?}");
    assert_eq!(fallback_hits.load(Ordering::Relaxed), 0);
}

#[test]
fn plain_http_feed_is_a_visible_failure_not_a_fallback() {
    let signer = Signer::new();
    let release = Release::signed(&signer);
    let (primary, primary_hits) = serve_counted(&files(release.files("")));
    let (fallback, fallback_hits) = serve_counted(&files(release.files("")));
    let error = check_feeds(
        &LINUX,
        &[primary, fallback],
        &installed(),
        true,
        &[signer.key()],
    )
    .expect_err("refused");
    assert!(
        matches!(&error, CheckError::Failed(text) if text == "update feed must use HTTPS"),
        "{error:?}"
    );
    assert_eq!(primary_hits.load(Ordering::Relaxed), 0);
    assert_eq!(fallback_hits.load(Ordering::Relaxed), 0);
}
