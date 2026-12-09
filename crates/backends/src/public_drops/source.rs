//! Refresh DE's drop tables independently of the manifest, which can change on a different day.
use std::io::Read;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use runtime::CancelToken;
use serde::{Deserialize, Serialize};

use super::{DropTables, MAX_HTML};
use crate::regular_file;

const URL: &str = "https://www.warframe.com/droptables";
const CDN: &[&str] = &["warframe-web-assets.nyc3.cdn.digitaloceanspaces.com"];

#[derive(Default, Clone, Serialize, Deserialize)]
struct Validators {
    representation: String,
    etag: Option<String>,
    modified: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct CachedPage {
    html: String,
    validators: Validators,
}

pub(crate) struct DropRead {
    pub tables: DropTables,
    pub revalidated: bool,
    pub modified: Option<String>,
}

enum Response {
    Page(CachedPage),
    Unchanged,
}

fn request(client: Client, url: &str, validators: Validators) -> Option<Response> {
    let mut request = client.get(url);
    if let Some(etag) = validators.etag {
        request = request.header(IF_NONE_MATCH, etag);
    }
    if let Some(modified) = validators.modified {
        request = request.header(IF_MODIFIED_SINCE, modified);
    }
    let mut response = request.send().ok()?;
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        if response.url().as_str() == validators.representation {
            return Some(Response::Unchanged);
        }
        // A redirected URL identifies a different representation, even with the same timestamp.
        response = client.get(url).send().ok()?;
    }
    if !response.status().is_success() {
        return None;
    }
    let header = |name| {
        response
            .headers()
            .get(name)?
            .to_str()
            .ok()
            .filter(|value| value.len() <= 512)
            .map(str::to_owned)
    };
    let validators = Validators {
        representation: response.url().to_string(),
        etag: header(ETAG),
        modified: header(LAST_MODIFIED)
            .and_then(|date| httpdate::parse_http_date(&date).ok())
            .map(httpdate::fmt_http_date),
    };
    let mut html = String::new();
    response
        .take(MAX_HTML as u64 + 1)
        .read_to_string(&mut html)
        .ok()?;
    (html.len() <= MAX_HTML).then_some(Response::Page(CachedPage { html, validators }))
}

pub(crate) fn fetch(directory: &Path, cancel: &CancelToken) -> Option<DropRead> {
    let client = net::client_builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30))
        .redirect(net::redirect_policy(CDN, 2))
        .build()
        .ok();
    refresh(directory, client, URL, cancel)
}

fn refresh(
    directory: &Path,
    client: Option<Client>,
    url: &str,
    cancel: &CancelToken,
) -> Option<DropRead> {
    if cancel.is_cancelled() {
        return None;
    }
    let path = directory.join("public-drop-tables.json");
    let previous = regular_file::read_json::<CachedPage>(&path, 2 * MAX_HTML as u64 + 2048)
        .and_then(|cached| {
            Some((
                DropRead {
                    tables: DropTables::parse(cached.html.as_bytes())?,
                    revalidated: false,
                    modified: cached.validators.modified.clone(),
                },
                cached.validators,
            ))
        });
    let (retained, validators) = previous.unzip();
    let Some(client) = client else {
        return retained;
    };
    let (send, receive) = mpsc::sync_channel(1);
    let url = url.to_owned();
    if std::thread::Builder::new()
        .name("voidview-drop-tables".into())
        .spawn(move || {
            let _ = send.send(request(client, &url, validators.unwrap_or_default()));
        })
        .is_err()
    {
        return retained;
    }
    let page = loop {
        if cancel.is_cancelled() {
            return None;
        }
        match receive.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(Response::Page(page))) => break page,
            Ok(Some(Response::Unchanged)) => {
                return retained.map(|data| DropRead {
                    revalidated: true,
                    ..data
                });
            }
            Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => return retained,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    let Some(tables) = DropTables::parse(page.html.as_bytes()) else {
        return retained;
    };
    if cancel.is_cancelled() {
        return None;
    }
    if let Ok(bytes) = serde_json::to_vec(&page)
        && std::fs::create_dir_all(directory).is_ok()
    {
        let _ = regular_file::write_atomic(&path, &bytes);
    }
    Some(DropRead {
        tables,
        revalidated: true,
        modified: page.validators.modified,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revalidates_pages_and_retains_them_on_errors() {
        let mut server = mockito::Server::new();
        let dir = tempfile::tempdir().unwrap();
        let url = server.url();
        let html = r#"<h3 id="missionRewards">Missions:</h3><h3 id="relicRewards">Relics:</h3><table><tr><th>Axi K14 Relic (Intact)</th></tr><tr><td>Test</td><td>Rare (2.00%)</td></tr></table><h3 id="keyRewards">"#;
        for (status, body) in [(200, html), (304, ""), (200, "malformed"), (503, "")] {
            let mut mock = server
                .mock("GET", "/")
                .with_status(status)
                .with_body(body)
                .with_header("ETag", "\"v1\"");
            if body != html {
                mock = mock.match_header("if-none-match", "\"v1\"");
            }
            let mock = mock.create();
            let client = net::client_builder().no_proxy().build().unwrap();
            let tables = refresh(dir.path(), Some(client), &url, &CancelToken::new()).unwrap();
            assert_eq!(tables.revalidated, status == 304 || body == html);
            assert_eq!(tables.tables.chance("Axi K14", "Intact", "Test"), Some(2.0));
            mock.assert();
        }
    }
}
