//! Safe metadata parsing for Clash YAML/JSON subscriptions.
//!
//! This crate deliberately does not retain credentials or implement dialing. It
//! keeps only the metadata needed to inspect a subscription and choose a route.

use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fmt;

mod ss_proxy;
pub use ss_proxy::{start_shadowsocks_http_proxy, SsProxyHandle};

/// A parsed Clash subscription.
#[derive(Clone, PartialEq, Eq)]
pub struct ClashConfig {
    nodes: Vec<ProxyNode>,
    proxy_groups: Vec<ProxyGroup>,
}

impl fmt::Debug for ClashConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClashConfig")
            .field("nodes", &self.nodes)
            .field("proxy_groups", &self.proxy_groups)
            .finish()
    }
}

impl ClashConfig {
    /// Parse either JSON or YAML. JSON is attempted first for JSON-looking input,
    /// then YAML is used as the permissive subscription format.
    pub fn parse(input: &str) -> Result<Self, ParseError> {
        let trimmed = input.trim_start();
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            if let Ok(value) = serde_json::from_str::<Value>(input) {
                return Self::from_value(value);
            }
        }
        let value =
            serde_yaml::from_str::<Value>(input).map_err(|_| ParseError::InvalidDocument)?;
        Self::from_value(value)
    }

    /// Parse a JSON Clash configuration.
    pub fn from_json(input: &str) -> Result<Self, ParseError> {
        let value =
            serde_json::from_str::<Value>(input).map_err(|_| ParseError::InvalidDocument)?;
        Self::from_value(value)
    }

    /// Parse a YAML Clash configuration.
    pub fn from_yaml(input: &str) -> Result<Self, ParseError> {
        let value =
            serde_yaml::from_str::<Value>(input).map_err(|_| ParseError::InvalidDocument)?;
        Self::from_value(value)
    }

    fn from_value(value: Value) -> Result<Self, ParseError> {
        // 少数订阅直接返回 JSON 数组（只有 proxies）。
        if let Some(values) = value.as_array() {
            let nodes: Vec<_> = values
                .iter()
                .enumerate()
                .filter_map(|(index, value)| ProxyNode::from_value(value, index).ok())
                .collect();
            return Ok(Self {
                nodes: dedupe_nodes(nodes),
                proxy_groups: Vec::new(),
            });
        }
        let root = value.as_object().ok_or(ParseError::InvalidDocument)?;
        let nodes = match root.get("proxies") {
            None | Some(Value::Null) => Vec::new(),
            Some(value) => {
                let values = value.as_array().ok_or(ParseError::InvalidField {
                    field: "proxies",
                    message: "expected an array",
                })?;
                // 单条坏数据不应让整份订阅失败（真实订阅里常见）。
                values
                    .iter()
                    .enumerate()
                    .filter_map(|(index, value)| ProxyNode::from_value(value, index).ok())
                    .collect()
            }
        };
        let proxy_groups = match root.get("proxy-groups") {
            None | Some(Value::Null) => Vec::new(),
            Some(value) => {
                let values = value.as_array().ok_or(ParseError::InvalidField {
                    field: "proxy-groups",
                    message: "expected an array",
                })?;
                values
                    .iter()
                    .enumerate()
                    .filter_map(|(index, value)| ProxyGroup::from_value(value, index).ok())
                    .collect()
            }
        };

        Ok(Self {
            nodes: dedupe_nodes(nodes),
            proxy_groups,
        })
    }

    /// Nodes after duplicate entries have been removed.
    pub fn nodes(&self) -> &[ProxyNode] {
        &self.nodes
    }

    /// Extracted proxy groups in their source order.
    pub fn proxy_groups(&self) -> &[ProxyGroup] {
        &self.proxy_groups
    }

    /// Find a node by explicit name. Exact matching is preferred, with a
    /// case-insensitive fallback for callers handling user-entered names.
    pub fn select_node(&self, name: &str) -> Option<&ProxyNode> {
        self.nodes
            .iter()
            .find(|node| node.name() == name)
            .or_else(|| {
                self.nodes
                    .iter()
                    .find(|node| node.name().eq_ignore_ascii_case(name))
            })
    }

    /// Find a node whose name or server identifies it as United States.
    /// 优先返回内置拨号器可处理的节点（Shadowsocks 且无 plugin）。
    pub fn select_us(&self) -> Option<&ProxyNode> {
        self.nodes
            .iter()
            .find(|node| node.is_us() && node.is_dialable())
            .or_else(|| self.nodes.iter().find(|node| node.is_us()))
    }

    /// Find the first node whose server ends with `suffix` (case-insensitive).
    pub fn select_server_suffix(&self, suffix: &str) -> Option<&ProxyNode> {
        let suffix = suffix.trim().to_ascii_lowercase();
        if suffix.is_empty() {
            return None;
        }
        self.nodes.iter().find(|node| {
            node.server()
                .map(server_host)
                .map(|server| server.ends_with(&suffix))
                .unwrap_or(false)
        })
    }

    /// Select a route while retaining whether the selected node is supported.
    pub fn select_route(&self, target: RouteTarget<'_>) -> Option<RouteSelection<'_>> {
        let node = match target {
            RouteTarget::Name(name) => self.select_node(name),
            RouteTarget::ServerSuffix(suffix) => self.select_server_suffix(suffix),
            RouteTarget::UnitedStates => self.select_us(),
        }?;
        Some(RouteSelection { node })
    }

    /// Alias for [`ClashConfig::select_route`] for callers that prefer `route`.
    pub fn route(&self, target: RouteTarget<'_>) -> Option<RouteSelection<'_>> {
        self.select_route(target)
    }

    /// Find a group by name, using the same exact-then-case-insensitive rule.
    pub fn select_group(&self, name: &str) -> Option<&ProxyGroup> {
        self.proxy_groups
            .iter()
            .find(|group| group.name() == name)
            .or_else(|| {
                self.proxy_groups
                    .iter()
                    .find(|group| group.name().eq_ignore_ascii_case(name))
            })
    }
}

/// Parse a Clash YAML or JSON subscription.
pub fn parse(input: &str) -> Result<ClashConfig, ParseError> {
    ClashConfig::parse(input)
}

/// A route selection request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteTarget<'a> {
    /// Select a node by its explicit display name.
    Name(&'a str),
    /// Select the first node whose server ends with this suffix.
    ServerSuffix(&'a str),
    /// Select the first node identified as United States.
    UnitedStates,
}

impl<'a> RouteTarget<'a> {
    pub fn name(name: &'a str) -> Self {
        Self::Name(name)
    }

    pub fn server_suffix(suffix: &'a str) -> Self {
        Self::ServerSuffix(suffix)
    }

    pub fn us() -> Self {
        Self::UnitedStates
    }
}

/// A selected node and its support status. Dialing is intentionally outside
/// this crate; callers can inspect the node before handing it to a dialer.
pub struct RouteSelection<'a> {
    node: &'a ProxyNode,
}

impl<'a> RouteSelection<'a> {
    pub fn node(&self) -> &'a ProxyNode {
        self.node
    }

    pub fn status(&self) -> SupportStatus {
        self.node.status()
    }

    pub fn is_supported(&self) -> bool {
        self.node.is_supported()
    }
}

