//! Minimal HTTP probe for the container health check. The runtime image has no
//! shell or curl, so the binary checks itself.

use std::time::Duration;

use anyhow::{Context, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Succeeds when `GET /healthz` on `addr` returns status 200 within 5 seconds.
pub async fn check(addr: &str) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(5), probe(addr))
        .await
        .context("timed out")?
}

async fn probe(addr: &str) -> anyhow::Result<()> {
    let mut stream = TcpStream::connect(addr)
        .await
        .with_context(|| format!("cannot connect to {addr}"))?;
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut buf = Vec::with_capacity(256);
    stream.take(4096).read_to_end(&mut buf).await?;
    let status_line = buf.split(|b| *b == b'\n').next().unwrap_or_default();
    let status_line = String::from_utf8_lossy(status_line);
    let mut parts = status_line.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some(v), Some("200")) if v.starts_with("HTTP/") => Ok(()),
        _ => bail!("unexpected response: {}", status_line.trim()),
    }
}
