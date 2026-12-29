//! 多协议 VPN（WireGuard / OpenVPN / IPsec-L2TP）的纯逻辑发现、解析、安全导入与渲染。
//!
//! 目录路径与配置文件格式兼容上游 Python 版 `NetworkMgr/openvpn_api.py`、
//! `NetworkMgr/wg_api.py` 与 `NetworkMgr/ipsec_api.py`。本模块零第三方依赖、不执行
//! 外部命令，导入 OpenVPN 配置时会严格剔除全部 24 条可执行脚本或任意写盘的危险指令。

use std::fs;
use std::path::{Path, PathBuf};

/// WireGuard 配置目录（FreeBSD `/usr/local/etc/wireguard`）。
pub const WG_CONFIG_DIR: &str = "/usr/local/etc/wireguard";
/// OpenVPN 配置目录（FreeBSD `/usr/local/etc/openvpn`）。
pub const OPENVPN_CONFIG_DIR: &str = "/usr/local/etc/openvpn";
/// IPsec / L2TP 配置目录。
pub const IPSEC_CONFIG_DIR: &str = "/usr/local/etc/networkmgr/ipsec";
/// OpenVPN 运行时 PID 目录。
pub const OPENVPN_PID_DIR: &str = "/var/run";
/// IPsec / L2TP 运行时目录。
pub const IPSEC_RUN_DIR: &str = "/var/run/networkmgr-ipsec";

/// 危险 OpenVPN 指令清单（完全对齐 `NetworkMgr/openvpn_api.py`）。
pub const FORBIDDEN_OPENVPN_DIRECTIVES: &[&str] = &[
    "script-security",
    "up",
    "down",
    "up-restart",
    "route-up",
    "route-pre-down",
    "ipchange",
    "client-connect",
    "client-disconnect",
    "learn-address",
    "auth-user-pass-verify",
    "tls-verify",
    "plugin",
    "management",
    "log",
    "log-append",
    "status",
    "writepid",
    "cd",
    "chroot",
    "daemon",
    "setenv",
    "setenv-safe",
    "lladdr",
];

/// 支持的 VPN 协议大类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VpnKind {
    WireGuard,
    OpenVpn,
    Ipsec,
}

impl VpnKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::WireGuard => "WireGuard",
            Self::OpenVpn => "OpenVPN",
            Self::Ipsec => "IPsec / L2TP",
        }
    }

    pub fn config_dir(self) -> &'static str {
        match self {
            Self::WireGuard => WG_CONFIG_DIR,
            Self::OpenVpn => OPENVPN_CONFIG_DIR,
            Self::Ipsec => IPSEC_CONFIG_DIR,
        }
    }
}

/// 一条已发现或已导入的 VPN 隧道摘要，供配置窗口与托盘统一展示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnProfile {
    pub id: String,
    pub name: String,
    pub kind: VpnKind,
    pub protocol: String,
    pub gateway: String,
    pub connected: bool,
    pub path: String,
    pub needs_auth: bool,
    pub summary: String,
}

/// 导入文件时的解析与净化预览结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedVpn {
    pub kind: VpnKind,
    pub profile_id: String,
    pub display_name: String,
    pub gateway: String,
    pub sanitized_content: String,
    pub stripped_directives: Vec<String>,
}

