use std::io;

use retrace_core::RetraceError;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::protocol::IpcMessage;

/// Maximum allowed JSON payload size per IPC frame (`4 MiB`).
///
/// Checked against the 4-byte little-endian length prefix before allocating any
/// payload buffer so malformed or adversarial headers cannot trigger unbounded allocations.
pub const MAX_IPC_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Size in bytes of the little-endian unsigned 32-bit frame length prefix.
pub const FRAME_HEADER_LEN: usize = 4;

/// Errors produced by IPC framing, serialization, or transport operations.
#[derive(Debug, Error)]
pub enum IpcError {
    /// Frame payload size exceeds [`MAX_IPC_FRAME_BYTES`].
    #[error("IPC frame size {len} bytes exceeds maximum allowed {max} bytes")]
    FrameTooLarge {
        /// Declared or serialized payload length in bytes.
        len: usize,
        /// Configured ceiling ([`MAX_IPC_FRAME_BYTES`]).
        max: usize,
    },

    /// Frame declared a zero-byte payload.
    #[error("IPC frame has zero-length payload")]
    EmptyFrame,

    /// Input slice did not contain enough bytes for the declared frame.
    #[error("incomplete IPC frame: expected at least {expected} bytes, got {available}")]
    IncompleteFrame {
        /// Minimum number of bytes required.
        expected: usize,
        /// Number of bytes available in the slice.
        available: usize,
    },

    /// Input slice contained unexpected trailing bytes after a complete frame.
    #[error("IPC frame slice has {remaining} unexpected trailing byte(s)")]
    TrailingBytes {
        /// Number of unconsumed bytes remaining after the frame.
        remaining: usize,
    },

    /// Peer closed the IPC connection cleanly at a frame boundary.
    #[error("IPC connection closed by peer")]
    ConnectionClosed,

    /// Peer disconnected mid-header or mid-payload before completing a frame.
    #[error("unexpected EOF while reading IPC frame")]
    UnexpectedEof,

    /// JSON encoding or decoding failure.
    #[error("IPC JSON codec error: {0}")]
    Json(#[from] serde_json::Error),

    /// Underlying OS socket or Named Pipe I/O failure.
    #[error("IPC transport I/O error: {0}")]
    Io(#[from] io::Error),

    /// Caller supplied an [`crate::IpcEndpoint`] kind incompatible with the current OS or invalid path.
    #[error("unsupported or invalid IPC endpoint: {0}")]
    UnsupportedEndpoint(String),

    /// Client received an unexpected message while awaiting a correlated response.
    #[error(
        "unexpected IPC message while awaiting response for request id {expected_request_id}: {detail}"
    )]
    UnexpectedMessage {
        /// Request identifier the client was waiting for.
        expected_request_id: u64,
        /// Human-readable description of the unexpected message.
        detail: String,
    },
}

impl From<IpcError> for RetraceError {
    fn from(err: IpcError) -> Self {
        Self::Ipc(err.to_string())
    }
}

#[inline]
fn validate_payload_len(len: usize) -> Result<(), IpcError> {
    if len > MAX_IPC_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge {
            len,
            max: MAX_IPC_FRAME_BYTES,
        });
    }
    if len == 0 {
        return Err(IpcError::EmptyFrame);
    }
    Ok(())
}

/// Encodes an [`IpcMessage`] into a 4-byte little-endian length-prefixed JSON frame.
///
/// Returns [`IpcError::FrameTooLarge`] if the serialized JSON payload exceeds [`MAX_IPC_FRAME_BYTES`].
pub fn encode_frame(message: &IpcMessage) -> Result<Vec<u8>, IpcError> {
    let mut frame = Vec::with_capacity(256);
    frame.extend_from_slice(&[0u8; FRAME_HEADER_LEN]);
    serde_json::to_writer(&mut frame, message)?;

    let payload_len = frame.len() - FRAME_HEADER_LEN;
    validate_payload_len(payload_len)?;

    let len_u32 = u32::try_from(payload_len).map_err(|_| IpcError::FrameTooLarge {
        len: payload_len,
        max: MAX_IPC_FRAME_BYTES,
    })?;
    frame[..FRAME_HEADER_LEN].copy_from_slice(&len_u32.to_le_bytes());
    Ok(frame)
}

