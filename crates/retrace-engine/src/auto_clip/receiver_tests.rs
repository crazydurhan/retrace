use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use super::*;

async fn start() -> (u16, mpsc::Receiver<Vec<u8>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel(8);
    tokio::spawn(receive(listener, tx));
    (port, rx)
}

/// Sends `request` in pieces and reads one answer.
async fn answer(stream: &mut TcpStream, request: &str) -> String {
    for piece in request.as_bytes().chunks(17) {
        stream.write_all(piece).await.unwrap();
        stream.flush().await.unwrap();
    }
    let mut buf = [0; 512];
    let n = stream.read(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

fn post(body: &str) -> String {
    format!(
        "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\ncontent-length: {}\r\nContent-Type: application/json\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test]
async fn takes_several_messages_over_one_connection() {
    let (port, mut messages) = start().await;
    let mut game = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    for body in ["{\"a\":1}", "{\"a\":2}"] {
        let answer = answer(&mut game, &post(body)).await;
        assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
        assert_eq!(messages.recv().await.unwrap(), body.as_bytes());
    }
}

#[tokio::test]
async fn refuses_everything_else_and_goes_on() {
    let (port, mut messages) = start().await;
    for (request, status) in [
        ("GET / HTTP/1.1\r\nHost: x\r\n\r\n".to_string(), "405"),
        ("POST / HTTP/1.1\r\nHost: x\r\n\r\n".to_string(), "411"),
        (
            "POST / HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n".to_string(),
            "413",
        ),
        (
            format!("POST / HTTP/1.1\r\nX: {}\r\n\r\n", "y".repeat(20_000)),
            "431",
        ),
    ] {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        // The connection may already be closed before the last piece.
        let _ = stream.write_all(request.as_bytes()).await;
        let mut text = String::new();
        let _ = stream.read_to_string(&mut text).await;
        assert!(
            text.starts_with(&format!("HTTP/1.1 {status} "))
                || (text.is_empty() && status == "431"),
            "{status}: {text}"
        );
    }
    let mut game = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    answer(&mut game, &post("{}")).await;
    assert_eq!(messages.recv().await.unwrap(), b"{}");
}
