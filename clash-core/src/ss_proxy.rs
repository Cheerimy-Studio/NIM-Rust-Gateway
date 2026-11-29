use shadowsocks::{
    config::{ServerConfig, ServerType},
    context::Context,
    relay::Address,
    ProxyClientStream,
};
use std::net::SocketAddr;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

/// A small local HTTP CONNECT adapter backed by one Shadowsocks node.
/// The listener is intentionally bound to loopback and is only used by the
/// owning process; no unauthenticated LAN proxy is exposed.
pub struct SsProxyHandle {
    addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
}

impl SsProxyHandle {
    pub fn addr(&self) -> SocketAddr { self.addr }

    pub fn stop(mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for SsProxyHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

pub async fn start_shadowsocks_http_proxy(ss_url: &str) -> Result<SsProxyHandle, String> {
    let server = ServerConfig::from_url(ss_url)
        .map_err(|_| "Shadowsocks 节点参数无效".to_string())?;
    let context = Context::new_shared(ServerType::Local);
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| format!("绑定内置代理失败: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let (stop_tx, mut stop_rx) = oneshot::channel();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                accepted = listener.accept() => {
                    let Ok((stream, _peer)) = accepted else { break };
                    let server = server.clone();
                    let context = context.clone();
                    tokio::spawn(async move {
                        let _ = handle_connect(stream, context, &server).await;
                    });
                }
            }
        }
    });
    Ok(SsProxyHandle { addr, stop: Some(stop_tx) })
}

async fn handle_connect(
    stream: TcpStream,
    context: std::sync::Arc<Context>,
    server: &ServerConfig,
) -> Result<(), String> {
    let mut reader = BufReader::new(stream);
    let mut request = Vec::with_capacity(1024);
    loop {
        let mut line = Vec::new();
        let n = reader.read_until(b'\n', &mut line).await.map_err(|e| e.to_string())?;
        if n == 0 || request.len() + n > 8192 {
            return Err("HTTP CONNECT 请求过大".into());
        }
        request.extend_from_slice(&line);
        if request.ends_with(b"\r\n\r\n") || request.ends_with(b"\n\n") {
            break;
        }
    }
    let first = String::from_utf8_lossy(&request)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string();
    let mut parts = first.split_whitespace();
    if parts.next() != Some("CONNECT") {
        let _ = reader
            .get_mut()
            .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\n\r\n")
            .await;
        return Err("仅支持 HTTP CONNECT".into());
    }
    let target = parts.next().ok_or_else(|| "CONNECT 缺少目标".to_string())?;
    let (host, port) = parse_target(target)?;
    let addr = Address::DomainNameAddress(host, port);
    let mut remote = ProxyClientStream::connect(context, server, addr)
        .await
        .map_err(|e| format!("Shadowsocks 拨号失败: {e}"))?;
    reader
        .get_mut()
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await
        .map_err(|e| e.to_string())?;
    let mut inbound = reader.into_inner();
    tokio::io::copy_bidirectional(&mut inbound, &mut remote)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn parse_target(target: &str) -> Result<(String, u16), String> {
    if let Some(rest) = target.strip_prefix('[') {
        let Some(end) = rest.find(']') else { return Err("CONNECT IPv6 目标无效".into()) };
        let host = &rest[..end];
        let port = rest[end + 1..]
            .strip_prefix(':')
            .ok_or_else(|| "CONNECT 缺少端口".to_string())?
            .parse::<u16>()
            .map_err(|_| "CONNECT 端口无效".to_string())?;
        return Ok((host.to_string(), port));
    }
    let (host, port) = target
        .rsplit_once(':')
        .ok_or_else(|| "CONNECT 目标必须是 host:port".to_string())?;
    if host.is_empty() {
        return Err("CONNECT 主机为空".into());
    }
    let port = port.parse::<u16>().map_err(|_| "CONNECT 端口无效".to_string())?;
    Ok((host.to_string(), port))
}

#[cfg(test)]
mod tests {
    use super::parse_target;

    #[test]
    fn parses_connect_targets() {
        assert_eq!(parse_target("example.com:443").unwrap(), ("example.com".into(), 443));
        assert_eq!(parse_target("[::1]:443").unwrap(), ("::1".into(), 443));
        assert!(parse_target("example.com").is_err());
    }
}