/// Decodes one length-prefixed JSON frame from the start of `bytes`, returning the decoded
/// [`IpcMessage`] and total number of bytes consumed (header + payload).
///
/// Validates the 4-byte length prefix against [`MAX_IPC_FRAME_BYTES`] before inspecting the payload.
pub fn decode_frame_prefix(bytes: &[u8]) -> Result<(IpcMessage, usize), IpcError> {
    if bytes.len() < FRAME_HEADER_LEN {
        return Err(IpcError::IncompleteFrame {
            expected: FRAME_HEADER_LEN,
            available: bytes.len(),
        });
    }

    let header: [u8; FRAME_HEADER_LEN] = bytes[..FRAME_HEADER_LEN]
        .try_into()
        .expect("slice length checked to be at least FRAME_HEADER_LEN");
    let payload_len = u32::from_le_bytes(header) as usize;
    validate_payload_len(payload_len)?;

    let total_len = FRAME_HEADER_LEN
        .checked_add(payload_len)
        .ok_or(IpcError::FrameTooLarge {
            len: payload_len,
            max: MAX_IPC_FRAME_BYTES,
        })?;

    if bytes.len() < total_len {
        return Err(IpcError::IncompleteFrame {
            expected: total_len,
            available: bytes.len(),
        });
    }

    let message = serde_json::from_slice(&bytes[FRAME_HEADER_LEN..total_len])?;
    Ok((message, total_len))
}

/// Decodes a single complete length-prefixed JSON frame from `bytes`.
///
/// Rejects oversized length headers (> [`MAX_IPC_FRAME_BYTES`]), truncated payloads,
/// empty payloads, invalid JSON, and unexpected trailing bytes.
pub fn decode_frame_from_slice(bytes: &[u8]) -> Result<IpcMessage, IpcError> {
    let (message, consumed) = decode_frame_prefix(bytes)?;
    if consumed < bytes.len() {
        return Err(IpcError::TrailingBytes {
            remaining: bytes.len() - consumed,
        });
    }
    Ok(message)
}

/// Alias for [`decode_frame_from_slice`], symmetric with [`encode_frame`].
pub fn decode_frame(bytes: &[u8]) -> Result<IpcMessage, IpcError> {
    decode_frame_from_slice(bytes)
}

/// Writes one length-prefixed JSON frame to an async stream and flushes it.
pub async fn write_frame<W>(writer: &mut W, message: &IpcMessage) -> Result<(), IpcError>
where
    W: AsyncWrite + Unpin,
{
    let frame = encode_frame(message)?;
    writer.write_all(&frame).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads one length-prefixed JSON frame from an async stream.
///
/// Validates the 4-byte length header against [`MAX_IPC_FRAME_BYTES`] **before**
/// allocating the payload buffer. Returns [`IpcError::ConnectionClosed`] on a clean EOF
/// at a frame boundary and [`IpcError::UnexpectedEof`] if the peer disconnects mid-frame.
pub async fn read_frame<R>(reader: &mut R) -> Result<IpcMessage, IpcError>
where
    R: AsyncRead + Unpin,
{
    let mut header = [0u8; FRAME_HEADER_LEN];
    let mut read_bytes = 0usize;
    while read_bytes < FRAME_HEADER_LEN {
        match reader.read(&mut header[read_bytes..]).await {
            Ok(0) => {
                return if read_bytes == 0 {
                    Err(IpcError::ConnectionClosed)
                } else {
                    Err(IpcError::UnexpectedEof)
                };
            }
            Ok(n) => {
                read_bytes += n;
            }
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {
                return if read_bytes == 0 {
                    Err(IpcError::ConnectionClosed)
                } else {
                    Err(IpcError::UnexpectedEof)
                };
            }
            Err(err) => return Err(IpcError::Io(err)),
        }
    }

    let payload_len = u32::from_le_bytes(header) as usize;
    validate_payload_len(payload_len)?;

    let mut payload = vec![0u8; payload_len];
    if let Err(err) = reader.read_exact(&mut payload).await {
        return if matches!(
            err.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
        ) {
            Err(IpcError::UnexpectedEof)
        } else {
            Err(IpcError::Io(err))
        };
    }

    Ok(serde_json::from_slice(&payload)?)
}
