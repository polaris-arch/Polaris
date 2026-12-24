//! Streams on the Core gRPC-Web WebSocket bridge for the selected server.
use crate::commands::taildrop::{SendFailure, SendInput, SendOutput};
use futures::{
    stream::{SplitSink, SplitStream},
    SinkExt, StreamExt,
};
use polaris_singbox_grpc::{daemon, Message, TaildropOutgoingFile, TaildropSendUpdate};
use std::{
    marker::PhantomData,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{
        client::IntoClientRequest,
        handshake::client::Request,
        http::{header::SEC_WEBSOCKET_PROTOCOL, HeaderValue},
        protocol::WebSocketConfig,
        Message as SocketMessage,
    },
    MaybeTlsStream, WebSocketStream,
};

use super::{encode_frame, Error, Frame, Frames, Target, CONTENT, REQUEST_BUDGET};

const SUBPROTOCOL: &str = "grpc-websockets";
const MAX_FRAME: usize = 4 * 1024 * 1024;
// Bound unacknowledged data as the locked Dashboard client does.
const TAILDROP_WINDOW: u64 = 4 * 1024 * 1024;
const TAILDROP_PART: usize = 16_320;
const TAILDROP_IDLE: Duration = Duration::from_secs(30);
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

impl Target {
    fn bidi_request(
        &self,
        language: &'static str,
        method: &'static str,
    ) -> Result<(Request, Vec<u8>), Error> {
        let mut address = self.rpc_url(method)?;
        let scheme = if address.scheme() == "https" {
            "wss"
        } else {
            "ws"
        };
        address.set_scheme(scheme).map_err(|_| Error::Address)?;
        let mut request = address
            .as_str()
            .into_client_request()
            .map_err(|_| Error::Address)?;
        request.headers_mut().insert(
            SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(SUBPROTOCOL),
        );

        // The pinned bridge reads the credential from its initial binary metadata
        // frame, only after a verified WebSocket handshake on this exact authority.
        let mut metadata =
            format!("content-type: {CONTENT}\r\nx-grpc-web: 1\r\naccept-language: {language}\r\n")
                .into_bytes();
        if let Some(bearer) = self.bearer.as_ref() {
            metadata.extend_from_slice(b"authorization: ");
            metadata.extend_from_slice(bearer.as_bytes());
            metadata.extend_from_slice(b"\r\n");
        }
        Ok((request, metadata))
    }

    async fn open_bidi<Response: Message + Default>(
        &self,
        language: &'static str,
        method: &'static str,
    ) -> Result<(Writer, Reader<Response>), Error> {
        let (request, metadata) = self.bidi_request(language, method)?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME))
            .max_frame_size(Some(MAX_FRAME));
        let (mut socket, response) = tokio::time::timeout(
            REQUEST_BUDGET,
            connect_async_with_config(request, Some(config), false),
        )
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Unreachable)?;
        if response.headers().get(SEC_WEBSOCKET_PROTOCOL)
            != Some(&HeaderValue::from_static(SUBPROTOCOL))
        {
            return Err(Error::Wire);
        }
        tokio::time::timeout(
            REQUEST_BUDGET,
            socket.send(SocketMessage::Binary(metadata.into())),
        )
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Unreachable)?;
        let (sink, stream) = socket.split();
        Ok((
            Writer(sink),
            Reader {
                stream,
                frames: Frames {
                    allow_initial_headers: true,
                    max_message: Some(MAX_FRAME),
                    ..Frames::default()
                },
                terminated: false,
                response: PhantomData,
            },
        ))
    }

    pub(in crate::slint_extras::dashboard) async fn ssh(
        &self,
        language: &'static str,
        start: daemon::TailscaleSshStart,
    ) -> Result<(SshWriter, SshReader), Error> {
        let (writer, reader) = self.open_bidi(language, "StartTailscaleSSHSession").await?;
        let mut writer = SshWriter(writer);
        writer
            .send(daemon::tailscale_ssh_client_message::Message::Start(start))
            .await?;
        Ok((writer, reader))
    }

    pub(in crate::slint_extras::dashboard) async fn taildrop_send(
        &self,
        language: &'static str,
        endpoint_tag: String,
        peer_stable_id: String,
        files: Vec<TaildropOutgoingFile>,
    ) -> Result<(TaildropWriter, TaildropReader), SendFailure> {
        let (writer, reader) = self
            .open_bidi(language, "SendTaildropFiles")
            .await
            .map_err(send_error)?;
        let (acknowledged, credit) = watch::channel(0u64);
        let admitted = Arc::new(AtomicU64::new(0));
        let mut writer = TaildropWriter {
            writer,
            credit,
            sent: 0,
            admitted: Arc::clone(&admitted),
        };
        writer
            .send(daemon::taildrop_send_client_message::Message::Start(
                daemon::TaildropSendStart {
                    endpoint_tag,
                    peer_stable_id,
                    files: files
                        .into_iter()
                        .map(|file| daemon::TaildropOutgoingFile {
                            name: file.name,
                            size: file.size,
                        })
                        .collect(),
                },
            ))
            .await?;
        Ok((
            writer,
            TaildropReader {
                reader,
                acknowledged,
                admitted,
            },
        ))
    }
}

