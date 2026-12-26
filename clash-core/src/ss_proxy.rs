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
    // 节点域名可能被本机 TUN/fake-IP 接管；用 DoH 拿真实 IP 再拨号。
    let mut effective = ss_url.to_string();
    if let Some(host) = ss_host(ss_url) {
        if host.parse::<std::net::IpAddr>().is_err() {
            if let Some(ip) = resolve_via_doh(host).await {
                if let Some(rewritten) = rewrite_ss_url(ss_url, ip) {
                    effective = rewritten;
                    eprintln!("内置代理：节点域名已通过 DoH 解析为 {ip}");
                }
            }
        }
    }
    let server = ServerConfig::from_url(&effective)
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
                        if let Err(err) = handle_connect(stream, context, &server).await {
                            eprintln!("内置代理连接失败: {err}");
                        }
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

/// ss://method:password@host:port 中的 host（不含端口）。
fn ss_host(ss_url: &str) -> Option<&str> {
    let rest = ss_url.strip_prefix("ss://")?;
    let (_, hostport) = rest.rsplit_once('@')?;
    if let Some(v6) = hostport.strip_prefix('[') {
        return v6.split(']').next();
    }
    hostport.rsplit_once(':').map(|(host, _)| host)
}

/// 把 ss URL 里的域名替换成已解析的 IP，保留认证信息与端口。
fn rewrite_ss_url(ss_url: &str, ip: std::net::IpAddr) -> Option<String> {
    let rest = ss_url.strip_prefix("ss://")?;
    let (userinfo, hostport) = rest.rsplit_once('@')?;
    let port = if let Some(v6) = hostport.strip_prefix('[') {
        v6.split("]:").nth(1)?
    } else {
        hostport.rsplit_once(':')?.1
    };
    port.parse::<u16>().ok()?;
    let host = match ip {
        std::net::IpAddr::V6(v6) => format!("[{v6}]"),
        std::net::IpAddr::V4(v4) => v4.to_string(),
    };
    Some(format!("ss://{userinfo}@{host}:{port}"))
}

/// 依次尝试多个 DoH；拒绝回环/内网/保留地址（有些解析器会返回假 IP）。
/// 全部失败返回 None，调用方保留原域名交给系统/TUN 解析。
async fn resolve_via_doh(host: &str) -> Option<std::net::IpAddr> {
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(6))
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .ok()?;
    let urls = [
        format!("https://dns.alidns.com/resolve?name={host}&type=1"),
        format!("https://doh.pub/dns-query?name={host}&type=A"),
        format!("https://1.1.1.1/dns-query?name={host}&type=A"),
        format!("https://8.8.8.8/resolve?name={host}&type=A"),
    ];
    for url in urls {
        if let Some(ip) = query_doh(&client, &url).await {
            if is_public_ip(ip) {
                return Some(ip);
            }
        }
    }
    None
}

async fn query_doh(client: &reqwest::Client, url: &str) -> Option<std::net::IpAddr> {
    let response = client
        .get(url)
        .header("accept", "application/dns-json")
        .send()
        .await
        .ok()?;
    let value: serde_json::Value = response.json().await.ok()?;
    value.get("Answer")?.as_array()?.iter().find_map(|answer| {
        if answer.get("type")?.as_u64()? != 1 {
            return None;
        }
        answer.get("data")?.as_str()?.parse().ok()
    })
}

fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                // 198.18.0.0/15 基准测试段（常见 fake-ip）
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                // 100.64.0.0/10 运营商 NAT
                || (o[0] == 100 && (64..=127).contains(&o[1])))
        }
        std::net::IpAddr::V6(v6) => {
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local())
        }
    }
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
    fn rejects_fake_and_private_dns_answers() {
        let private = [
            "127.127.127.5",
            "10.1.2.3",
            "192.168.1.1",
            "172.16.0.1",
            "198.18.0.5",
            "100.64.1.1",
            "169.254.1.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
        ];
        for raw in private {
            assert!(!super::is_public_ip(raw.parse().unwrap()), "{raw}");
        }
        for raw in ["14.23.28.107", "1.1.1.1", "2606:4700::1111"] {
            assert!(super::is_public_ip(raw.parse().unwrap()), "{raw}");
        }
    }

    #[test]
    fn rewrites_only_host_part() {
        let url = "ss://aes-256-gcm:pw@node.example.net:8443";
        assert_eq!(super::ss_host(url), Some("node.example.net"));
        assert_eq!(
            super::rewrite_ss_url(url, "1.2.3.4".parse().unwrap()).as_deref(),
            Some("ss://aes-256-gcm:pw@1.2.3.4:8443")
        );
        let v6 = "ss://m:pw@[2001:db8::1]:443";
        assert_eq!(super::ss_host(v6), Some("2001:db8::1"));
        assert_eq!(
            super::rewrite_ss_url(v6, "2001:db8::2".parse().unwrap()).as_deref(),
            Some("ss://m:pw@[2001:db8::2]:443")
        );
    }

    #[test]
    fn parses_connect_targets() {
        assert_eq!(parse_target("example.com:443").unwrap(), ("example.com".into(), 443));
        assert_eq!(parse_target("[::1]:443").unwrap(), ("::1".into(), 443));
        assert!(parse_target("example.com").is_err());
    }
}
