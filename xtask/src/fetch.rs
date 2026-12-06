//! `cargo xtask fetch-models`: download the pinned OCR models into the cache.
//!
//! Every file comes from an HTTPS URL pinned to an immutable revision, is bounded by its pinned
//! size, is written to a temporary file in the destination directory and renamed only after its
//! SHA-256 matches. A cached file that still verifies is left alone, so a verify run needs the
//! network only the first time.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use recognize::models::{self, ModelFile, ModelSet};
use sha2::{Digest, Sha256};

const MAX_REDIRECTS: usize = 5;

/// `$VOIDVIEW_MODELS_DIR`, else `<target dir>/models`.
pub fn models_dir(target_dir: &Path) -> PathBuf {
    std::env::var_os("VOIDVIEW_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| target_dir.join("models"))
}

/// Fetch product models into `cache`, reporting one line per file.
pub fn fetch_product(cache: &Path, out: &mut impl Write) -> Result<(), String> {
    fetch_set(cache, &models::PPOCR_V6_TINY, out)
}

fn fetch_set(cache: &Path, set: &ModelSet, out: &mut dyn Write) -> Result<(), String> {
    private_dir(cache)?;
    let dir = cache.join(set.dir_name);
    private_dir(&dir)?;
    let mut client = None;
    for file in set.files {
        if models::read_verified(&dir, file).is_ok() {
            say(out, format!("{}/{}: cached", set.dir_name, file.name));
            continue;
        }
        let client = match &mut client {
            Some(client) => client,
            none => none.insert(build_client()?),
        };
        say(out, format!("{}/{}: downloading", set.dir_name, file.name));
        download(client, &dir, set, file)?;
        say(out, format!("{}/{}: verified", set.dir_name, file.name));
    }
    Ok(())
}

fn say(out: &mut dyn Write, line: String) {
    let _ = writeln!(out, "{line}");
}

const MODEL_REDIRECT_HOSTS: &[&str] = &[
    "huggingface.co",
    "cdn-lfs.huggingface.co",
    "cdn-lfs-us-1.huggingface.co",
    "us.aws.cdn.hf.co",
    "cas-bridge.xethub.hf.co",
    "transfer.xethub.hf.co",
];

fn model_client_builder() -> reqwest::blocking::ClientBuilder {
    net::client_builder()
        .https_only(true)
        .redirect(net::redirect_policy(MODEL_REDIRECT_HOSTS, MAX_REDIRECTS))
        .referer(false)
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(600))
}

fn build_client() -> Result<reqwest::blocking::Client, String> {
    model_client_builder()
        .build()
        .map_err(|err| format!("cannot build the HTTP client: {err}"))
}

fn download(
    client: &reqwest::blocking::Client,
    dir: &Path,
    set: &ModelSet,
    file: &ModelFile,
) -> Result<(), String> {
    let label = format!("{}/{}", set.dir_name, file.name);
    if !file.url.starts_with("https://") {
        return Err(format!("{label}: the pinned URL is not HTTPS"));
    }
    let response = client
        .get(file.url)
        .send()
        .map_err(|_| format!("{label}: request failed"))?;
    if !response.status().is_success() {
        return Err(format!("{label}: server answered {}", response.status()));
    }
    if response
        .content_length()
        .is_some_and(|len| len > file.bytes)
    {
        return Err(format!(
            "{label}: server announces more than {} bytes",
            file.bytes
        ));
    }
    let temp = dir.join(format!(".{}.part-{}", file.name, std::process::id()));
    let _ = fs::remove_file(&temp);
    let result = write_verified(response, &temp, file, &label);
    match result {
        Ok(()) => {
            set_mode(&temp, 0o644)?;
            fs::rename(&temp, dir.join(file.name))
                .map_err(|err| format!("{label}: cannot move the file into place: {err}"))
        }
        Err(err) => {
            let _ = fs::remove_file(&temp);
            Err(err)
        }
    }
}

/// Stream at most `file.bytes + 1` bytes into `temp`, then require the exact pinned size and hash.
fn write_verified(
    body: impl Read,
    temp: &Path,
    file: &ModelFile,
    label: &str,
) -> Result<(), String> {
    let mut out = File::create_new(temp)
        .map_err(|err| format!("{label}: cannot create a temporary file: {err}"))?;
    let mut hasher = Sha256::new();
    let mut total = 0_u64;
    let mut limited = body.take(file.bytes + 1);
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = limited
            .read(&mut buffer)
            .map_err(|_| format!("{label}: download failed"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        out.write_all(&buffer[..read])
            .map_err(|err| format!("{label}: cannot write: {err}"))?;
        total += read as u64;
    }
    out.sync_all()
        .map_err(|err| format!("{label}: cannot write: {err}"))?;
    if total != file.bytes {
        return Err(format!(
            "{label}: got {total} bytes, expected {}",
            file.bytes
        ));
    }
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    if hex != file.sha256 {
        return Err(format!(
            "{label}: SHA-256 mismatch (got {hex}); refusing the file"
        ));
    }
    Ok(())
}

/// Create `dir` and make sure group and others cannot write to it: the engines refuse a model
/// directory they could.
fn private_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
    restrict_dir_mode(dir)
}

#[cfg(unix)]
fn restrict_dir_mode(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)
        .map_err(|err| format!("cannot inspect permissions on {}: {err}", path.display()))?
        .permissions()
        .mode();
    set_mode(path, mode & !0o022)
}

