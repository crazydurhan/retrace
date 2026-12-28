use std::path::PathBuf;

use retrace_config::{AudioMode, AudioSourceConfig, RetraceConfig};
use retrace_core::{
    AudioDeviceInfo, EncoderBackendKind, EncoderCapability, GpuAdapterInfo, GpuVendor, MonitorInfo,
    ReplayState, RetraceError, VideoCodec,
};
use retrace_ipc::{
    EngineEvent, EngineTelemetry, IpcClient, IpcEndpoint, IpcError, IpcMessage, IpcRequest,
    IpcResponse, IpcServer, MAX_IPC_FRAME_BYTES, WINDOWS_PIPE_NAME, decode_frame,
    decode_frame_from_slice, decode_frame_prefix, default_endpoint, encode_frame, read_frame,
    write_frame,
};
use tokio::io::AsyncWriteExt;

fn unique_test_endpoint() -> IpcEndpoint {
    IpcEndpoint::unique_temp("retrace-ipc-test")
}

fn sample_telemetry() -> EngineTelemetry {
    EngineTelemetry {
        state: ReplayState::Buffering,
        active_gpu_name: Some("NVIDIA GeForce RTX 5060 Laptop".to_string()),
        active_backend: Some(EncoderBackendKind::NvencNative),
        active_codec: Some(VideoCodec::Av1),
        hdr_tonemap_active: true,
        optimus_bridge_active: true,
        width: 1920,
        height: 1080,
        fps: 60,
        new_frames_per_sec: 58,
        buffered_secs: 59.5,
        target_secs: 60,
        buffer_ram_mb: 134.25,
        memory_limited: true,
        dropped_frames: 2,
        audio_mode: AudioMode::MultiTrack,
        hotkey_conflict: Some("Alt+F10 already registered".to_string()),
        mic_muted: false,
    }
}

#[tokio::test]
async fn server_and_client_exchange_requests_and_events() {
    let endpoint = unique_test_endpoint();
    let server = IpcServer::bind(&endpoint).await.unwrap();
    let client_endpoint = endpoint.clone();

    let client_task = tokio::spawn(async move {
        let mut client = IpcClient::connect(&client_endpoint).await.unwrap();
        client
            .send(IpcMessage::Request {
                id: 1,
                body: IpcRequest::GetStatus,
            })
            .await
            .unwrap();
        let resp = client.recv().await.unwrap();
        let event = client.recv().await.unwrap();
        (resp, event)
    });

    let mut conn = server.accept().await.unwrap();
    let req = conn.recv().await.unwrap();
    assert!(matches!(
        req,
        IpcMessage::Request {
            id: 1,
            body: IpcRequest::GetStatus
        }
    ));

    conn.send(IpcMessage::Response {
        id: 1,
        body: IpcResponse::Ok,
    })
    .await
    .unwrap();

    let expected_event = EngineEvent::RecoveryStateChanged {
        state: ReplayState::Recovering,
        detail: Some("DXGI_ERROR_ACCESS_LOST".to_string()),
    };
    conn.send(IpcMessage::Event(expected_event.clone()))
        .await
        .unwrap();

    let (resp, event) = client_task.await.unwrap();
    assert!(matches!(
        resp,
        IpcMessage::Response {
            id: 1,
            body: IpcResponse::Ok
        }
    ));
    assert_eq!(event, IpcMessage::Event(expected_event));
}

#[test]
fn codec_rejects_oversized_frame_header() {
    let bad = (5 * 1024 * 1024u32).to_le_bytes().to_vec();
    let err = decode_frame_from_slice(&bad).unwrap_err();
    assert!(matches!(
        err,
        IpcError::FrameTooLarge {
            len,
            max: MAX_IPC_FRAME_BYTES
        } if len == 5 * 1024 * 1024
    ));
}