struct Writer(SplitSink<Socket, SocketMessage>);
pub(in crate::slint_extras::dashboard) struct SshWriter(Writer);

impl SshWriter {
    pub(in crate::slint_extras::dashboard) async fn send(
        &mut self,
        message: daemon::tailscale_ssh_client_message::Message,
    ) -> Result<(), Error> {
        self.0
            .send(daemon::TailscaleSshClientMessage {
                message: Some(message),
            })
            .await
    }
}

impl Writer {
    async fn send(&mut self, message: impl Message) -> Result<(), Error> {
        let frame = encode_frame(message, true)?;
        if frame.len() > MAX_FRAME {
            return Err(Error::Wire);
        }
        tokio::time::timeout(
            REQUEST_BUDGET,
            self.0.send(SocketMessage::Binary(frame.into())),
        )
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Unreachable)
    }
}

pub(in crate::slint_extras::dashboard) type SshReader = Reader<daemon::TailscaleSshServerMessage>;

pub(in crate::slint_extras::dashboard) struct Reader<Response> {
    stream: SplitStream<Socket>,
    frames: Frames,
    terminated: bool,
    response: PhantomData<Response>,
}

impl<Response: Message + Default> Reader<Response> {
    pub(in crate::slint_extras::dashboard) async fn next(
        &mut self,
    ) -> Result<Option<Response>, Error> {
        if self.terminated {
            return Ok(None);
        }
        loop {
            match self.frames.next()? {
                Some(Frame::Message(payload)) => {
                    return Response::decode(payload).map(Some).map_err(|_| Error::Wire);
                }
                Some(Frame::Trailers) => {
                    self.terminated = true;
                    return Ok(None);
                }
                Some(Frame::Headers) => continue,
                None => {}
            }
            match self.stream.next().await {
                Some(Ok(SocketMessage::Binary(data))) => self.frames.append(&data),
                Some(Ok(SocketMessage::Pong(_) | SocketMessage::Ping(_))) => {}
                Some(Err(_)) => return Err(Error::Unreachable),
                _ => return Err(Error::Wire),
            }
        }
    }
}

fn send_error(_: Error) -> SendFailure {
    (
        "remote Taildrop stream failed".into(),
        "TAILDROP_CALL_FAILED",
    )
}

pub(in crate::slint_extras::dashboard) struct TaildropWriter {
    writer: Writer,
    credit: watch::Receiver<u64>,
    sent: u64,
    admitted: Arc<AtomicU64>,
}

impl TaildropWriter {
    async fn send(
        &mut self,
        message: daemon::taildrop_send_client_message::Message,
    ) -> Result<(), SendFailure> {
        self.writer
            .send(daemon::TaildropSendClientMessage {
                message: Some(message),
            })
            .await
            .map_err(send_error)
    }
}

fn within_window(sent: u64, acknowledged: u64, next: usize) -> bool {
    sent.saturating_sub(acknowledged.min(sent))
        .saturating_add(next as u64)
        <= TAILDROP_WINDOW
}

impl SendInput for TaildropWriter {
    async fn chunk(&mut self, bytes: Vec<u8>) -> Result<(), SendFailure> {
        for part in bytes.chunks(TAILDROP_PART) {
            let sent = self.sent;
            let credit = self
                .credit
                .wait_for(|acknowledged| within_window(sent, *acknowledged, part.len()));
            tokio::time::timeout(TAILDROP_IDLE, credit)
                .await
                .map_err(|_| send_error(Error::Timeout))?
                .map_err(|_| send_error(Error::Wire))?;
            self.sent = self
                .sent
                .checked_add(part.len() as u64)
                .ok_or_else(|| send_error(Error::Wire))?;
            self.admitted.store(self.sent, Ordering::Release);
            self.send(daemon::taildrop_send_client_message::Message::Chunk(
                daemon::TaildropFileChunk {
                    data: part.to_vec(),
                },
            ))
            .await?;
        }
        Ok(())
    }

    async fn file_done(&mut self) -> Result<(), SendFailure> {
        self.send(daemon::taildrop_send_client_message::Message::FileDone(
            daemon::TaildropFileDone {},
        ))
        .await
    }
}

