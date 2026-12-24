//! Binary gRPC-Web for an explicitly chosen Dashboard server. The existing
//! App HTTP client supplies TLS trust and disables automatic redirects.

mod bidi;

pub(in crate::slint_extras::dashboard) use bidi::{SshReader, SshWriter};

use std::{marker::PhantomData, time::Duration};

use polaris_singbox_grpc::{Message, CONNECTION_EVENTS_MAX_FRAME_BYTES};
use reqwest::{
    header::{HeaderValue, ACCEPT, ACCEPT_LANGUAGE, AUTHORIZATION, CONTENT_TYPE},
    Client, Method, Request, Response, Url,
};

const CONTENT: &str = "application/grpc-web+proto";
const MAX_TRAILER_BYTES: usize = 16 * 1024;
const REQUEST_BUDGET: Duration = Duration::from_secs(8);

#[derive(Debug, PartialEq, Eq)]
pub(in crate::slint_extras::dashboard) enum Error {
    Address,
    Credential,
    Timeout,
    Unreachable,
    Wire,
    Status(u8),
}

pub(in crate::slint_extras::dashboard) struct Target {
    url: Url,
    bearer: Option<HeaderValue>,
}

impl Target {
    pub(in crate::slint_extras::dashboard) fn parse(
        url: &str,
        secret: &str,
    ) -> Result<Self, Error> {
        let text = url.trim();
        let url = if text.contains("://") {
            Url::parse(text)
        } else {
            Url::parse(&format!("http://{text}"))
        }
        .map_err(|_| Error::Address)?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Address);
        }
        let bearer = if secret.is_empty() {
            None
        } else {
            let mut header = HeaderValue::from_str(&format!("Bearer {secret}"))
                .map_err(|_| Error::Credential)?;
            header.set_sensitive(true);
            Some(header)
        };
        Ok(Self { url, bearer })
    }

    pub(in crate::slint_extras::dashboard) fn address(&self) -> &str {
        self.url.as_str()
    }

    pub(in crate::slint_extras::dashboard) fn has_secret(&self) -> bool {
        self.bearer.is_some()
    }

    pub(in crate::slint_extras::dashboard) fn retain_secret_at_same_address(
        &mut self,
        previous: &Self,
    ) -> bool {
        if self.url != previous.url {
            return false;
        }
        self.bearer = previous.bearer.clone();
        true
    }

    fn request(
        &self,
        language: &'static str,
        method: &'static str,
        message: impl Message,
    ) -> Result<Request, Error> {
        let url = self.rpc_url(method)?;
        let frame = encode_frame(message, false)?;

        let mut request = Request::new(Method::POST, url);
        let headers = request.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(CONTENT));
        headers.insert(ACCEPT, HeaderValue::from_static(CONTENT));
        headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static(language));
        headers.insert("x-grpc-web", HeaderValue::from_static("1"));
        if let Some(bearer) = self.bearer.as_ref() {
            headers.insert(AUTHORIZATION, bearer.clone());
        }
        *request.body_mut() = Some(frame.into());
        Ok(request)
    }

    fn rpc_url(&self, method: &'static str) -> Result<Url, Error> {
        let mut url = self.url.clone();
        url.path_segments_mut()
            .map_err(|_| Error::Address)?
            .pop_if_empty()
            .push("daemon.StartedService")
            .push(method);
        Ok(url)
    }

    pub(in crate::slint_extras::dashboard) async fn open<R: Message + Default>(
        &self,
        client: &Client,
        language: &'static str,
        method: &'static str,
        message: impl Message,
    ) -> Result<Stream<R>, Error> {
        let request = self.request(language, method, message)?;
        let response = tokio::time::timeout(REQUEST_BUDGET, client.execute(request))
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|_| Error::Unreachable)?;
        if !response.status().is_success() {
            return Err(match response.status().as_u16() {
                401 => Error::Status(16),
                403 => Error::Status(7),
                _ => Error::Unreachable,
            });
        }
        let content = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .unwrap_or_default();
        if !(content.trim().eq_ignore_ascii_case(CONTENT)
            || content.trim().eq_ignore_ascii_case("application/grpc-web"))
        {
            return Err(Error::Wire);
        }
        let trailers_only = response
            .headers()
            .get("grpc-status")
            .map(|value| parse_status(value.as_bytes()))
            .transpose()?;
        Ok(Stream {
            response,
            frames: Frames::default(),
            terminated: trailers_only.is_some(),
            message: PhantomData,
        })
    }

    pub(in crate::slint_extras::dashboard) async fn first<R: Message + Default>(
        &self,
        client: &Client,
        language: &'static str,
        method: &'static str,
        message: impl Message,
    ) -> Result<R, Error> {
        tokio::time::timeout(REQUEST_BUDGET, async {
            let mut stream = self.open(client, language, method, message).await?;
            stream.next().await?.ok_or(Error::Wire)
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    pub(in crate::slint_extras::dashboard) async fn unary<R: Message + Default>(
        &self,
        client: &Client,
        language: &'static str,
        method: &'static str,
        message: impl Message,
    ) -> Result<R, Error> {
        tokio::time::timeout(REQUEST_BUDGET, async {
            let mut stream = self.open(client, language, method, message).await?;
            let value = stream.next().await?.ok_or(Error::Wire)?;
            if stream.next().await?.is_some() {
                return Err(Error::Wire);
            }
            Ok(value)
        })
        .await
        .map_err(|_| Error::Timeout)?
    }
}

pub(in crate::slint_extras::dashboard) struct Stream<R> {
    response: Response,
    frames: Frames,
    terminated: bool,
    message: PhantomData<R>,
}

impl<R: Message + Default> Stream<R> {
    pub(in crate::slint_extras::dashboard) async fn next(&mut self) -> Result<Option<R>, Error> {
        if self.terminated {
            return Ok(None);
        }
        loop {
            match self.frames.next()? {
                Some(Frame::Message(payload)) => {
                    return R::decode(payload).map(Some).map_err(|_| Error::Wire);
                }
                Some(Frame::Trailers) => {
                    self.terminated = true;
                    return Ok(None);
                }
                Some(Frame::Headers) => return Err(Error::Wire),
                None => {}
            }
            let chunk = self
                .response
                .chunk()
                .await
                .map_err(|_| Error::Unreachable)?;
            let Some(chunk) = chunk else {
                // EOF alone does not acknowledge a mutation.
                return Err(Error::Wire);
            };
            self.frames.append(&chunk);
        }
    }
}

fn encode_frame(message: impl Message, websocket: bool) -> Result<Vec<u8>, Error> {
    let size = u32::try_from(message.encoded_len()).map_err(|_| Error::Wire)?;
    let mut frame = Vec::with_capacity(size as usize + 5 + usize::from(websocket));
    if websocket {
        frame.push(0);
    }
    frame.push(0);
    frame.extend_from_slice(&size.to_be_bytes());
    message.encode(&mut frame).map_err(|_| Error::Wire)?;
    Ok(frame)
}

#[derive(Default)]
struct Frames {
    bytes: Vec<u8>,
    read: usize,
    allow_initial_headers: bool,
    max_message: Option<usize>,
}

enum Frame<'a> {
    Message(&'a [u8]),
    Headers,
    Trailers,
}

impl Frames {
    fn append(&mut self, chunk: &[u8]) {
        if self.read != 0 {
            self.bytes.drain(..self.read);
            self.read = 0;
        }
        self.bytes.extend_from_slice(chunk);
    }

    fn next(&mut self) -> Result<Option<Frame<'_>>, Error> {
        let pending = &self.bytes[self.read..];
        let Some((&flag, size)) = pending.get(..5).and_then(|bytes| bytes.split_first()) else {
            return Ok(None);
        };
        let size = u32::from_be_bytes(size.try_into().map_err(|_| Error::Wire)?) as usize;
        match flag {
            0 if size
                <= self
                    .max_message
                    .unwrap_or(CONNECTION_EVENTS_MAX_FRAME_BYTES) => {}
            0x80 if size <= MAX_TRAILER_BYTES => {}
            _ => return Err(Error::Wire),
        }
        let end = 5 + size;
        let Some(payload) = pending.get(5..end) else {
            return Ok(None);
        };
        self.read += end;
        let allow_initial_headers = std::mem::take(&mut self.allow_initial_headers);
        if flag == 0 {
            return Ok(Some(Frame::Message(payload)));
        }
        let mut status = None;
        for line in payload.split(|byte| *byte == b'\n') {
            let Some(separator) = line.iter().position(|byte| *byte == b':') else {
                continue;
            };
            if line[..separator].eq_ignore_ascii_case(b"grpc-status") {
                if status.is_some() {
                    return Err(Error::Wire);
                }
                status = Some(parse_status(&line[separator + 1..])?);
            }
        }
        match status {
            Some(()) if end == pending.len() => Ok(Some(Frame::Trailers)),
            None if allow_initial_headers => Ok(Some(Frame::Headers)),
            _ => Err(Error::Wire),
        }
    }
}

fn parse_status(value: &[u8]) -> Result<(), Error> {
    let code = std::str::from_utf8(value)
        .ok()
        .and_then(|value| value.trim().parse::<u8>().ok())
        .filter(|code| *code <= 16)
        .ok_or(Error::Wire)?;
    if code == 0 {
        Ok(())
    } else {
        Err(Error::Status(code))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use polaris_singbox_grpc::daemon;

    fn frame(flag: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![flag];
        bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    #[test]
    fn retains_http_prefix_and_delimits_credentials_on_the_same_authority() {
        let target =
            Target::parse("https://[2001:db8::1]:443/proxy/%E6%B5%8B/", "example").unwrap();
        let request = target
            .request("en-US", "SelectOutbound", daemon::Empty {})
            .unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://[2001:db8::1]/proxy/%E6%B5%8B/daemon.StartedService/SelectOutbound"
        );
        assert_eq!(request.headers()[AUTHORIZATION], "Bearer example");
        assert!(request.headers()[AUTHORIZATION].is_sensitive());
        assert_eq!(request.body().unwrap().as_bytes(), Some(&[0; 5][..]));
        assert!(matches!(
            Target::parse("file:///tmp", ""),
            Err(Error::Address)
        ));
        assert!(matches!(
            Target::parse("https://user:secret@host.test/api", ""),
            Err(Error::Address)
        ));
        assert!(matches!(
            Target::parse("http://host.test", "secret\r\nother: value"),
            Err(Error::Credential)
        ));
    }

    #[test]
    fn frame_fragments_and_protobuf_are_read_until_real_wire_status() {
        let message = daemon::Version {
            version: "example".into(),
            api_version: 3,
        };
        let data = frame(0, &message.encode_to_vec());
        let trailers = frame(0x80, b"grpc-status: 0\r\n");
        let mut reader = Frames::default();
        for byte in &data[..data.len() - 1] {
            reader.append(&[*byte]);
            assert!(reader.next().unwrap().is_none());
        }
        reader.append(&data[data.len() - 1..]);
        let Some(Frame::Message(data)) = reader.next().unwrap() else {
            panic!("expected data");
        };
        assert_eq!(daemon::Version::decode(data).unwrap(), message);
        reader.append(&trailers);
        assert!(matches!(reader.next(), Ok(Some(Frame::Trailers))));
    }

    #[test]
    fn rejects_failed_and_malformed_wire_status_and_unbounded_frames() {
        for (data, expected) in [
            (b"grpc-status: 7\r\n".as_slice(), Error::Status(7)),
            (b"grpc-message: missing\r\n", Error::Wire),
            (b"grpc-status: 0\r\ngrpc-status: 0\r\n", Error::Wire),
        ] {
            let mut reader = Frames::default();
            reader.append(&frame(0x80, data));
            assert!(matches!(reader.next(), Err(failure) if failure == expected));
        }
        let mut reader = Frames::default();
        reader.append(&[0, 255, 255, 255, 255]);
        assert!(matches!(reader.next(), Err(Error::Wire)));
    }
}