#[tokio::test]
async fn async_read_frame_rejects_oversized_header_before_allocating() {
    let (mut writer, mut reader) = tokio::io::duplex(64);
    // Advertise nearly 4 GiB without sending any payload; reader must reject immediately.
    writer.write_all(&u32::MAX.to_le_bytes()).await.unwrap();
    writer.flush().await.unwrap();

    let err = read_frame(&mut reader).await.unwrap_err();
    assert!(matches!(
        err,
        IpcError::FrameTooLarge {
            len,
            max: MAX_IPC_FRAME_BYTES
        } if len == u32::MAX as usize
    ));
}

#[tokio::test]
async fn codec_handles_truncation_empty_trailing_and_eof_errors() {
    // Shorter than 4-byte header.
    assert!(matches!(
        decode_frame_from_slice(&[1, 2]),
        Err(IpcError::IncompleteFrame {
            expected: 4,
            available: 2
        })
    ));

    // Zero-length payload.
    assert!(matches!(
        decode_frame_from_slice(&0u32.to_le_bytes()),
        Err(IpcError::EmptyFrame)
    ));

    // Valid length header with truncated payload.
    let mut truncated = 10u32.to_le_bytes().to_vec();
    truncated.extend_from_slice(b"{}");
    assert!(matches!(
        decode_frame_from_slice(&truncated),
        Err(IpcError::IncompleteFrame {
            expected: 14,
            available: 6
        })
    ));

    // Invalid JSON inside valid length prefix.
    let mut bad_json = 3u32.to_le_bytes().to_vec();
    bad_json.extend_from_slice(b"{{{");
    assert!(matches!(
        decode_frame_from_slice(&bad_json),
        Err(IpcError::Json(_))
    ));

    // Concatenated frames: decode_frame_from_slice rejects trailing bytes, while
    // decode_frame_prefix consumes one frame at a time.
    let msg1 = IpcMessage::Request {
        id: 10,
        body: IpcRequest::StartBuffer,
    };
    let msg2 = IpcMessage::Request {
        id: 11,
        body: IpcRequest::StopBuffer,
    };
    let mut combined = encode_frame(&msg1).unwrap();
    combined.extend_from_slice(&encode_frame(&msg2).unwrap());

    assert!(matches!(
        decode_frame_from_slice(&combined),
        Err(IpcError::TrailingBytes { .. })
    ));

    let (decoded1, used1) = decode_frame_prefix(&combined).unwrap();
    assert_eq!(decoded1, msg1);
    let (decoded2, used2) = decode_frame_prefix(&combined[used1..]).unwrap();
    assert_eq!(decoded2, msg2);
    assert_eq!(used1 + used2, combined.len());

    // Oversized message rejected on encode.
    let huge = IpcMessage::Response {
        id: 99,
        body: IpcResponse::Error {
            code: "TOO_BIG".to_string(),
            message: "x".repeat(MAX_IPC_FRAME_BYTES),
        },
    };
    assert!(matches!(
        encode_frame(&huge),
        Err(IpcError::FrameTooLarge { .. })
    ));

    // Clean EOF between frames maps to ConnectionClosed.
    let (writer, mut reader) = tokio::io::duplex(64);
    drop(writer);
    assert!(matches!(
        read_frame(&mut reader).await,
        Err(IpcError::ConnectionClosed)
    ));

    // Mid-header EOF maps to UnexpectedEof.
    let (mut writer, mut reader) = tokio::io::duplex(64);
    writer.write_all(&[0x05, 0x00]).await.unwrap();
    drop(writer);
    assert!(matches!(
        read_frame(&mut reader).await,
        Err(IpcError::UnexpectedEof)
    ));

    // Mid-payload EOF maps to UnexpectedEof.
    let (mut writer, mut reader) = tokio::io::duplex(64);
    writer.write_all(&12u32.to_le_bytes()).await.unwrap();
    writer.write_all(b"{\"Ok\"").await.unwrap();
    drop(writer);
    assert!(matches!(
        read_frame(&mut reader).await,
        Err(IpcError::UnexpectedEof)
    ));

    // Async write_frame / read_frame roundtrip.
    let (mut writer, mut reader) = tokio::io::duplex(4096);
    write_frame(&mut writer, &msg1).await.unwrap();
    write_frame(&mut writer, &msg2).await.unwrap();
    assert_eq!(read_frame(&mut reader).await.unwrap(), msg1);
    assert_eq!(read_frame(&mut reader).await.unwrap(), msg2);
}

