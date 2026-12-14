use std::fs::File;
use std::io::{Read, Write};

use sha2::{Digest, Sha256};

use super::{Checked, UpdateResult, fail};

/// Download exactly the bytes named by the signed manifest and verify their digest.
pub(super) fn verified(
    checked: &Checked,
    create: impl FnOnce() -> UpdateResult<File>,
) -> UpdateResult<File> {
    let asset = &checked.asset;
    let mut response = checked
        .client
        .get(checked.archive_url()?)
        .send()
        .map_err(|error| fail(error.without_url()))?;
    if !response.status().is_success() {
        return Err(format!("update download returned {}", response.status()));
    }
    let mut file = create()?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = response
            .read(&mut buffer)
            .map_err(|_| "update download failed".to_owned())?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > asset.size {
            return Err("update download exceeds the expected size".into());
        }
        hasher.update(&buffer[..count]);
        file.write_all(&buffer[..count]).map_err(fail)?;
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if total != asset.size || !digest.eq_ignore_ascii_case(&asset.sha256) {
        return Err("update download does not match the signed digest".into());
    }
    file.sync_all().map_err(fail)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    fn server(
        response: Option<&'static [u8]>,
        size: u64,
        hash: &str,
    ) -> (Checked, std::thread::JoinHandle<()>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let directory = format!("http://{}/secret/", server.local_addr().unwrap())
            .parse()
            .unwrap();
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&socket).read_line(&mut line).unwrap();
            if let Some(response) = response {
                socket.write_all(response).unwrap();
            }
        });
        let checked = Checked {
            asset: super::super::Asset {
                version: "1.0.0".into(),
                filename: "private.zip".into(),
                sha256: hash.into(),
                size,
            },
            client: net::client_builder().no_proxy().build().unwrap(),
            directory,
        };
        (checked, worker)
    }

    #[test]
    fn download_checks_exact_signed_size_and_digest() {
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        for (size, hash, valid) in [
            (3, digest, true),
            (2, digest, false),
            (4, digest, false),
            (3, "0", false),
        ] {
            let (checked, worker) = server(
                Some(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 3\r\n\r\nabc"),
                size,
                hash,
            );
            let folder = tempfile::tempdir().unwrap();
            let file = File::create(folder.path().join("release.zip")).unwrap();
            assert_eq!(verified(&checked, || Ok(file)).is_ok(), valid);
            worker.join().unwrap();
        }
    }

    #[test]
    fn failures_redact_url_and_do_not_create_file() {
        for response in [
            Some(&b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"[..]),
            None,
        ] {
            let (checked, worker) = server(response, 1, "0");
            let error = verified(&checked, || panic!("unexpected file creation")).unwrap_err();
            assert!(
                !error.contains("secret") && !error.contains("private.zip"),
                "{error}"
            );
            if response.is_some() {
                assert_eq!(error, "update download returned 404 Not Found");
            }
            worker.join().unwrap();
        }
    }
}