impl fmt::Debug for RouteSelection<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RouteSelection")
            .field("node", self.node)
            .field("status", &self.status())
            .finish()
    }
}

/// Whether a node can be handled by the currently supported metadata set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupportStatus {
    Supported,
    Unsupported,
}

/// Supported protocol kinds, plus an explicit marker for all other Clash types.
#[derive(Clone, PartialEq, Eq)]
pub enum ProxyType {
    Ss,
    Vmess,
    Trojan,
    Vless,
    Http,
    Socks5,
    Unsupported(String),
}

impl ProxyType {
    pub fn is_supported(&self) -> bool {
        !matches!(self, Self::Unsupported(_))
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Ss => "ss",
            Self::Vmess => "vmess",
            Self::Trojan => "trojan",
            Self::Vless => "vless",
            Self::Http => "http",
            Self::Socks5 => "socks5",
            Self::Unsupported(kind) => kind.as_str(),
        }
    }
}

impl fmt::Debug for ProxyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(kind) => f.debug_tuple("Unsupported").field(kind).finish(),
            _ => f.write_str(self.as_str()),
        }
    }
}

impl fmt::Display for ProxyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Non-secret metadata retained from a proxy entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyMetadata {
    pub tls: Option<bool>,
    pub udp: Option<bool>,
    pub sni: Option<String>,
    pub network: Option<String>,
    pub path: Option<String>,
    pub host: Option<String>,
    pub cipher: Option<String>,
    pub flow: Option<String>,
    pub plugin: Option<String>,
    /// 地区/国家字段（部分订阅用它标注节点归属）。
    pub region: Option<String>,
    pub country: Option<String>,
}

