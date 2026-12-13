use std::fs::File;
use std::io::{Read, Write};

use sha2::{Digest, Sha256};

use super::{Checked, UpdateResult, fail};

/// Download exactly the bytes named by the signed manifest and verify their digest.
pub(super) fn download(checked: &Checked, file: &mut File) -> UpdateResult<()> {
    let asset = &checked.asset;
    let mut response = checked
        .client
        .get(checked.archive_url()?)
        .send()
        .map_err(|error| fail(error.without_url()))?;
    if !response.status().is_success() {
        return Err(format!("update download returned {}", response.status()));
    }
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
    file.sync_all().map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[test]
    fn download_checks_exact_signed_size_and_digest() {
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        for (size, hash, valid) in [
            (3, digest, true),
            (2, digest, false),
            (4, digest, false),
            (3, "0", false),
        ] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let directory = format!("http://{}/", server.local_addr().unwrap())
                .parse()
                .unwrap();
            let worker = std::thread::spawn(move || {
                let (mut socket, _) = server.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&socket).read_line(&mut line).unwrap();
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 3\r\n\r\nabc",
                    )
                    .unwrap();
            });
            let checked = Checked {
                asset: super::super::super::Asset {
                    version: "1.0.0".into(),
                    filename: "test.zip".into(),
                    sha256: hash.into(),
                    size,
                },
                client: net::client_builder().no_proxy().build().unwrap(),
                directory,
            };
            let folder = tempfile::tempdir().unwrap();
            let mut file = std::fs::File::create(folder.path().join("release.zip")).unwrap();
            assert_eq!(download(&checked, &mut file).is_ok(), valid);
            worker.join().unwrap();
        }
    }
}