/// 将任意显示名或文件名清洗为安全的配置 ID（仅 `[A-Za-z0-9_-]`）。
pub fn sanitize_profile_id(raw: &str) -> String {
    let base = raw
        .trim()
        .strip_suffix(".ovpn")
        .or_else(|| raw.trim().strip_suffix(".conf"))
        .or_else(|| raw.trim().strip_suffix(".ipsec"))
        .or_else(|| raw.trim().strip_suffix(".sswan"))
        .unwrap_or(raw.trim());
    let mut out = String::with_capacity(base.len());
    let mut prev_sep = false;
    for ch in base.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            prev_sep = false;
        } else if !prev_sep && !out.is_empty() {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches(|c| c == '_' || c == '-');
    if trimmed.is_empty() {
        "vpn".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 根据文件名扩展名与内容特征自动识别 VPN 协议类型。
pub fn detect_vpn_kind(file_name: &str, content: &str) -> Option<VpnKind> {
    let lower_name = file_name.to_ascii_lowercase();
    let lower = content.to_ascii_lowercase();
    if lower_name.ends_with(".ovpn") {
        return Some(VpnKind::OpenVpn);
    }
    if lower_name.ends_with(".ipsec") || lower_name.ends_with(".sswan") {
        return Some(VpnKind::Ipsec);
    }
    if lower.contains("[interface]") && lower.contains("[peer]") {
        return Some(VpnKind::WireGuard);
    }
    if lower.lines().any(|line| {
        let l = line.trim();
        l.starts_with("remote ") || l.starts_with("<ca>") || l == "client"
    }) {
        return Some(VpnKind::OpenVpn);
    }
    if lower.lines().any(|line| {
        let l = line.trim();
        l.starts_with("protocol=")
            || l.starts_with("protocol =")
            || l.starts_with("conn ")
            || l.starts_with("keyexchange=")
    }) {
        return Some(VpnKind::Ipsec);
    }
    None
}

/// 净化 OpenVPN 配置：移除 NUL 字符与全部 24 条危险指令，返回 `(净文本, 被剔除指令列表)`。
pub fn sanitize_openvpn_config(content: &str) -> (String, Vec<String>) {
    let mut kept = Vec::new();
    let mut stripped = Vec::new();
    for raw in content.lines() {
        let line = raw.replace('\0', "").replace('\r', "");
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            kept.push(line);
            continue;
        }
        let directive = trimmed
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if FORBIDDEN_OPENVPN_DIRECTIVES.contains(&directive.as_str()) {
            stripped.push(directive);
            continue;
        }
        kept.push(line);
    }
    let mut out = kept.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    (out, stripped)
}

/// 解析导入文件并完成必要净化。
pub fn parse_import_preview(file_name: &str, content: &str) -> Result<ImportedVpn, String> {
    let kind = detect_vpn_kind(file_name, content)
        .ok_or_else(|| format!("Unrecognized VPN configuration format: {file_name}"))?;
    let profile_id = sanitize_profile_id(file_name);
    let (sanitized_content, stripped_directives) = match kind {
        VpnKind::OpenVpn => sanitize_openvpn_config(content),
        _ => (content.replace('\0', "").replace('\r', ""), Vec::new()),
    };
    let profile = match kind {
        VpnKind::OpenVpn => parse_openvpn_summary(&profile_id, &sanitized_content, "", false),
        VpnKind::WireGuard => parse_wg_summary(&profile_id, &sanitized_content, "", false),
        VpnKind::Ipsec => parse_ipsec_summary(&profile_id, &sanitized_content, "", false),
    };
    Ok(ImportedVpn {
        kind,
        profile_id,
        display_name: profile.name,
        gateway: profile.gateway,
        sanitized_content,
        stripped_directives,
    })
}

/// 解析 OpenVPN 配置摘要（`# Name =`、`remote`、`proto`、`auth-user-pass`）。
pub fn parse_openvpn_summary(id: &str, content: &str, path: &str, connected: bool) -> VpnProfile {
    let mut name = None;
    let mut gateway = String::new();
    let mut proto = "udp".to_string();
    let mut needs_auth = false;
    let mut in_inline = false;

    for raw in content.lines() {
        let line = raw.trim();
        if line.starts_with('<') && line.ends_with('>') {
            in_inline = !line.starts_with("</");
            continue;
        }
        if in_inline {
            continue;
        }
        if let Some(rest) = line.strip_prefix("# Name =") {
            let candidate = rest.trim();
            if !candidate.is_empty() {
                name = Some(candidate.to_string());
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("remote") if gateway.is_empty() => {
                if let Some(host) = parts.next() {
                    gateway = match parts.next() {
                        Some(port) => format!("{host}:{port}"),
                        None => host.to_string(),
                    };
                }
            }
            Some("proto") => {
                if let Some(p) = parts.next() {
                    proto = p.to_string();
                }
            }
            Some("auth-user-pass") => {
                // 若带 inline 或文件路径参数，通常无需交互输入；无参数则标记 needs_auth。
                needs_auth = parts.next().is_none();
            }
            _ => {}
        }
    }

    VpnProfile {
        id: id.to_string(),
        name: name.unwrap_or_else(|| id.to_string()),
        kind: VpnKind::OpenVpn,
        protocol: format!("OpenVPN ({proto})"),
        gateway,
        connected,
        path: path.to_string(),
        needs_auth,
        summary: if needs_auth {
            "auth required".to_string()
        } else {
            "profile".to_string()
        },
    }
}

/// 解析 WireGuard 配置摘要（复用 `wg::display_name` 并提取 `Endpoint`、`Address`、`AllowedIPs`）。
pub fn parse_wg_summary(id: &str, content: &str, path: &str, connected: bool) -> VpnProfile {
    let name = crate::wg::display_name(content, id);
    let mut gateway = String::new();
    let mut address = String::new();
    let mut allowed = String::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            match k.trim().to_ascii_lowercase().as_str() {
                "endpoint" if gateway.is_empty() => gateway = v.trim().to_string(),
                "address" if address.is_empty() => address = v.trim().to_string(),
                "allowedips" if allowed.is_empty() => allowed = v.trim().to_string(),
                _ => {}
            }
        }
    }
    let summary = if !address.is_empty() {
        address
    } else {
        allowed
    };
    VpnProfile {
        id: id.to_string(),
        name,
        kind: VpnKind::WireGuard,
        protocol: "WireGuard".to_string(),
        gateway,
        connected,
        path: path.to_string(),
        needs_auth: false,
        summary,
    }
}

