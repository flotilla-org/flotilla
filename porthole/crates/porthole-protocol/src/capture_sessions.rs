use serde::{Deserialize, Serialize};

/// The launchd `MachServices` name portholed owns for the jackstay native
/// setup channel on macOS (ADR-0007). Consumers reach the XPC attach
/// service by looking this name up; the LaunchAgent plist written by
/// `porthole install` registers it.
pub const MACOS_NATIVE_ATTACH_MACH_SERVICE: &str = "work.flotilla.porthole.attach";
pub const NATIVE_ATTACH_TRANSPORT_MACOS_XPC: u32 = 1;
pub const NATIVE_ATTACH_TRANSPORT_UNIX_SOCKET: u32 = 2;
/// Windows: a Jackstay Local Endpoint (Wheelhouse ADR 0011) named pipe in
/// `Session` scope. `endpoint` is the logical endpoint name, rendered by
/// `jackstay::local::connect`. The consumer sends one
/// [`WindowsNativeAttachRequest`] line, reads one [`WindowsNativeAttachReply`]
/// line, and the same connection then carries Jackstay's D3D11 setup
/// (`serve_d3d11`) or CPU setup (`serve_cpu`), as the reply names. This is a
/// Porthole value: Jackstay's C `ft_native_attach_descriptor` has no Windows
/// transport.
pub const NATIVE_ATTACH_TRANSPORT_WINDOWS_LOCAL_ENDPOINT: u32 = 3;

/// How a consumer reaches a native capture session.
/// Present only on native sessions; its absence means the CPU-shm fd-socket
/// path (`fd_socket_path`) applies. On macOS and Linux the transport and
/// endpoint map directly to `ft_native_attach_descriptor`: macOS uses XPC with
/// the Mach service name as endpoint, Linux uses a Unix-domain socket path.
/// Windows uses a Local Endpoint name
/// ([`NATIVE_ATTACH_TRANSPORT_WINDOWS_LOCAL_ENDPOINT`]). `attach_token` is a
/// per-session capability minted by portholed and conveyed here over the
/// already authenticated control socket, so the daemon never has to recover an
/// agent token's plaintext (it stores only hashes).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativeCaptureInfo {
    pub transport_kind: u32,
    pub endpoint: String,
    pub attach_token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateCaptureSessionResponse {
    pub session_id: String,
    pub source_id: u64,
    pub track_id: u64,
    pub status: String,
    pub status_message: Option<String>,
    pub fd_socket_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<NativeCaptureInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaptureSessionResponse {
    pub session_id: String,
    pub source_id: u64,
    pub track_id: u64,
    pub status: String,
    pub status_message: Option<String>,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixel_format: String,
    pub fd_socket_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<NativeCaptureInfo>,
}

/// Optional body of `POST /capture-sessions/surfaces/{id}`: host capture
/// policy handed to the platform capture backend at start. Every field is
/// optional; `{}` (or no body) keeps the defaults. Only Windows native
/// sessions (`?native=true`) accept non-default values today; other paths
/// refuse them as `adapter_unsupported` rather than ignoring them.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct CaptureSessionRequest {
    /// Draw the pointer into captured frames. Default: true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<bool>,
    /// Whether the system capture border may be shown. Default: `prefer_hidden`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<CaptureBorderPolicy>,
    /// Deliver frames at most this often, in milliseconds (1..=10000).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_update_interval_ms: Option<u32>,
    /// Published image size. Default: the source size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<CaptureOutputPolicy>,
}

impl CaptureSessionRequest {
    /// True when no field overrides a default.
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.cursor.is_none()
            && self.border.is_none()
            && self.min_update_interval_ms.is_none()
            && matches!(self.output, None | Some(CaptureOutputPolicy::Source))
    }
}

/// The capture border some systems draw around a captured window.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CaptureBorderPolicy {
    /// Leave the system's border.
    Show,
    /// Ask for no border; capture with one if the system refuses.
    PreferHidden,
    /// Ask for no border; fail the start if the system refuses.
    RequireHidden,
}

/// Published image size, fixed for the session's life.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum CaptureOutputPolicy {
    /// The captured region's own size; a resize publishes a new size.
    Source,
    /// Scale down, preserving aspect, to fit within this size; never up.
    Fit { width: u32, height: u32 },
    /// Always this size: the region is scaled to fit, preserving aspect,
    /// centred on black.
    Fixed { width: u32, height: u32 },
}

/// First line a consumer sends on a Windows native attach endpoint.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum WindowsNativeAttachRequest {
    OpenNativeCapture { session_id: String, attach_token: String },
}

