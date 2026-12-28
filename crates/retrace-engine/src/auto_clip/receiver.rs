//! Takes the messages that a game sends over HTTP to this computer.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::timeout;

/// The game keeps one connection open.
const MAX_CONNECTIONS: usize = 8;
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;

/// The game writes at least every 30 seconds.
const MAX_SILENCE: Duration = Duration::from_secs(90);

/// Passes on the body of every message until the other end of `messages` is gone.
pub async fn receive(listener: TcpListener, messages: mpsc::Sender<Vec<u8>>) {
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks = tokio::task::JoinSet::new();
    while let Ok(place) = Arc::clone(&connections).acquire_owned().await {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            () = messages.closed() => return,
        };
        match accepted {
            Ok((stream, _)) => {
                let messages = messages.clone();
                tasks.spawn(async move {
                    let _place = place;
                    if let Err(err) = serve(stream, &messages).await {
                        tracing::debug!(error = %err, "a game's connection ended");
                    }
                });
            }
            Err(err) => {
                tracing::warn!(error = %err, "could not take a game's connection");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        while tasks.try_join_next().is_some() {}
    }
}

async fn serve(mut stream: TcpStream, messages: &mpsc::Sender<Vec<u8>>) -> io::Result<()> {
    let mut data = Vec::new();
    loop {
        let head_len = loop {
            let end = data.windows(4).position(|end| end == b"\r\n\r\n");
            if let Some(at) = end.filter(|&at| at <= MAX_HEAD) {
                break at + 4;
            }
            if end.is_some() || data.len() > MAX_HEAD {
                return refuse(&mut stream, "431 Request Header Fields Too Large").await;
            }
            if !read_more(&mut stream, &mut data).await? {
                return Ok(());
            }
        };
        let head = String::from_utf8_lossy(&data[..head_len]).into_owned();
        if !head.starts_with("POST ") {
            return refuse(&mut stream, "405 Method Not Allowed").await;
        }
        let Some(body_len) = content_length(&head) else {
            return refuse(&mut stream, "411 Length Required").await;
        };
        if body_len > MAX_BODY {
            return refuse(&mut stream, "413 Content Too Large").await;
        }
        while data.len() < head_len + body_len {
            if !read_more(&mut stream, &mut data).await? {
                return Ok(());
            }
        }
        let rest = data.split_off(head_len + body_len);
        let body = data.split_off(head_len);
        data = rest;
        if messages.send(body).await.is_err() {
            return Ok(());
        }
        // The game waits for this before it sends the next message.
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .await?;
    }
}

/// Returns `false` at the end of the connection.
async fn read_more(stream: &mut TcpStream, data: &mut Vec<u8>) -> io::Result<bool> {
    let read = timeout(MAX_SILENCE, stream.read_buf(data)).await??;
    Ok(read > 0)
}

fn content_length(head: &str) -> Option<usize> {
    head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse().ok())?
    })
}

async fn refuse(stream: &mut TcpStream, status: &str) -> io::Result<()> {
    let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(answer.as_bytes()).await?;
    stream.shutdown().await
}

#[cfg(test)]
#[path = "receiver_tests.rs"]
mod tests;