#[cfg(not(unix))]
fn restrict_dir_mode(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|err| format!("cannot set permissions on {}: {err}", path.display()))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../crates/net/tests/support/observed_redirects.rs"
    ));
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../crates/net/tests/support/accept_loopback.rs"
    ));

    #[cfg(unix)]
    #[test]
    fn private_dir_preserves_restrictive_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        for (initial, expected) in [(0o700, 0o700), (0o777, 0o755)] {
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(initial)).unwrap();
            private_dir(dir.path()).unwrap();
            assert_eq!(
                fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
                expected
            );
        }
    }

    #[test]
    fn model_client_sends_identity_and_refuses_unlisted_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let url = format!("http://{address}/model");
        let (finished, done) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut stream = accept_loopback(&listener);
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut chunk).unwrap();
                assert_ne!(n, 0);
                request.extend_from_slice(&chunk[..n]);
            }
            write!(stream, "HTTP/1.1 302 Found\r\nLocation: https://{address}/model?signature=example\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            drop(stream);
            let redirected = observed_redirects(listener, done);
            (String::from_utf8(request).unwrap(), redirected)
        });
        // Permit only the loopback starting URL; the actual redirect policy stays unchanged.
        let client = model_client_builder()
            .https_only(false)
            .no_proxy()
            .build()
            .unwrap();
        let result = client.get(url).send();
        finished.send(()).unwrap();
        let (request, redirected) = server.join().unwrap();
        assert_eq!(redirected, 0, "the model client followed a redirect");
        assert!(result.unwrap_err().is_redirect());
        let request = request.to_ascii_lowercase();
        assert!(request.contains(&format!(
            "user-agent: {}\r\n",
            net::USER_AGENT.to_ascii_lowercase()
        )));
    }

    #[test]
    fn model_redirects_do_not_send_a_signed_url_as_referer() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for hop in 0..3 {
                let mut stream = accept_loopback(&listener);
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut chunk).unwrap();
                    assert_ne!(n, 0);
                    request.extend_from_slice(&chunk[..n]);
                }
                requests.push(String::from_utf8(request).unwrap());
                match hop {
                    0 => write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://{address}/signed?signature=fake-signature\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap(),
                    1 => write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://{address}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap(),
                    _ => stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap(),
                }
            }
            requests
        });
        // Replace only the HTTPS/host policy to exercise the local redirect chain.
        let client = model_client_builder()
            .https_only(false)
            .redirect(reqwest::redirect::Policy::limited(MAX_REDIRECTS))
            .timeout(Duration::from_secs(5))
            .no_proxy()
            .build()
            .unwrap();
        let response = client.get(format!("http://{address}/model")).send();
        let requests = server.join().unwrap();
        assert_eq!(response.unwrap().status(), 200);
        assert!(requests[0].starts_with("GET /model "));
        assert!(requests[1].starts_with("GET /signed?signature=fake-signature "));
        assert!(requests[2].starts_with("GET /final "));
        for request in requests {
            assert!(!request.to_ascii_lowercase().contains("\r\nreferer:"));
        }
    }

    fn pin(bytes: &[u8]) -> ModelFile {
        ModelFile {
            name: "m.bin",
            url: "https://example.invalid/m.bin",
            sha256: Box::leak(models::sha256_hex(bytes).into_boxed_str()),
            bytes: bytes.len() as u64,
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xtask-fetch-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_matching_body_is_written() {
        let dir = scratch("ok");
        let temp = dir.join("t");
        write_verified(&b"model bytes"[..], &temp, &pin(b"model bytes"), "m").unwrap();
        assert_eq!(fs::read(&temp).unwrap(), b"model bytes");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wrong_hash_short_and_long_bodies_are_refused() {
        let dir = scratch("bad");
        let file = pin(b"model bytes");
        for body in [&b"model byteZ"[..], b"model", b"model bytes and more"] {
            let temp = dir.join("t");
            let _ = fs::remove_file(&temp);
            assert!(write_verified(body, &temp, &file, "m").is_err());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_endless_body_is_cut_off() {
        struct Endless;
        impl Read for Endless {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                buf.fill(7);
                Ok(buf.len())
            }
        }
        let dir = scratch("endless");
        let temp = dir.join("t");
        let err = write_verified(Endless, &temp, &pin(b"tiny"), "m").unwrap_err();
        assert!(err.contains("got 5 bytes"), "{err}");
        assert!(fs::metadata(&temp).unwrap().len() <= 5);
        fs::remove_dir_all(dir).unwrap();
    }

    fn leaked_set(bytes: &[u8]) -> &'static ModelSet {
        let files: &'static [ModelFile] = Box::leak(Box::new([pin(bytes)]));
        Box::leak(Box::new(ModelSet {
            id: "test",
            dir_name: "test-set",
            license: "none",
            files,
        }))
    }

    #[test]
    fn a_cached_file_is_not_downloaded_again() {
        // The pinned URL is unreachable: a download attempt would fail, a cache hit does not.
        let cache = scratch("cache");
        let set = leaked_set(b"model bytes");
        let dir = cache.join(set.dir_name);
        private_dir(&dir).unwrap();
        fs::write(dir.join("m.bin"), b"model bytes").unwrap();
        set_mode(&dir.join("m.bin"), 0o644).unwrap();
        let mut out = Vec::new();
        fetch_set(&cache, set, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "test-set/m.bin: cached\n");
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    fn the_cache_directory_is_made_private() {
        let cache = scratch("mode").join("models");
        let set = ModelSet {
            id: "empty",
            dir_name: "empty-set",
            license: "none",
            files: &[],
        };
        fetch_set(&cache, &set, &mut Vec::new()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&cache).unwrap().permissions().mode() & 0o022,
                0
            );
        }
        fs::remove_dir_all(cache.parent().unwrap()).unwrap();
    }
}
