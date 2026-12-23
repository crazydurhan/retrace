//! Engine ↔ UI IPC protocol, length-prefixed JSON framing codec, and cross-platform
//! local transport (`Named Pipe` on Windows, `Unix Domain Socket` on Unix) for Retrace.

pub mod codec;
pub mod protocol;
pub mod transport;

pub use codec::{
    FRAME_HEADER_LEN, IpcError, MAX_IPC_FRAME_BYTES, decode_frame, decode_frame_from_slice,
    decode_frame_prefix, encode_frame, read_frame, write_frame,
};
pub use protocol::{
    EngineEvent, EngineTelemetry, IpcMessage, IpcRequest, IpcResponse, WINDOWS_PIPE_NAME,
};
pub use transport::{
    IpcClient, IpcConnection, IpcEndpoint, IpcReader, IpcServer, IpcWriter, default_endpoint,
};
