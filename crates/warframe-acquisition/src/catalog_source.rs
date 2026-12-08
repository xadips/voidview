use std::io::{Cursor, Read};

#[cfg(feature = "live")]
use std::time::Duration;

#[cfg(feature = "live")]
use reqwest::blocking::{Client, Response};

pub const WFCD_ALL_JSON_URL: &str = "https://api.warframestat.us/items";
// Raised from 64 MiB: the WFCD items catalog passed 64 MiB in October 2026.
pub(crate) const MAX_CATALOG_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CatalogFetch {
    Unavailable,
    TooLarge,
}

pub trait CatalogSource {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch>;

    /// Opens the body for streaming. A bounded transport may expose one byte
    /// beyond the size limit so the consumer can detect an oversized catalog.
    fn open(&self) -> Result<Box<dyn Read + Send>, CatalogFetch> {
        self.fetch()
            .map(|body| Box::new(Cursor::new(body)) as Box<dyn Read + Send>)
    }
}

#[cfg(feature = "live")]
pub struct WfcdCatalogHttp {
    client: Client,
}

#[cfg(feature = "live")]
pub(crate) fn catalog_client() -> Result<Client, CatalogFetch> {
    net::client_builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| CatalogFetch::Unavailable)
}

#[cfg(feature = "live")]
impl WfcdCatalogHttp {
    pub fn new() -> Result<Self, CatalogFetch> {
        Ok(Self {
            client: catalog_client()?,
        })
    }
}

#[cfg(feature = "live")]
impl CatalogSource for WfcdCatalogHttp {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        fetch_bounded(&self.client, WFCD_ALL_JSON_URL)
    }

    fn open(&self) -> Result<Box<dyn Read + Send>, CatalogFetch> {
        open_response(&self.client, WFCD_ALL_JSON_URL)
            .map(|body| Box::new(body.take((MAX_CATALOG_BYTES + 1) as u64)) as Box<_>)
    }
}

#[cfg(feature = "live")]
pub(crate) fn open_response(client: &Client, url: &str) -> Result<Response, CatalogFetch> {
    let response: Response = client
        .get(url)
        .send()
        .map_err(|_| CatalogFetch::Unavailable)?;
    if !response.status().is_success() {
        return Err(CatalogFetch::Unavailable);
    }
    Ok(response)
}

#[cfg(feature = "live")]
pub(crate) fn fetch_bounded(client: &Client, url: &str) -> Result<Vec<u8>, CatalogFetch> {
    read_bounded(open_response(client, url)?)
}

/// Read at most one byte beyond the limit to detect oversized bodies.
#[cfg(any(test, feature = "live"))]
fn read_bounded(body: impl Read) -> Result<Vec<u8>, CatalogFetch> {
    let mut bytes = Vec::new();
    body.take((MAX_CATALOG_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| CatalogFetch::Unavailable)?;
    if bytes.len() > MAX_CATALOG_BYTES {
        return Err(CatalogFetch::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(feature = "live")]
    fn catalog_clients_send_identity_and_refuse_redirects() {
        let client = net::client_builder().no_proxy().build().unwrap();
        assert_eq!(
            crate::test_http::assert_defaults(|url| super::fetch_bounded(&client, url)),
            Err(super::CatalogFetch::Unavailable)
        );
    }

    #[test]
    #[cfg(feature = "live")]
    fn catalog_response_is_readable_before_a_chunked_body_finishes() {
        use std::{io::Write, net::TcpListener, sync::mpsc, thread, time::Duration};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/catalog", listener.local_addr().unwrap());
        let (finish, wait) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n[\r\n")
                .unwrap();
            wait.recv_timeout(Duration::from_secs(60)).unwrap();
            socket.write_all(b"1\r\n]\r\n0\r\n\r\n").unwrap();
        });

        let client = net::client_builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let mut response = super::open_response(&client, &url).unwrap();
        let mut first = [0];
        response.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"[");
        finish.send(()).unwrap();
        let mut rest = Vec::new();
        response.read_to_end(&mut rest).unwrap();
        assert_eq!(&rest, b"]");
        server.join().unwrap();
    }

    use std::io::Read;

    use super::{CatalogFetch, MAX_CATALOG_BYTES, read_bounded};

    /// The upstream catalogue exceeded the previous 64 MiB limit in October 2026.
    const LIVE_WFCD_ITEMS_BYTES: usize = 68_640_011;

    fn body(length: usize) -> impl Read {
        std::io::repeat(b' ').take(length as u64)
    }

    #[test]
    fn the_live_wfcd_items_catalog_is_within_the_limit() {
        let bytes =
            read_bounded(body(LIVE_WFCD_ITEMS_BYTES)).expect("the live catalog size is accepted");
        assert_eq!(bytes.len(), LIVE_WFCD_ITEMS_BYTES);
    }

    #[test]
    fn a_body_at_the_limit_is_accepted_and_one_byte_over_is_refused() {
        assert_eq!(
            read_bounded(body(MAX_CATALOG_BYTES)).map(|bytes| bytes.len()),
            Ok(MAX_CATALOG_BYTES)
        );
        assert_eq!(
            read_bounded(body(MAX_CATALOG_BYTES + 1)).map(|bytes| bytes.len()),
            Err(CatalogFetch::TooLarge)
        );
    }
}