/// A proxy node. Credentials (passwords, UUIDs, tokens, and usernames) are
/// intentionally not retained and therefore cannot leak through `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyNode {
    name: String,
    kind: ProxyType,
    server: Option<String>,
    port: Option<u16>,
    metadata: ProxyMetadata,
    // Dial-only credentials; never included in Debug.
    password: Option<String>,
    uuid: Option<String>,
    username: Option<String>,
    method: Option<String>,
}

impl fmt::Debug for ProxyNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyNode")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("server", &self.server)
            .field("port", &self.port)
            .field("metadata", &self.metadata)
            .finish()
    }
}

impl ProxyNode {
    fn from_value(value: &Value, index: usize) -> Result<Self, ParseError> {
        let object = value.as_object().ok_or(ParseError::InvalidField {
            field: "proxies",
            message: if index == 0 {
                "proxy must be an object"
            } else {
                "proxy entry must be an object"
            },
        })?;
        let name = required_string(object, "name", "proxies")?;
        let raw_kind = required_string(object, "type", "proxies")?.to_ascii_lowercase();
        let kind = match raw_kind.as_str() {
            "ss" | "shadowsocks" => ProxyType::Ss,
            "vmess" => ProxyType::Vmess,
            "trojan" => ProxyType::Trojan,
            "vless" => ProxyType::Vless,
            "http" => ProxyType::Http,
            "socks5" | "socks" => ProxyType::Socks5,
            _ => ProxyType::Unsupported(raw_kind),
        };
        let server = optional_string(object, "server")?.map(|server| redact_server(&server));
        let port = optional_port(object, "port")?;
        let metadata = ProxyMetadata {
            tls: optional_bool(object, "tls")?,
            udp: optional_bool(object, "udp")?,
            sni: optional_string(object, "sni")?
                .or_else(|| optional_string(object, "servername").ok().flatten()),
            network: optional_string(object, "network")?,
            path: optional_string(object, "ws-path")?
                .or_else(|| optional_string(object, "path").ok().flatten()),
            host: host_metadata(object),
            cipher: optional_string(object, "cipher")?,
            flow: optional_string(object, "flow")?,
            // Clash plugin options can contain credentials; keep only the plugin name.
            plugin: optional_string(object, "plugin")?.map(|plugin| {
                plugin
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_owned()
            }),
            region: optional_string(object, "region")?,
            country: optional_string(object, "country")?,
        };
        let password = optional_string(object, "password")?;
        let uuid = optional_string(object, "uuid")?;
        let username = optional_string(object, "username")?;
        let method = optional_string(object, "cipher")?;
        Ok(Self {
            name,
            kind,
            server,
            port,
            metadata,
            password,
            uuid,
            username,
            method,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> &ProxyType {
        &self.kind
    }

    pub fn server(&self) -> Option<&str> {
        self.server.as_deref()
    }

    pub fn port(&self) -> Option<u16> {
        self.port
    }

    pub fn metadata(&self) -> &ProxyMetadata {
        &self.metadata
    }

    pub fn password(&self) -> Option<&str> { self.password.as_deref() }
    pub fn uuid(&self) -> Option<&str> { self.uuid.as_deref() }
    pub fn username(&self) -> Option<&str> { self.username.as_deref() }
    pub fn method(&self) -> Option<&str> { self.method.as_deref() }

    /// Build a Shadowsocks URL for dialers. This method is intentionally
    /// restricted to SS nodes and keeps the URL out of Debug/status objects.
    pub fn shadowsocks_url(&self) -> Option<String> {
        if !matches!(self.kind, ProxyType::Ss) { return None; }
        let server = self.server.as_deref()?;
        let port = self.port?;
        let method = self.method.as_deref()?;
        let password = self.password.as_deref()?;
        // SIP002：userinfo 必须百分号编码，密码里的 / + = 不能直接拼进 URL。
        let host = if server.contains(':') && !server.starts_with('[') {
            format!("[{server}]")
        } else {
            server.to_string()
        };
        Some(format!(
            "ss://{}:{}@{}:{}",
            encode_userinfo(method),
            encode_userinfo(password),
            host,
            port
        ))
    }

    pub fn status(&self) -> SupportStatus {
        if self.is_supported() {
            SupportStatus::Supported
        } else {
            SupportStatus::Unsupported
        }
    }

    pub fn is_supported(&self) -> bool {
        self.kind.is_supported()
    }

    pub fn is_us(&self) -> bool {
        name_is_us(&self.name)
            || self.metadata.region.as_deref().is_some_and(|v| name_is_us(v) || v.eq_ignore_ascii_case("us"))
            || self.metadata.country.as_deref().is_some_and(|v| name_is_us(v) || v.eq_ignore_ascii_case("us"))
            || self.server.as_deref().is_some_and(server_is_us)
    }

    /// 当前内置拨号器能处理的节点：仅 Shadowsocks 且不带 plugin。
    pub fn is_dialable(&self) -> bool {
        matches!(self.kind, ProxyType::Ss) && self.metadata.plugin.is_none()
    }
}

/// A Clash proxy group with its member names and non-secret strategy metadata.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyGroup {
    name: String,
    kind: Option<String>,
    proxies: Vec<String>,
    url: Option<String>,
    interval: Option<u64>,
}

impl fmt::Debug for ProxyGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyGroup")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("proxies", &self.proxies)
            .field("url", &self.url)
            .field("interval", &self.interval)
            .finish()
    }
}