#[test]
fn all_protocol_variants_roundtrip_through_codec() {
    let mut cfg = RetraceConfig::default();
    cfg.encoder.preferred_adapter_luid = Some(u64::MAX);
    cfg.audio.mode = AudioMode::MultiTrack;
    cfg.audio
        .sources
        .push(AudioSourceConfig::AppProcessInclude {
            process_name: "VoiceApp.exe".to_string(),
            gain_db: -3.5,
            muted: false,
            tracks: [false, true, false, false, false, false],
        });

    let telemetry = sample_telemetry();
    let messages = vec![
        IpcMessage::Request {
            id: 1,
            body: IpcRequest::GetStatus,
        },
        IpcMessage::Request {
            id: 2,
            body: IpcRequest::GetConfig,
        },
        IpcMessage::Request {
            id: 3,
            body: IpcRequest::UpdateConfig(cfg.clone()),
        },
        IpcMessage::Request {
            id: 4,
            body: IpcRequest::SaveReplay {
                duration_override_secs: Some(30),
            },
        },
        IpcMessage::Request {
            id: 5,
            body: IpcRequest::SaveReplay {
                duration_override_secs: None,
            },
        },
        IpcMessage::Request {
            id: 6,
            body: IpcRequest::StartBuffer,
        },
        IpcMessage::Request {
            id: 7,
            body: IpcRequest::StopBuffer,
        },
        IpcMessage::Request {
            id: 8,
            body: IpcRequest::ListHardware,
        },
        IpcMessage::Request {
            id: 9,
            body: IpcRequest::OpenClipsFolder,
        },
        IpcMessage::Request {
            id: 10,
            body: IpcRequest::ShutdownEngine,
        },
        IpcMessage::Response {
            id: 1,
            body: IpcResponse::Ok,
        },
        IpcMessage::Response {
            id: 2,
            body: IpcResponse::Status(telemetry.clone()),
        },
        IpcMessage::Response {
            id: 3,
            body: IpcResponse::Config(cfg),
        },
        IpcMessage::Response {
            id: 4,
            body: IpcResponse::Hardware {
                adapters: vec![GpuAdapterInfo {
                    luid: 0x0001_0000_0000_1234,
                    name: "NVIDIA GeForce RTX 5060 Laptop".to_string(),
                    vendor: GpuVendor::Nvidia,
                    dedicated_vram_mb: 8192,
                }],
                encoders: vec![EncoderCapability {
                    adapter_luid: 0x0001_0000_0000_1234,
                    backend: EncoderBackendKind::NvencNative,
                    codec: VideoCodec::Av1,
                    max_width: 7680,
                    max_height: 4320,
                    supports_b_frames: true,
                    supports_lookahead: true,
                }],
                monitors: vec![MonitorInfo {
                    id: r"\\.\DISPLAY1".to_string(),
                    name: "Primary Panel".to_string(),
                    adapter_luid: 0x0000_0000_0000_5678,
                    width: 2560,
                    height: 1600,
                    refresh_hz: 165,
                    is_primary: true,
                    is_hdr: true,
                }],
                audio_devices: vec![AudioDeviceInfo {
                    id: "{0.0.0.00000000}.{1111}".to_string(),
                    name: "Headphones".to_string(),
                    is_input: false,
                    is_default: true,
                }],
                process_loopback_supported: true,
            },
        },
        IpcMessage::Response {
            id: 5,
            body: IpcResponse::ReplaySaved {
                path: PathBuf::from("C:/Users/demo/Videos/Retrace/2026-12-22_Valorant.mp4"),
                duration_ms: 60_000,
                size_bytes: 42_500_123,
            },
        },
        IpcMessage::Response {
            id: 6,
            body: IpcResponse::Error {
                code: "NO_KEYFRAME".to_string(),
                message: "Buffer has no IDR keyframe yet".to_string(),
            },
        },
        IpcMessage::Event(EngineEvent::TelemetryTick(telemetry)),
        IpcMessage::Event(EngineEvent::ClipSaved {
            path: PathBuf::from("/tmp/clip.mp4"),
            app_name: "Valorant".to_string(),
            duration_ms: 30_000,
            size_bytes: 18_000_000,
        }),
        IpcMessage::Event(EngineEvent::HotkeyConflict {
            hotkey: "Alt+F10".to_string(),
            reason: "Already registered by another application".to_string(),
        }),
        IpcMessage::Event(EngineEvent::EncoderFallback {
            requested: EncoderBackendKind::NvencNative,
            active: EncoderBackendKind::MediaFoundationHmft,
            reason: "NV_ENC_ERR_OUT_OF_MEMORY".to_string(),
        }),
        IpcMessage::Event(EngineEvent::RecoveryStateChanged {
            state: ReplayState::Buffering,
            detail: None,
        }),
    ];

    for msg in messages {
        let encoded = encode_frame(&msg).unwrap();
        let len = u32::from_le_bytes(encoded[..4].try_into().unwrap()) as usize;
        assert_eq!(len + 4, encoded.len());
        assert_eq!(decode_frame_from_slice(&encoded).unwrap(), msg);
        assert_eq!(decode_frame(&encoded).unwrap(), msg);
    }
}