/// 解析 IPsec / L2TP 配置摘要。
pub fn parse_ipsec_summary(id: &str, content: &str, path: &str, connected: bool) -> VpnProfile {
    let mut name = None;
    let mut protocol = "l2tp-ipsec".to_string();
    let mut gateway = String::new();
    let mut username = String::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let val = v.trim().trim_matches('"');
            match k.trim().to_ascii_lowercase().as_str() {
                "name" if !val.is_empty() => name = Some(val.to_string()),
                "protocol" if !val.is_empty() => protocol = val.to_string(),
                "gateway" | "server" if gateway.is_empty() => gateway = val.to_string(),
                "username" | "user" if username.is_empty() => username = val.to_string(),
                _ => {}
            }
        }
    }
    let proto_label = if protocol == "l2tp-ipsec" {
        "L2TP / IPsec".to_string()
    } else {
        format!("IPsec ({protocol})")
    };
    VpnProfile {
        id: id.to_string(),
        name: name.unwrap_or_else(|| id.to_string()),
        kind: VpnKind::Ipsec,
        protocol: proto_label,
        gateway,
        connected,
        path: path.to_string(),
        needs_auth: false,
        summary: username,
    }
}

fn clean_single_line(value: &str) -> String {
    value
        .chars()
        .filter(|c| *c != '\r' && *c != '\n' && *c != '\0')
        .collect::<String>()
        .trim()
        .to_string()
}

fn is_safe_host_or_endpoint(value: &str) -> bool {
    !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_' | '[' | ']' | '%')
        })
}

/// 生成基础 WireGuard `.conf` 配置文本。
pub fn render_basic_wg_config(
    name: &str,
    address: &str,
    private_key: &str,
    public_key: &str,
    endpoint: &str,
    allowed_ips: &str,
    dns: &str,
) -> Result<String, String> {
    let name = clean_single_line(name);
    let address = clean_single_line(address);
    let private_key = clean_single_line(private_key);
    let public_key = clean_single_line(public_key);
    let endpoint = clean_single_line(endpoint);
    let allowed_ips = clean_single_line(allowed_ips);
    let dns = clean_single_line(dns);
    if address.is_empty() {
        return Err("WireGuard Address is required.".to_string());
    }
    if endpoint.is_empty() || !is_safe_host_or_endpoint(&endpoint) {
        return Err("WireGuard Endpoint is invalid.".to_string());
    }
    let mut lines = vec!["[Interface]".to_string()];
    if !name.is_empty() {
        lines.push(format!("# Name = {name}"));
    }
    lines.push(format!("Address = {address}"));
    if !private_key.is_empty() {
        lines.push(format!("PrivateKey = {private_key}"));
    }
    if !dns.is_empty() {
        lines.push(format!("DNS = {dns}"));
    }
    lines.push(String::new());
    lines.push("[Peer]".to_string());
    if !public_key.is_empty() {
        lines.push(format!("PublicKey = {public_key}"));
    }
    lines.push(format!("Endpoint = {endpoint}"));
    lines.push(format!(
        "AllowedIPs = {}",
        if allowed_ips.is_empty() {
            "0.0.0.0/0, ::/0"
        } else {
            &allowed_ips
        }
    ));
    lines.push(String::new());
    Ok(lines.join("\n"))
}

/// 生成基础 OpenVPN `.ovpn` 配置文本。
pub fn render_basic_openvpn_config(
    name: &str,
    gateway: &str,
    port: &str,
    proto: &str,
    dev: &str,
) -> Result<String, String> {
    let name = clean_single_line(name);
    let gateway = clean_single_line(gateway);
    let port = clean_single_line(port);
    let proto = clean_single_line(proto).to_ascii_lowercase();
    let dev = clean_single_line(dev).to_ascii_lowercase();
    if !is_safe_host_or_endpoint(&gateway) {
        return Err("OpenVPN gateway is invalid.".to_string());
    }
    let port_num: u16 = port
        .parse()
        .map_err(|_| "OpenVPN port must be 1..65535.".to_string())?;
    if port_num == 0 {
        return Err("OpenVPN port must be 1..65535.".to_string());
    }
    if !matches!(
        proto.as_str(),
        "udp" | "tcp" | "udp4" | "tcp4" | "udp6" | "tcp6"
    ) {
        return Err("OpenVPN protocol must be udp or tcp.".to_string());
    }
    if !matches!(dev.as_str(), "tun" | "tap") {
        return Err("OpenVPN device must be tun or tap.".to_string());
    }
    let mut lines = Vec::new();
    if !name.is_empty() {
        lines.push(format!("# Name = {name}"));
    }
    lines.push("client".to_string());
    lines.push(format!("dev {dev}"));
    lines.push(format!("proto {proto}"));
    lines.push(format!("remote {gateway} {port_num}"));
    lines.push("resolv-retry infinite".to_string());
    lines.push("nobind".to_string());
    lines.push("persist-key".to_string());
    lines.push("persist-tun".to_string());
    lines.push("auth-user-pass".to_string());
    lines.push(String::new());
    Ok(lines.join("\n"))
}