impl ProxyGroup {
    fn from_value(value: &Value, index: usize) -> Result<Self, ParseError> {
        let object = value.as_object().ok_or(ParseError::InvalidField {
            field: "proxy-groups",
            message: if index == 0 {
                "proxy group must be an object"
            } else {
                "proxy group entry must be an object"
            },
        })?;
        let name = required_string(object, "name", "proxy-groups")?;
        let kind = optional_string(object, "type")?;
        let proxies = match object.get("proxies") {
            None => Vec::new(),
            Some(value) => value
                .as_array()
                .ok_or(ParseError::InvalidField {
                    field: "proxy-groups.proxies",
                    message: "expected an array",
                })?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        };
        let url = optional_string(object, "url")?.map(|url| redact_url(&url));
        let interval = optional_u64(object, "interval")?;
        Ok(Self {
            name,
            kind,
            proxies,
            url,
            interval,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn kind(&self) -> Option<&str> {
        self.kind.as_deref()
    }
    pub fn proxies(&self) -> &[String] {
        &self.proxies
    }
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }
    pub fn interval(&self) -> Option<u64> {
        self.interval
    }
}

/// Parsing failures are deliberately generic so malformed input cannot be
/// echoed back with subscription secrets in an error message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    InvalidDocument,
    InvalidField {
        field: &'static str,
        message: &'static str,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDocument => f.write_str("invalid Clash YAML/JSON document"),
            Self::InvalidField { field, message } => write!(f, "invalid field {field}: {message}"),
        }
    }
}

impl std::error::Error for ParseError {}

fn required_string(
    object: &Map<String, Value>,
    field: &'static str,
    parent: &'static str,
) -> Result<String, ParseError> {
    object
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or(ParseError::InvalidField {
            field: parent,
            message: "entry is missing a non-empty string",
        })
}

fn optional_string(
    object: &Map<String, Value>,
    field: &'static str,
) -> Result<Option<String>, ParseError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(|value| value.to_owned())
            .map(Some)
            .ok_or(ParseError::InvalidField {
                field,
                message: "expected a string",
            }),
    }
}