#[test]
fn constants_defaults_and_error_conversion_match_contract() {
    assert_eq!(WINDOWS_PIPE_NAME, r"\\.\pipe\retrace-ipc");
    assert_eq!(MAX_IPC_FRAME_BYTES, 4 * 1024 * 1024);

    let ep = default_endpoint();
    #[cfg(windows)]
    {
        let name = ep.to_string();
        let session = name.strip_prefix(WINDOWS_PIPE_NAME).unwrap();
        assert!(session[1..].parse::<u32>().is_ok(), "{name}");
        assert_eq!(ep, default_endpoint());
    }
    #[cfg(unix)]
    assert!(
        matches!(ep, IpcEndpoint::UnixSocket(ref p) if p.to_string_lossy().contains("retrace-ipc"))
    );

    let default_tel = EngineTelemetry::default();
    assert_eq!(default_tel.state, ReplayState::Stopped);
    assert_eq!(default_tel.active_gpu_name, None);
    assert_eq!(default_tel.active_backend, None);
    assert_eq!(default_tel.active_codec, None);
    assert_eq!(default_tel.audio_mode, AudioMode::SingleMix);

    let retrace_err: RetraceError = IpcError::ConnectionClosed.into();
    assert!(matches!(retrace_err, RetraceError::Ipc(_)));
}

#[tokio::test]
async fn client_request_helper_correlates_ids_and_buffers_interleaved_events() {
    let endpoint = unique_test_endpoint();
    let server = IpcServer::bind(&endpoint).await.unwrap();
    let client_endpoint = endpoint.clone();

    let telemetry = sample_telemetry();
    let server_telemetry = telemetry.clone();
    let server_task = tokio::spawn(async move {
        let mut conn = server.accept().await.unwrap();
        let IpcMessage::Request {
            id,
            body: IpcRequest::GetStatus,
        } = conn.recv().await.unwrap()
        else {
            panic!("expected GetStatus request");
        };

        // Emit two events before sending the response to verify client buffers them.
        conn.send(IpcMessage::Event(EngineEvent::TelemetryTick(
            server_telemetry.clone(),
        )))
        .await
        .unwrap();
        conn.send(IpcMessage::Event(EngineEvent::HotkeyConflict {
            hotkey: "Alt+F10".to_string(),
            reason: "conflict".to_string(),
        }))
        .await
        .unwrap();
        conn.send(IpcMessage::Response {
            id,
            body: IpcResponse::Status(server_telemetry),
        })
        .await
        .unwrap();
    });

    let mut client = IpcClient::connect(&client_endpoint).await.unwrap();
    let resp = client.request(IpcRequest::GetStatus).await.unwrap();
    assert_eq!(resp, IpcResponse::Status(telemetry.clone()));

    // Both interleaved events remain available in arrival order via recv().
    assert_eq!(
        client.recv().await.unwrap(),
        IpcMessage::Event(EngineEvent::TelemetryTick(telemetry))
    );
    assert_eq!(
        client.recv().await.unwrap(),
        IpcMessage::Event(EngineEvent::HotkeyConflict {
            hotkey: "Alt+F10".to_string(),
            reason: "conflict".to_string(),
        })
    );

    server_task.await.unwrap();
}