/// 生成基础 IPsec / L2TP 配置文件文本。
pub fn render_basic_ipsec_config(
    name: &str,
    protocol: &str,
    gateway: &str,
    username: &str,
    psk: &str,
) -> Result<String, String> {
    let name = clean_single_line(name);
    let protocol = clean_single_line(protocol);
    let gateway = clean_single_line(gateway);
    let username = clean_single_line(username);
    let psk = clean_single_line(psk);
    if !matches!(
        protocol.as_str(),
        "l2tp-ipsec" | "ikev2-eap" | "ikev2-psk" | "ikev2-cert" | "ikev1-xauth"
    ) {
        return Err("Unsupported IPsec protocol.".to_string());
    }
    if !is_safe_host_or_endpoint(&gateway) {
        return Err("IPsec gateway is invalid.".to_string());
    }
    let lines = [
        format!("name = {name}"),
        format!("protocol = {protocol}"),
        format!("gateway = {gateway}"),
        format!("username = {username}"),
        format!("psk = {psk}"),
        String::new(),
    ];
    Ok(lines.join("\n"))
}

/// 安全写入 VPN 配置（禁止路径穿越与软链，目录 `0700`、文件 `0600`）。
pub fn write_vpn_file_secure(
    dir: &Path,
    file_name: &str,
    content: &str,
) -> Result<PathBuf, String> {
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains("..")
        || file_name.contains('\0')
    {
        return Err(format!("Refusing unsafe VPN filename: {file_name:?}"));
    }
    fs::create_dir_all(dir).map_err(|e| format!("create VPN dir failed: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    let path = dir.join(file_name);
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing to write to symlink: {}", path.display()));
        }
    }
    fs::write(&path, content).map_err(|e| format!("write VPN file failed: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_profile_ids_and_detects_kinds() {
        assert_eq!(sanitize_profile_id("My Corp VPN.ovpn"), "My_Corp_VPN");
        assert_eq!(sanitize_profile_id("../../../evil"), "evil");
        assert_eq!(
            detect_vpn_kind("office.ovpn", "remote vpn.example.com 1194\n"),
            Some(VpnKind::OpenVpn)
        );
        assert_eq!(
            detect_vpn_kind("wg0.conf", "[Interface]\nAddress = 10.0.0.2/32\n[Peer]\n"),
            Some(VpnKind::WireGuard)
        );
        assert_eq!(
            detect_vpn_kind("corp.ipsec", "protocol = l2tp-ipsec\ngateway = 192.0.2.1\n"),
            Some(VpnKind::Ipsec)
        );
    }

    #[test]
    fn strips_all_dangerous_openvpn_directives() {
        let raw = concat!(
            "# Name = Corp\n",
            "client\n",
            "remote vpn.example.com 1194\n",
            "script-security 2\n",
            "up /tmp/evil.sh\n",
            "plugin /tmp/evil.so\n",
            "setenv FOO bar\n",
            "proto udp\n",
            "auth-user-pass\n",
        );
        let (clean, stripped) = sanitize_openvpn_config(raw);
        assert_eq!(stripped, vec!["script-security", "up", "plugin", "setenv"]);
        assert!(!clean.contains("evil.sh"));
        let summary = parse_openvpn_summary("corp", &clean, "/x/corp.ovpn", false);
        assert_eq!(summary.name, "Corp");
        assert_eq!(summary.gateway, "vpn.example.com:1194");
        assert_eq!(summary.protocol, "OpenVPN (udp)");
        assert!(summary.needs_auth);
    }

    #[test]
    fn rejects_path_traversal_and_unsafe_vpn_inputs() {
        let tmp = std::env::temp_dir().join("nm-vpn-unit-test");
        let _ = fs::remove_dir_all(&tmp);
        assert!(write_vpn_file_secure(&tmp, "../escape.ovpn", "client\n").is_err());
        assert!(render_basic_openvpn_config("x", "vpn;id", "1194", "udp", "tun").is_err());
        assert!(render_basic_ipsec_config("x", "l2tp-ipsec", "192.0.2.1", "u", "p").is_ok());
        assert!(
            render_basic_wg_config("Home", "10.0.0.2/32", "", "", "192.0.2.1:51820", "", "")
                .is_ok()
        );
        let _ = fs::remove_dir_all(&tmp);
    }
}