fn optional_bool(
    object: &Map<String, Value>,
    field: &'static str,
) -> Result<Option<bool>, ParseError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(ParseError::InvalidField {
            field,
            message: "expected a boolean",
        }),
    }
}

fn optional_u64(
    object: &Map<String, Value>,
    field: &'static str,
) -> Result<Option<u64>, ParseError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value.as_u64().map(Some).ok_or(ParseError::InvalidField {
            field,
            message: "expected a non-negative integer",
        }),
        Some(Value::String(value)) => {
            value
                .parse::<u64>()
                .map(Some)
                .map_err(|_| ParseError::InvalidField {
                    field,
                    message: "expected a non-negative integer",
                })
        }
        Some(_) => Err(ParseError::InvalidField {
            field,
            message: "expected an integer",
        }),
    }
}

fn optional_port(
    object: &Map<String, Value>,
    field: &'static str,
) -> Result<Option<u16>, ParseError> {
    let value = optional_u64(object, field)?;
    value
        .map(|value| {
            u16::try_from(value).map_err(|_| ParseError::InvalidField {
                field,
                message: "port is out of range",
            })
        })
        .transpose()
}

fn host_metadata(object: &Map<String, Value>) -> Option<String> {
    object
        .get("ws-opts")
        .and_then(Value::as_object)
        .and_then(|ws| ws.get("headers"))
        .and_then(Value::as_object)
        .and_then(|headers| headers.get("Host").or_else(|| headers.get("host")))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            object
                .get("host")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
}

fn dedupe_nodes(nodes: Vec<ProxyNode>) -> Vec<ProxyNode> {
    let mut seen = HashSet::new();
    nodes
        .into_iter()
        .filter(|node| {
            let key = (
                node.name.to_ascii_lowercase(),
                node.kind.as_str().to_owned(),
                node.server.as_deref().unwrap_or("").to_ascii_lowercase(),
                node.port,
            );
            seen.insert(key)
        })
        .collect()
}

fn redact_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (authority, suffix) = rest
        .split_once('/')
        .map_or((rest, ""), |(authority, suffix)| (authority, suffix));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let path = suffix.split(['?', '#']).next().unwrap_or(suffix);
    if path.is_empty() {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}/{path}")
    }
}

