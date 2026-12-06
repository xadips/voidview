use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

use self_update::{
    http::HeaderValue,
    http_client::{HeaderMap, HttpClient, HttpResponse, ReqwestClient},
};

pub(super) fn capped(client: reqwest::blocking::Client, size: u64) -> Arc<dyn HttpClient> {
    Arc::new(CappedClient {
        client: ReqwestClient::from(client),
        size,
    })
}

struct CappedClient {
    client: ReqwestClient,
    size: u64,
}

impl HttpClient for CappedClient {
    fn get(
        &self,
        url: &str,
        headers: &HeaderMap,
        timeout: Option<Duration>,
    ) -> self_update::Result<Box<dyn HttpResponse>> {
        Ok(Box::new(CappedResponse {
            response: self.client.get(url, headers, timeout).map_err(|_| {
                self_update::Error::from(io::Error::other("Windows update download failed"))
            })?,
            size: self.size,
        }))
    }
}

struct CappedResponse {
    response: Box<dyn HttpResponse>,
    size: u64,
}

impl HttpResponse for CappedResponse {
    fn headers(&self) -> &HeaderMap<HeaderValue> {
        self.response.headers()
    }

    fn body(self: Box<Self>) -> Box<dyn Read> {
        Box::new(CappedReader {
            reader: self.response.body(),
            remaining: self.size,
        })
    }
}

struct CappedReader<R> {
    reader: R,
    remaining: u64,
}

impl<R: Read> Read for CappedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let count = self.remaining.min(buf.len() as u64) as usize;
        if count == 0 {
            return match self
                .reader
                .read(&mut [0])
                .map_err(|_| io::Error::other("Windows update download failed"))?
            {
                0 => Ok(0),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Windows update download exceeds expected size",
                )),
            };
        }
        let bytes = self
            .reader
            .read(&mut buf[..count])
            .map_err(|_| io::Error::other("Windows update download failed"))?;
        self.remaining -= bytes as u64;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_rejects_excess_without_writing_the_extra_byte() {
        let bytes = b"abc";
        for input in [&bytes[..2], &bytes[..]] {
            let mut reader = CappedReader {
                reader: input,
                remaining: 2,
            };
            let mut output = Vec::new();
            assert_eq!(reader.read(&mut []).unwrap(), 0);
            let result = io::copy(&mut reader, &mut output);
            assert_eq!(output, b"ab");
            if input.len() > 2 {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            } else {
                assert_eq!(result.unwrap(), 2);
            }
        }
    }
}