/// The publication an opened Windows native connection carries next.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WindowsNativePublication {
    /// Jackstay D3D11 setup: shared textures and an `ID3D11Fence`.
    D3d11,
    /// Jackstay CPU setup (the device cannot share fences).
    Cpu,
}

/// Reply line to [`WindowsNativeAttachRequest`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum WindowsNativeAttachReply {
    /// Jackstay setup for `publication` follows on this connection. A later
    /// epoch (device loss) closes this publication; attach again.
    NativeCaptureOpened {
        publication: WindowsNativePublication,
        epoch: u64,
    },
    Rejected {
        message: String,
    },
}

/// The reply line is bounded; Jackstay setup bytes follow it.
pub const MAX_NATIVE_ATTACH_REPLY: usize = 16 * 1024;

/// Why a Windows native attach exchange did not open.
#[derive(Debug)]
pub enum NativeAttachError {
    Io(std::io::Error),
    /// A reply that is too long or not a [`WindowsNativeAttachReply`].
    Protocol(String),
    /// The session refused: wrong token, closed or failed session, or the
    /// connection limit. The message is the daemon's.
    Rejected(String),
}

impl std::fmt::Display for NativeAttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "native attach I/O: {error}"),
            Self::Protocol(message) => write!(f, "native attach protocol: {message}"),
            Self::Rejected(message) => write!(f, "native attach rejected: {message}"),
        }
    }
}

impl std::error::Error for NativeAttachError {}

/// The consumer's side of a Windows native attach: send one
/// [`WindowsNativeAttachRequest`] line on `stream` and read the one
/// [`WindowsNativeAttachReply`] line. The track handshake and Jackstay setup
/// follow on the same stream, for the publication returned with its epoch.
pub fn exchange_native_attach<S: std::io::Read + std::io::Write>(
    stream: &mut S,
    session_id: &str,
    attach_token: &str,
) -> Result<(WindowsNativePublication, u64), NativeAttachError> {
    let mut line = serde_json::to_vec(&WindowsNativeAttachRequest::OpenNativeCapture {
        session_id: session_id.to_owned(),
        attach_token: attach_token.to_owned(),
    })
    .map_err(|error| NativeAttachError::Protocol(error.to_string()))?;
    line.push(b'\n');
    stream.write_all(&line).map_err(NativeAttachError::Io)?;
    stream.flush().map_err(NativeAttachError::Io)?;
    // One byte at a time: setup bytes follow the newline.
    let mut reply = Vec::new();
    loop {
        if reply.len() == MAX_NATIVE_ATTACH_REPLY {
            return Err(NativeAttachError::Protocol("attach reply is too large".to_owned()));
        }
        let mut byte = [0];
        stream.read_exact(&mut byte).map_err(NativeAttachError::Io)?;
        if byte == *b"\n" {
            break;
        }
        reply.push(byte[0]);
    }
    match serde_json::from_slice(&reply).map_err(|error| NativeAttachError::Protocol(error.to_string()))? {
        WindowsNativeAttachReply::NativeCaptureOpened { publication, epoch } => Ok((publication, epoch)),
        WindowsNativeAttachReply::Rejected { message } => Err(NativeAttachError::Rejected(message)),
    }
}

/// Request output dimensions in pixels, independently of source geometry.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CaptureOutputRequest {
    pub width: u32,
    pub height: u32,
}

/// Backend acceptance does not assert that a new frame/pool is published yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaptureOutputResponse {
    pub session_id: String,
    pub requested: CaptureOutputRequest,
}

#[cfg(test)]
mod tests {
    use super::{CreateCaptureSessionResponse, NativeCaptureInfo};

    #[test]
    fn cpu_session_omits_the_native_field() {
        let cpu = CreateCaptureSessionResponse {
            session_id: "s".into(),
            source_id: 1,
            track_id: 2,
            status: "running".into(),
            status_message: None,
            fd_socket_path: "/tmp/x.sock".into(),
            native: None,
        };
        let json = serde_json::to_string(&cpu).unwrap();
        assert!(!json.contains("native"), "absent native field must not serialize: {json}");
        // And a payload without the field deserializes (back-compat / CPU path).
        let decoded: CreateCaptureSessionResponse = serde_json::from_str(
            r#"{"session_id":"s","source_id":1,"track_id":2,"status":"running","status_message":null,"fd_socket_path":"/tmp/x.sock"}"#,
        )
        .unwrap();
        assert!(decoded.native.is_none());
    }