pub(in crate::slint_extras::dashboard) struct TaildropReader {
    reader: Reader<daemon::TaildropSendServerMessage>,
    acknowledged: watch::Sender<u64>,
    admitted: Arc<AtomicU64>,
}

impl SendOutput for TaildropReader {
    async fn update(&mut self) -> Result<Option<TaildropSendUpdate>, SendFailure> {
        use daemon::taildrop_send_server_message::Message;
        while let Some(frame) = self.reader.next().await.map_err(send_error)? {
            match frame.message {
                Some(Message::ReceivedBytes(bytes)) => {
                    let current = u64::try_from(bytes).map_err(|_| send_error(Error::Wire))?;
                    if current > self.admitted.load(Ordering::Acquire) {
                        return Err(send_error(Error::Wire));
                    }
                    self.acknowledged.send_if_modified(|previous| {
                        if *previous >= current {
                            false
                        } else {
                            *previous = current;
                            true
                        }
                    });
                    return Ok(Some(TaildropSendUpdate::ReceivedBytes(bytes)));
                }
                Some(Message::Progress(progress)) => {
                    return Ok(Some(TaildropSendUpdate::Progress {
                        file_index: progress.file_index,
                        sent_bytes: progress.sent_bytes,
                        file_completed: progress.file_completed,
                    }))
                }
                None => {}
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;

    #[test]
    fn terminal_credentials_are_scoped_to_the_selected_upgrade() {
        let target = Target::parse("https://[2001:db8::1]/prefix/", "example").unwrap();
        let (request, metadata) = target
            .bidi_request("fa", "StartTailscaleSSHSession")
            .unwrap();
        assert_eq!(
            request.uri(),
            "wss://[2001:db8::1]/prefix/daemon.StartedService/StartTailscaleSSHSession"
        );
        assert_eq!(request.headers()[SEC_WEBSOCKET_PROTOCOL], SUBPROTOCOL);
        assert!(!request.headers().contains_key(AUTHORIZATION));
        assert_eq!(metadata, b"content-type: application/grpc-web+proto\r\nx-grpc-web: 1\r\naccept-language: fa\r\nauthorization: Bearer example\r\n");
    }

    #[test]
    fn taildrop_upgrade_uses_the_same_selected_authority_and_metadata_custody() {
        let target = Target::parse("https://[2001:db8::1]/prefix/", "example").unwrap();
        let (_, terminal) = target
            .bidi_request("fa", "StartTailscaleSSHSession")
            .unwrap();
        let (upload, upload_metadata) = target.bidi_request("fa", "SendTaildropFiles").unwrap();
        assert_eq!(
            upload.uri(),
            "wss://[2001:db8::1]/prefix/daemon.StartedService/SendTaildropFiles"
        );
        assert!(!upload.headers().contains_key(AUTHORIZATION));
        assert_eq!(upload_metadata, terminal);
    }

    #[test]
    fn socket_header_and_final_status_are_different_frames() {
        fn metadata(text: &[u8]) -> Vec<u8> {
            let mut frame = vec![0x80];
            frame.extend_from_slice(&(text.len() as u32).to_be_bytes());
            frame.extend_from_slice(text);
            frame
        }
        let mut frames = Frames {
            allow_initial_headers: true,
            max_message: Some(MAX_FRAME),
            ..Frames::default()
        };
        let header = metadata(b"content-type: application/grpc\r\n");
        frames.append(&header[..6]);
        assert!(matches!(frames.next(), Ok(None)));
        frames.append(&header[6..]);
        assert!(matches!(frames.next(), Ok(Some(Frame::Headers))));
        let sent = encode_frame(daemon::TailscaleSshServerMessage::default(), true).unwrap();
        assert_eq!(sent, [0; 6]);
        frames.append(&sent[1..]);
        assert!(matches!(frames.next(), Ok(Some(Frame::Message([])))));
        frames.append(&metadata(b"grpc-status: 0\r\n"));
        assert!(matches!(frames.next(), Ok(Some(Frame::Trailers))));
        frames.append(&header);
        assert!(matches!(frames.next(), Err(Error::Wire)));
    }

    #[test]
    fn taildrop_credit_reopens_only_the_acked_payload_capacity() {
        assert!(within_window(0, 0, TAILDROP_PART));
        assert!(!within_window(TAILDROP_WINDOW, 0, 1));
        assert!(within_window(TAILDROP_WINDOW, 4, 4));
        assert!(!within_window(TAILDROP_WINDOW, 4, 5));
        assert!(!within_window(10, 100, TAILDROP_WINDOW as usize + 1));
    }
}