#[tokio::test]
async fn server_handles_multiple_concurrent_clients_and_split_streams() {
    let endpoint = unique_test_endpoint();
    let server = IpcServer::bind(&endpoint).await.unwrap();

    let server_task = tokio::spawn(async move {
        for _ in 0..3 {
            let conn = server.accept().await.unwrap();
            tokio::spawn(async move {
                let (mut reader, mut writer) = conn.into_split();
                let msg = reader.recv().await.unwrap();
                if let IpcMessage::Request { id, body } = msg {
                    let reply = match body {
                        IpcRequest::SaveReplay {
                            duration_override_secs,
                        } => IpcResponse::ReplaySaved {
                            path: PathBuf::from("clip.mp4"),
                            duration_ms: u64::from(duration_override_secs.unwrap_or(60)) * 1000,
                            size_bytes: 1024,
                        },
                        _ => IpcResponse::Ok,
                    };
                    writer
                        .send(IpcMessage::Response { id, body: reply })
                        .await
                        .unwrap();
                }
            });
        }
    });

    let mut handles = Vec::new();
    for secs in [15u32, 30, 45] {
        let ep = endpoint.clone();
        handles.push(tokio::spawn(async move {
            let mut client = IpcClient::connect(&ep).await.unwrap();
            let resp = client
                .request(IpcRequest::SaveReplay {
                    duration_override_secs: Some(secs),
                })
                .await
                .unwrap();
            (secs, resp)
        }));
    }

    for handle in handles {
        let (secs, resp) = handle.await.unwrap();
        assert_eq!(
            resp,
            IpcResponse::ReplaySaved {
                path: PathBuf::from("clip.mp4"),
                duration_ms: u64::from(secs) * 1000,
                size_bytes: 1024,
            }
        );
    }

    server_task.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn unix_server_cleans_up_socket_on_drop_and_recovers_stale_socket() {
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("retrace.sock");
    let endpoint = IpcEndpoint::UnixSocket(sock_path.clone());

    // Create a stale socket file left behind after a process exits without unlinking.
    {
        let _stale = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
    }
    assert!(sock_path.exists());

    // IpcServer::bind must recover from the stale socket.
    let server = IpcServer::bind(&endpoint).await.unwrap();
    assert!(sock_path.exists());

    // A second live bind on the same active socket must fail and NOT delete the live socket.
    let second_bind = IpcServer::bind(&endpoint).await;
    assert!(second_bind.is_err());
    assert!(sock_path.exists());

    // Dropping the live server removes its socket file cleanly.
    drop(server);
    assert!(!sock_path.exists());

    // Binding onto an existing regular file must fail without deleting that file.
    let regular_file = dir.path().join("do-not-delete.txt");
    std::fs::write(&regular_file, b"keep").unwrap();
    let bad_bind = IpcServer::bind(&IpcEndpoint::UnixSocket(regular_file.clone())).await;
    assert!(bad_bind.is_err());
    assert_eq!(std::fs::read(&regular_file).unwrap(), b"keep");
}

#[tokio::test]
async fn client_request_rejects_mismatched_id_and_split_preserves_pending_events() {
    let endpoint = unique_test_endpoint();
    let server = IpcServer::bind(&endpoint).await.unwrap();
    assert_eq!(server.endpoint(), &endpoint);
    let client_ep = endpoint.clone();

    let server_task = tokio::spawn(async move {
        // First client tests buffered event preservation across into_split().
        let mut conn1 = server.accept().await.unwrap();
        let IpcMessage::Request {
            id,
            body: IpcRequest::StartBuffer,
        } = conn1.recv().await.unwrap()
        else {
            panic!("expected StartBuffer");
        };
        conn1
            .send(IpcMessage::Event(EngineEvent::RecoveryStateChanged {
                state: ReplayState::Buffering,
                detail: Some("started".to_string()),
            }))
            .await
            .unwrap();
        conn1
            .send(IpcMessage::Response {
                id,
                body: IpcResponse::error("ALREADY_RUNNING", "buffer already running"),
            })
            .await
            .unwrap();

        // Second client tests mismatched response ID rejection.
        let mut conn2 = server.accept().await.unwrap();
        let IpcMessage::Request { id, .. } = conn2.recv().await.unwrap() else {
            panic!("expected request");
        };
        conn2
            .send(IpcMessage::Response {
                id: id + 999,
                body: IpcResponse::Ok,
            })
            .await
            .unwrap();
    });

    let mut client1 = IpcClient::connect(&client_ep).await.unwrap();
    let resp1 = client1.request(IpcRequest::StartBuffer).await.unwrap();
    assert_eq!(
        resp1,
        IpcResponse::Error {
            code: "ALREADY_RUNNING".to_string(),
            message: "buffer already running".to_string(),
        }
    );
    let (mut reader, _writer) = client1.into_split();
    assert_eq!(
        reader.recv().await.unwrap(),
        IpcMessage::Event(EngineEvent::RecoveryStateChanged {
            state: ReplayState::Buffering,
            detail: Some("started".to_string()),
        })
    );

    let mut client2 = IpcClient::connect(&client_ep).await.unwrap();
    let err = client2.request(IpcRequest::GetStatus).await.unwrap_err();
    assert!(matches!(err, IpcError::UnexpectedMessage { .. }));

    server_task.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn unix_transport_rejects_named_pipe_and_empty_socket_endpoints() {
    let pipe = IpcEndpoint::named_pipe(WINDOWS_PIPE_NAME);
    assert!(matches!(
        IpcServer::bind(&pipe).await,
        Err(IpcError::UnsupportedEndpoint(_))
    ));
    assert!(matches!(
        IpcClient::connect(&pipe).await,
        Err(IpcError::UnsupportedEndpoint(_))
    ));

    let empty = IpcEndpoint::unix_socket(PathBuf::new());
    assert!(matches!(
        IpcServer::bind(&empty).await,
        Err(IpcError::UnsupportedEndpoint(_))
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn connection_recv_is_cancel_safe_mid_header_and_mid_payload() {
    use std::time::Duration;

    let endpoint = unique_test_endpoint();
    let IpcEndpoint::UnixSocket(ref sock_path) = endpoint else {
        unreachable!("unix test endpoint must be UnixSocket");
    };
    let server = IpcServer::bind(&endpoint).await.unwrap();

    let (raw_client_res, conn_res) =
        tokio::join!(tokio::net::UnixStream::connect(sock_path), server.accept());
    let mut raw_client = raw_client_res.unwrap();
    let mut conn = conn_res.unwrap();

    let msg1 = IpcMessage::Request {
        id: 7,
        body: IpcRequest::UpdateConfig(RetraceConfig::default()),
    };
    let msg2 = IpcMessage::Request {
        id: 8,
        body: IpcRequest::GetStatus,
    };
    let frame1 = encode_frame(&msg1).unwrap();
    let frame2 = encode_frame(&msg2).unwrap();
    assert!(frame1.len() > 32);

    // 1. Send only the first 2 bytes of the 4-byte length header, then cancel recv() via select!.
    raw_client.write_all(&frame1[..2]).await.unwrap();
    raw_client.flush().await.unwrap();

    let canceled_mid_header = tokio::select! {
        biased;
        res = conn.recv() => panic!("recv should not resolve mid-header, got {res:?}"),
        () = tokio::time::sleep(Duration::from_millis(25)) => true,
    };
    assert!(canceled_mid_header);

    // 2. Finish header and send first 16 payload bytes, then cancel recv() via timeout.
    raw_client.write_all(&frame1[2..20]).await.unwrap();
    raw_client.flush().await.unwrap();

    assert!(
        tokio::time::timeout(Duration::from_millis(25), conn.recv())
            .await
            .is_err(),
        "recv should time out mid-payload"
    );

    // 3. Deliver the rest of frame1 plus frame2 back-to-back and verify zero desynchronization.
    raw_client.write_all(&frame1[20..]).await.unwrap();
    raw_client.write_all(&frame2).await.unwrap();
    raw_client.flush().await.unwrap();

    assert_eq!(conn.recv().await.unwrap(), msg1);
    assert_eq!(conn.recv().await.unwrap(), msg2);
}

#[cfg(unix)]
#[tokio::test]
async fn client_and_split_reader_preserve_partial_frames_across_cancellations_and_split() {
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("chunked-server.sock");
    let endpoint = IpcEndpoint::UnixSocket(sock_path.clone());
    let raw_listener = tokio::net::UnixListener::bind(&sock_path).unwrap();

    let (client_res, accept_res) =
        tokio::join!(IpcClient::connect(&endpoint), raw_listener.accept());
    let mut client = client_res.unwrap();
    let (mut raw_server, _) = accept_res.unwrap();

    let evt1 = IpcMessage::Event(EngineEvent::TelemetryTick(sample_telemetry()));
    let evt2 = IpcMessage::Event(EngineEvent::HotkeyConflict {
        hotkey: "Alt+F10".to_string(),
        reason: "already bound".to_string(),
    });
    let frame1 = encode_frame(&evt1).unwrap();
    let frame2 = encode_frame(&evt2).unwrap();
    let mid = frame1.len() / 2;
    assert!(mid > 12);

    // Cancel IpcClient::recv mid-header (1 byte received).
    raw_server.write_all(&frame1[..1]).await.unwrap();
    raw_server.flush().await.unwrap();
    tokio::select! {
        biased;
        res = client.recv() => panic!("client.recv should not resolve mid-header, got {res:?}"),
        () = tokio::time::sleep(Duration::from_millis(25)) => {}
    }

    // Cancel IpcClient::recv mid-payload (header complete + partial JSON).
    raw_server.write_all(&frame1[1..mid]).await.unwrap();
    raw_server.flush().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(25), client.recv())
            .await
            .is_err()
    );

    // Transfer in-flight FrameReadState across into_split() to IpcReader.
    let (mut reader, _writer) = client.into_split();

    // Send a few more payload bytes and cancel IpcReader::recv() once more.
    raw_server.write_all(&frame1[mid..mid + 5]).await.unwrap();
    raw_server.flush().await.unwrap();
    tokio::select! {
        biased;
        res = reader.recv() => panic!("reader.recv should not resolve mid-payload, got {res:?}"),
        () = tokio::time::sleep(Duration::from_millis(25)) => {}
    }

    // Complete frame1 and immediately send frame2.
    raw_server.write_all(&frame1[mid + 5..]).await.unwrap();
    raw_server.write_all(&frame2).await.unwrap();
    raw_server.flush().await.unwrap();

    assert_eq!(reader.recv().await.unwrap(), evt1);
    assert_eq!(reader.recv().await.unwrap(), evt2);

    // Verify oversized header split across cancellations is still rejected before allocation.
    let bad_header = (5 * 1024 * 1024u32).to_le_bytes();
    raw_server.write_all(&bad_header[..2]).await.unwrap();
    raw_server.flush().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(25), reader.recv())
            .await
            .is_err()
    );
    raw_server.write_all(&bad_header[2..]).await.unwrap();
    raw_server.flush().await.unwrap();
    assert!(matches!(
        reader.recv().await,
        Err(IpcError::FrameTooLarge {
            len,
            max: MAX_IPC_FRAME_BYTES
        }) if len == 5 * 1024 * 1024
    ));
}