    #[test]
    fn capture_policy_defaults_and_rejects_unknown_fields() {
        use super::{CaptureBorderPolicy, CaptureOutputPolicy, CaptureSessionRequest};
        let empty: CaptureSessionRequest = serde_json::from_str("{}").unwrap();
        assert!(empty.is_default());
        assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");
        let policy: CaptureSessionRequest = serde_json::from_str(
            r#"{"cursor":false,"border":"require_hidden","min_update_interval_ms":20,"output":{"mode":"fit","width":640,"height":480}}"#,
        )
        .unwrap();
        assert_eq!(policy.cursor, Some(false));
        assert_eq!(policy.border, Some(CaptureBorderPolicy::RequireHidden));
        assert_eq!(policy.min_update_interval_ms, Some(20));
        assert_eq!(policy.output, Some(CaptureOutputPolicy::Fit { width: 640, height: 480 }));
        assert!(!policy.is_default());
        assert!(serde_json::from_str::<CaptureSessionRequest>(r#"{"cursour":false}"#).is_err());
        assert!(serde_json::from_str::<CaptureSessionRequest>(r#"{"output":{"mode":"stretch"}}"#).is_err());
    }

    #[test]
    fn windows_attach_lines_are_tagged() {
        use super::{WindowsNativeAttachReply, WindowsNativeAttachRequest, WindowsNativePublication};
        let request = WindowsNativeAttachRequest::OpenNativeCapture {
            session_id: "s".into(),
            attach_token: "t".into(),
        };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"op":"open_native_capture","session_id":"s","attach_token":"t"}"#
        );
        let reply = WindowsNativeAttachReply::NativeCaptureOpened {
            publication: WindowsNativePublication::D3d11,
            epoch: 1,
        };
        assert_eq!(
            serde_json::to_string(&reply).unwrap(),
            r#"{"op":"native_capture_opened","publication":"d3d11","epoch":1}"#
        );
    }

    /// The consumer's request bytes, then a scripted reply and whatever follows it.
    struct Peer {
        written: Vec<u8>,
        reply: std::io::Cursor<Vec<u8>>,
    }

    impl std::io::Read for Peer {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.reply.read(buf)
        }
    }

    impl std::io::Write for Peer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn peer(reply: &[u8]) -> Peer {
        Peer {
            written: Vec::new(),
            reply: std::io::Cursor::new(reply.to_vec()),
        }
    }

    #[test]
    fn the_attach_exchange_reads_exactly_one_reply_line() {
        use super::{WindowsNativePublication, exchange_native_attach};
        let mut stream = peer(b"{\"op\":\"native_capture_opened\",\"publication\":\"cpu\",\"epoch\":3}\nSETUP");
        let opened = exchange_native_attach(&mut stream, "s\"1", "t").unwrap();
        assert_eq!(opened, (WindowsNativePublication::Cpu, 3));
        assert_eq!(
            stream.written,
            b"{\"op\":\"open_native_capture\",\"session_id\":\"s\\\"1\",\"attach_token\":\"t\"}\n"
        );
        assert_eq!(
            stream.reply.position(),
            stream.reply.get_ref().len() as u64 - 5,
            "setup bytes stay unread"
        );
    }

    #[test]
    fn the_attach_exchange_reports_refusals_and_bad_replies() {
        use super::{NativeAttachError, exchange_native_attach};
        let refused = exchange_native_attach(&mut peer(b"{\"op\":\"rejected\",\"message\":\"caf\\u00e9 closed\"}\n"), "s", "t");
        assert!(matches!(refused, Err(NativeAttachError::Rejected(message)) if message == "caf\u{e9} closed"));
        let unknown = exchange_native_attach(
            &mut peer(b"{\"op\":\"native_capture_opened\",\"publication\":\"gl\",\"epoch\":1}\n"),
            "s",
            "t",
        );
        assert!(matches!(unknown, Err(NativeAttachError::Protocol(_))));
        let closed = exchange_native_attach(&mut peer(b"{\"op\""), "s", "t");
        assert!(matches!(closed, Err(NativeAttachError::Io(_))));
        let long = vec![b' '; super::MAX_NATIVE_ATTACH_REPLY + 1];
        assert!(matches!(
            exchange_native_attach(&mut peer(&long), "s", "t"),
            Err(NativeAttachError::Protocol(_))
        ));
    }

    #[test]
    fn native_session_round_trips_the_attach_capability() {
        let native = CreateCaptureSessionResponse {
            session_id: "s".into(),
            source_id: 1,
            track_id: 2,
            status: "running".into(),
            status_message: None,
            fd_socket_path: String::new(),
            native: Some(NativeCaptureInfo {
                transport_kind: super::NATIVE_ATTACH_TRANSPORT_MACOS_XPC,
                endpoint: "work.flotilla.porthole.attach".into(),
                attach_token: "pta_session.secret".into(),
            }),
        };
        let json = serde_json::to_string(&native).unwrap();
        let decoded: CreateCaptureSessionResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.native, native.native);
    }
}