fn encode_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn redact_server(server: &str) -> String {
    let server = server.trim();
    let Some((scheme, rest)) = server.split_once("://") else {
        return server.to_owned();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    format!("{scheme}://{host}")
}

fn server_host(server: &str) -> String {
    let server = server.trim();
    let authority = server
        .split_once("://")
        .map_or(server, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(server);
    authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn name_is_us(name: &str) -> bool {
    // 订阅常用中文地区词与国旗 emoji 标记美国节点。
    const US_WORDS: &[&str] = &[
        "美国", "美國", "洛杉矶", "洛杉磯", "圣何塞", "聖荷西", "西雅图", "西雅圖",
        "纽约", "紐約", "达拉斯", "達拉斯", "芝加哥", "迈阿密", "邁阿密", "硅谷", "矽谷",
        "亚特兰大", "亞特蘭大",
    ];
    if name.contains("\u{1F1FA}\u{1F1F8}") || US_WORDS.iter().any(|word| name.contains(word)) {
        return true;
    }
    name.split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .any(|part| {
            matches!(
                part.to_ascii_lowercase().as_str(),
                "us" | "usa" | "unitedstates"
            )
        })
}

fn server_is_us(server: &str) -> bool {
    let host = server_host(server);
    host == "us"
        || host == "usa"
        || host.ends_with(".us")
        || host.ends_with(".usa")
        || host.ends_with("-us")
        || host.ends_with("-usa")
}

#[cfg(test)]
mod tests {
    use super::*;

    const YAML: &str = r#"
proxies:
  - name: "US Secure"
    type: vmess
    server: edge.example.us
    port: 443
    uuid: "secret-uuid"
    tls: true
    sni: cdn.example.us
  - name: "US Secure"
    type: vmess
    server: edge.example.us
    port: 443
    uuid: "another-secret"
  - name: "Japan SS"
    type: ss
    server: jp.example.net
    port: "8388"
    cipher: aes-128-gcm
    password: "secret-password"
  - name: "Future"
    type: hysteria2
    server: future.example.net
    password: "secret-password"
proxy-groups:
  - name: Auto
    type: url-test
    proxies: ["US Secure", "Japan SS"]
    url: https://www.gstatic.com/generate_204
    interval: 300
"#;

    #[test]
    fn parses_yaml_json_and_groups() {
        let config = ClashConfig::from_yaml(YAML).unwrap();
        assert_eq!(config.nodes().len(), 3);
        assert_eq!(config.proxy_groups().len(), 1);
        assert_eq!(
            config.proxy_groups()[0].proxies(),
            &["US Secure", "Japan SS"]
        );
        assert_eq!(config.nodes()[0].kind(), &ProxyType::Vmess);
        assert_eq!(config.nodes()[0].metadata().tls, Some(true));

        let json = serde_json::json!({"proxies": [{"name":"HTTP", "type":"http", "server":"proxy.example.com", "port": 80}]});
        let config = ClashConfig::from_json(&json.to_string()).unwrap();
        assert_eq!(config.nodes()[0].kind(), &ProxyType::Http);
    }

    #[test]
    fn debug_redacts_credentials() {
        let config = ClashConfig::from_yaml(YAML).unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains("secret-uuid"));
        assert!(!debug.contains("another-secret"));
        assert!(!debug.contains("secret-password"));
        assert!(debug.contains("US Secure"));
    }

    #[test]
    fn unsupported_nodes_are_marked_and_selectable() {
        let config = ClashConfig::from_yaml(YAML).unwrap();
        let route = config.select_route(RouteTarget::name("Future")).unwrap();
        assert_eq!(route.status(), SupportStatus::Unsupported);
        assert!(!route.is_supported());
        assert_eq!(route.node().kind().as_str(), "hysteria2");
    }

    #[test]
    fn explicit_and_us_selection_work() {
        let config = ClashConfig::from_yaml(YAML).unwrap();
        assert_eq!(config.select_node("japan ss").unwrap().name(), "Japan SS");
        assert_eq!(config.select_us().unwrap().name(), "US Secure");
        assert!(config.select_node("missing").is_none());
    }

    #[test]
    fn chinese_and_flag_names_count_as_us() {
        let config = ClashConfig::from_yaml(
            "proxies:\n  - {name: \"🇺🇸 美国S01 | IEPL\", type: ss, server: a.example.net, port: 443, cipher: aes-256-gcm, password: p}\n  - {name: \"日本S01\", type: ss, server: b.example.net, port: 443, cipher: aes-256-gcm, password: p}\n  - {name: \"俄罗斯 RUS\", type: ss, server: c.example.net, port: 443, cipher: aes-256-gcm, password: p}\n",
        )
        .unwrap();
        assert_eq!(config.select_us().unwrap().name(), "🇺🇸 美国S01 | IEPL");
        let russia = config.nodes().iter().find(|n| n.name() == "俄罗斯 RUS").unwrap();
        assert!(!russia.is_us());
        let japan = config.nodes().iter().find(|n| n.name() == "日本S01").unwrap();
        assert!(!japan.is_us());
    }

    #[test]
    fn server_suffix_detects_us_without_false_positive() {
        let config = ClashConfig::from_yaml("proxies:\n  - {name: Alpha, type: trojan, server: edge.example.us, port: 443}\n  - {name: Russia, type: trojan, server: rush.example.net, port: 443}\n").unwrap();
        assert_eq!(config.select_us().unwrap().name(), "Alpha");
    }

    #[test]
    fn supports_common_types_and_server_suffix_routes() {
        let config = ClashConfig::from_yaml(
            "proxies:\n  - {name: SS, type: ss, server: ss.example.net, port: 443}\n  - {name: VMess, type: vmess, server: vm.example.net, port: 443}\n  - {name: Trojan, type: trojan, server: tr.example.net, port: 443}\n  - {name: VLess, type: vless, server: vl.example.net, port: 443}\n  - {name: HTTP, type: http, server: http.example.net, port: 80}\n  - {name: SOCKS, type: socks5, server: socks.example.net, port: 1080}\n",
        )
        .unwrap();
        assert_eq!(config.nodes().len(), 6);
        assert!(config.nodes().iter().all(ProxyNode::is_supported));
        assert_eq!(
            config
                .select_route(RouteTarget::server_suffix("EXAMPLE.NET"))
                .unwrap()
                .node()
                .name(),
            "SS"
        );
    }

    #[test]
    fn redacts_url_and_embedded_server_credentials() {
        let config = ClashConfig::from_yaml(
            "proxy-groups:\n  - {name: Auto, type: url-test, url: 'https://user:pass@example.test/check?token=secret'}\nproxies:\n  - {name: Safe, type: http, server: 'https://user:pass@example.test', port: 443}\n",
        )
        .unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains("user"));
        assert!(!debug.contains("pass"));
        assert!(!debug.contains("token=secret"));
        assert_eq!(
            config.proxy_groups()[0].url(),
            Some("https://example.test/check")
        );
        assert_eq!(config.nodes()[0].server(), Some("https://example.test"));
    }

    #[test]
    fn full_clash_config_with_rules_and_dns_is_supported() {
        let yaml = r#"
allow-lan: false
dns:
  enable: true
  enhanced-mode: fake-ip
  fake-ip-range: 198.18.0.1/16
external-controller: 127.0.0.1:9090
mode: rule
proxies:
  - {name: "US V", type: vmess, server: 203.0.113.10, port: 40013, uuid: u, alterId: 0, cipher: auto, tls: true}
  - {name: "US S01 | IEPL", type: ss, server: 203.0.113.10, port: 40014, cipher: aes-256-gcm, password: "ab/cd+ef=", udp: true}
  - {name: "US Obfs", type: ss, server: 203.0.113.10, port: 40015, cipher: aes-256-gcm, password: p, plugin: obfs}
  - {name: "Node A", type: ss, server: 203.0.113.11, port: 40016, cipher: aes-256-gcm, password: p, region: 美国}
  - name: Broken
proxy-groups:
  - {name: Proxy, type: select, proxies: ["US V", "US S01 | IEPL"]}
  - name: BrokenGroup
rules:
  - GEOIP,Private,DIRECT
  - MATCH,Proxy
"#;
        let config = ClashConfig::from_yaml(yaml).unwrap();
        // 坏条目被跳过，其余保留。
        assert_eq!(config.nodes().len(), 4);
        // 优先选择可拨号的美国节点（跳过 vmess 与带 plugin 的 ss）。
        assert_eq!(config.select_us().unwrap().name(), "US S01 | IEPL");
        // region 字段里的中文同样能识别。
        assert_eq!(config.select_node("Node A").unwrap().is_us(), true);
        let obfs = config.select_node("US Obfs").unwrap();
        assert!(!obfs.is_dialable());
        // 组信息也能读到。
        assert_eq!(config.select_group("Proxy").unwrap().proxies().len(), 2);
    }

    #[test]
    fn ss_url_encodes_special_passwords() {
        let config = ClashConfig::from_yaml(
            "proxies:
  - {name: US, type: ss, server: 203.0.113.9, port: 40013, cipher: aes-256-gcm, password: \"ab/cd+ef=\"}
",
        )
        .unwrap();
        let url = config.nodes()[0].shadowsocks_url().unwrap();
        assert!(url.contains("%2F") && url.contains("%2B") && url.contains("%3D"), "{url}");
        let server = shadowsocks::config::ServerConfig::from_url(&url).unwrap();
        assert_eq!(server.password(), "ab/cd+ef=");
        assert_eq!(server.method().to_string(), "aes-256-gcm");
    }

    #[test]
    fn rejects_bad_shapes_without_echoing_input() {
        let err = ClashConfig::from_yaml("proxies: nope\npassword: super-secret\n").unwrap_err();
        assert_eq!(
            err,
            ParseError::InvalidField {
                field: "proxies",
                message: "expected an array"
            }
        );
        assert!(!err.to_string().contains("super-secret"));
    }
}
