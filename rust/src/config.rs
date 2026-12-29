//! `rc.conf` / `resolv.conf` 的安全写入，以及 wpa_supplicant 网络字段构造。
//!
//! 全部是纯逻辑：只做校验与字符串构造，**不执行任何命令**。真正的 `sysrc`、
//! `wpa_cli` 调用留给上层，这样每条规则都能在 A 类环境单测。
//!
//! 对应 Python 的 `configuration.py`（`set_rc_conf` / `remove_rc_conf_var` /
//! `update_system`）、`query.py`（`resolv.conf`、`dhclient.leases` 读取）与
//! `net_api.py`（`save_psk_network` / `save_open_network` / `save_eap_network`）。

use std::fmt;
use std::fs;
use std::path::Path;

use crate::validate;
use crate::wpa::{plain_quoted, quoted};

/// `rc.conf` 中排除出 NetworkMgr 管理的接口列表变量（对齐 PR #136）。
pub const UNMANAGED_RC_VAR: &str = "networkmgr_ignore_interfaces";
/// 可选的独立忽略接口配置文件（每行一个接口名或 glob 通配符，支持 `#` 注释）。
pub const UNMANAGED_CONF_PATH: &str = "/usr/local/etc/networkmgr/unmanaged";
/// 每接口静态路由持久化目录（与 Python 版格式兼容）。
pub const INTERFACE_ROUTES_DIR: &str = "/usr/local/etc/networkmgr/routes";

/// 一条 IPv4 静态路由（`net,mask,gw`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ipv4Route {
    pub network: String,
    pub netmask: String,
    pub gateway: String,
}

/// 一条 IPv6 静态路由（`prefix,prefixlen,gw`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ipv6Route {
    pub network: String,
    pub prefixlen: String,
    pub gateway: String,
}

/// 零依赖通配匹配（对齐 Python `fnmatchcase`：`*`、`?`、`[abc]`/`[!a-z]`）。
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    fn inner(p: &[char], t: &[char]) -> bool {
        if p.is_empty() {
            return t.is_empty();
        }
        match p[0] {
            '*' => {
                let mut skip = 1;
                while skip < p.len() && p[skip] == '*' {
                    skip += 1;
                }
                for i in 0..=t.len() {
                    if inner(&p[skip..], &t[i..]) {
                        return true;
                    }
                }
                false
            }
            '?' => !t.is_empty() && inner(&p[1..], &t[1..]),
            '[' => {
                if t.is_empty() {
                    return false;
                }
                let mut idx = 1;
                let negate = idx < p.len() && (p[idx] == '!' || p[idx] == '^');
                if negate {
                    idx += 1;
                }
                let mut matched = false;
                let mut closed = false;
                let start = idx;
                while idx < p.len() {
                    if p[idx] == ']' && idx > start {
                        closed = true;
                        break;
                    }
                    if idx + 2 < p.len() && p[idx + 1] == '-' && p[idx + 2] != ']' {
                        if t[0] >= p[idx] && t[0] <= p[idx + 2] {
                            matched = true;
                        }
                        idx += 3;
                    } else {
                        if t[0] == p[idx] {
                            matched = true;
                        }
                        idx += 1;
                    }
                }
                if !closed {
                    return t[0] == '[' && inner(&p[1..], &t[1..]);
                }
                let ok = if negate { !matched } else { matched };
                ok && inner(&p[idx + 1..], &t[1..])
            }
            ch => !t.is_empty() && t[0] == ch && inner(&p[1..], &t[1..]),
        }
    }
    inner(&p, &t)
}

/// 从 `networkmgr_ignore_interfaces` 与可选文件内容解析去重后的忽略规则列表。
pub fn parse_unmanaged_patterns(rc_val: &str, file_content: Option<&str>) -> Vec<String> {
    let mut patterns = Vec::new();
    for token in rc_val.split(|c: char| c.is_whitespace() || c == ',') {
        let token = token.trim();
        if !token.is_empty() && !patterns.iter().any(|p| p == token) {
            patterns.push(token.to_string());
        }
    }
    if let Some(content) = file_content {
        for line in content.lines() {
            let entry = line.split('#').next().unwrap_or("").trim();
            if !entry.is_empty() && !patterns.iter().any(|p| p == entry) {
                patterns.push(entry.to_string());
            }
        }
    }
    patterns
}

/// 判断接口名是否命中任一忽略规则。
pub fn is_interface_unmanaged(nic: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pattern| glob_match(pattern, nic))
}

/// 更新 `networkmgr_ignore_interfaces` 变量值；为空时返回 `Ok(None)` 表示应 `sysrc -x`。
pub fn update_unmanaged_rc_value(
    existing_rc_val: &str,
    nic: &str,
    managed: bool,
) -> Result<Option<String>, String> {
    let valid_nic = validate::interface(nic)?;
    let mut entries: Vec<String> = existing_rc_val
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if managed {
        entries.retain(|entry| entry != &valid_nic);
    } else if !entries.iter().any(|entry| entry == &valid_nic) {
        entries.push(valid_nic);
    }
    if entries.is_empty() {
        Ok(None)
    } else {
        Ok(Some(entries.join(" ")))
    }
}

/// 当重新启用管理时，从 `/usr/local/etc/networkmgr/unmanaged` 中移除精确匹配行。
pub fn remove_unmanaged_file_entry(file_content: &str, nic: &str) -> Option<String> {
    let mut changed = false;
    let mut out = Vec::new();
    for line in file_content.lines() {
        let entry = line.split('#').next().unwrap_or("").trim();
        if entry == nic {
            changed = true;
            continue;
        }
        out.push(line);
    }
    if !changed {
        return None;
    }
    if out.is_empty() {
        Some(String::new())
    } else {
        let mut joined = out.join("\n");
        joined.push('\n');
        Some(joined)
    }
}

/// 解析 `<rc_nic>.routes` 文件中的 IPv4 与 IPv6 静态路由。
pub fn parse_interface_routes(text: &str) -> (Vec<Ipv4Route>, Vec<Ipv6Route>) {
    let mut r4 = Vec::new();
    let mut r6 = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let parts: Vec<&str> = val.split(',').map(str::trim).collect();
        if parts.len() < 3 {
            continue;
        }
        match key.trim() {
            "ipv4_route" => r4.push(Ipv4Route {
                network: parts[0].to_string(),
                netmask: parts[1].to_string(),
                gateway: parts[2].to_string(),
            }),
            "ipv6_route" => r6.push(Ipv6Route {
                network: parts[0].to_string(),
                prefixlen: parts[1].trim_start_matches('/').to_string(),
                gateway: parts[2].to_string(),
            }),
            _ => {}
        }
    }
    (r4, r6)
}

/// 校验并渲染 `<rc_nic>.routes` 文件内容。
pub fn render_interface_routes(
    nic: &str,
    r4: &[Ipv4Route],
    r6: &[Ipv6Route],
) -> Result<String, String> {
    let valid_nic = validate::interface(nic)?;
    let rc_nic = validate::rc_conf_interface(&valid_nic);
    let mut lines = vec![format!("# Static routes for {rc_nic}")];
    for rt in r4 {
        let net = validate::ipv4_address(&rt.network, "Static Route Network")?;
        let mask = validate::ipv4_netmask(&rt.netmask)?;
        let gw = validate::ipv4_address(&rt.gateway, "Static Route Gateway")?;
        lines.push(format!("ipv4_route = {net},{mask},{gw}"));
    }
    for rt6 in r6 {
        let raw_net = rt6.network.split('/').next().unwrap_or(&rt6.network);
        let net6 = validate::ipv6_address(raw_net, "IPv6 Static Route Prefix", false)?;
        let plen = validate::ipv6_prefixlen(rt6.prefixlen.trim_start_matches('/'))?;
        let gw6 = validate::ipv6_address(&rt6.gateway, "IPv6 Static Route Gateway", true)?;
        lines.push(format!("ipv6_route = {net6},{plen},{gw6}"));
    }
    lines.push(String::new());
    Ok(lines.join("\n"))
}

fn is_nm_route_token(token: &str, prefix: &str) -> bool {
    token
        .strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// 生成与 FreeBSD `rc.conf` 同步的静态路由 `(set_pairs, unset_vars)` 变更计划。
///
/// 仅替换当前接口的 `nm_<rc_nic>_<idx>` / `nm6_<rc_nic>_<idx>`，保留其他接口或手写路由。
pub fn plan_rc_conf_routes(
    rc_nic: &str,
    cur_static_routes: &str,
    cur_ipv6_static_routes: &str,
    r4: &[Ipv4Route],
    r6: &[Ipv6Route],
) -> Result<(Vec<(String, String)>, Vec<String>), String> {
    if !rc_conf_name_is_safe(rc_nic) {
        return Err(ConfigError::UnsafeName(rc_nic.to_string()).to_string());
    }
    let mut sets = Vec::new();
    let mut unsets = Vec::new();

    let prefix4 = format!("nm_{rc_nic}_");
    let mut kept4: Vec<String> = Vec::new();
    let cur4: Vec<&str> = cur_static_routes.split_whitespace().collect();
    for tok in &cur4 {
        if is_nm_route_token(tok, &prefix4) {
            unsets.push(format!("route_{tok}"));
        } else {
            kept4.push((*tok).to_string());
        }
    }
    for (idx, rt) in r4.iter().enumerate() {
        let net = validate::ipv4_address(&rt.network, "Static Route Network")?;
        let mask = validate::ipv4_netmask(&rt.netmask)?;
        let gw = validate::ipv4_address(&rt.gateway, "Static Route Gateway")?;
        let rname = format!("{prefix4}{idx}");
        let var = format!("route_{rname}");
        let val = format!("-net {net} {gw} {mask}");
        rc_conf_assignment(&var, &val).map_err(|e| e.to_string())?;
        sets.push((var, val));
        kept4.push(rname);
    }
    if !kept4.is_empty() {
        let val = kept4.join(" ");
        rc_conf_assignment("static_routes", &val).map_err(|e| e.to_string())?;
        sets.push(("static_routes".to_string(), val));
    } else if !cur4.is_empty() {
        unsets.push("static_routes".to_string());
    }

    let prefix6 = format!("nm6_{rc_nic}_");
    let mut kept6: Vec<String> = Vec::new();
    let cur6: Vec<&str> = cur_ipv6_static_routes.split_whitespace().collect();
    for tok in &cur6 {
        if is_nm_route_token(tok, &prefix6) {
            unsets.push(format!("ipv6_route_{tok}"));
        } else {
            kept6.push((*tok).to_string());
        }
    }
    for (idx, rt6) in r6.iter().enumerate() {
        let raw_net = rt6.network.split('/').next().unwrap_or(&rt6.network);
        let net6 = validate::ipv6_address(raw_net, "IPv6 Static Route Prefix", false)?;
        let plen = validate::ipv6_prefixlen(rt6.prefixlen.trim_start_matches('/'))?;
        let gw6 = validate::ipv6_address(&rt6.gateway, "IPv6 Static Route Gateway", true)?;
        let rname6 = format!("{prefix6}{idx}");
        let var6 = format!("ipv6_route_{rname6}");
        let val6 = format!("{net6}/{plen} {gw6}");
        rc_conf_assignment(&var6, &val6).map_err(|e| e.to_string())?;
        sets.push((var6, val6));
        kept6.push(rname6);
    }
    if !kept6.is_empty() {
        let val6 = kept6.join(" ");
        rc_conf_assignment("ipv6_static_routes", &val6).map_err(|e| e.to_string())?;
        sets.push(("ipv6_static_routes".to_string(), val6));
    } else if !cur6.is_empty() {
        unsets.push("ipv6_static_routes".to_string());
    }

    Ok((sets, unsets))
}

/// 安全写入 `<dir>/<rc_nic>.routes`（拒绝软链，目录 `0700`、文件 `0600`）。
pub fn write_interface_routes_file(
    nic: &str,
    r4: &[Ipv4Route],
    r6: &[Ipv6Route],
    dir: &Path,
) -> Result<(), String> {
    let valid_nic = validate::interface(nic)?;
    let rc_nic = validate::rc_conf_interface(&valid_nic);
    let content = render_interface_routes(&valid_nic, r4, r6)?;
    fs::create_dir_all(dir).map_err(|e| format!("create routes dir failed: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    let path = dir.join(format!("{rc_nic}.routes"));
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing to write to symlink: {}", path.display()));
        }
    }
    fs::write(&path, content).map_err(|e| format!("write routes file failed: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// `rc.conf` 变量名允许的字符，等价 Python 的 `RC_CONF_NAME_REGEX`。
///
/// 接口名必须先经 `validate::rc_conf_interface` 把 `.`/`-`/`/`/`+` 换成 `_`，
/// 所以这里不需要放宽。
pub fn rc_conf_name_is_safe(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `rc.conf` 值允许的字符，等价 Python 的 `RC_CONF_SAFE_REGEX`。
///
/// 引号、`$`、反引号、反斜杠、换行都被拒绝：`rc.conf` 开机时由 root 的 shell
/// 执行，而 `sysrc` 只给值套双引号、不做转义。空格是允许的（`inet 10.0.0.2
/// netmask 255.255.255.0`）。
pub fn rc_conf_value_is_safe(value: &str) -> bool {
    value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '%' | '/' | ' ' | '-'))
}

/// 写配置时的拒绝原因。对应 Python 抛出的 `ValueError`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// 变量名不符合 `[A-Za-z_][A-Za-z0-9_]*`。
    UnsafeName(String),
    /// 值里含有 `rc.conf` 不安全字符。
    UnsafeValue { name: String, value: String },
    /// PSK/WEP 写入器不覆盖的安全类型（企业级与开放网络各有自己的写入器）。
    UnsupportedSecurity(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsafeName(name) => {
                write!(f, "Refusing to use {name:?} as an rc.conf variable.")
            }
            Self::UnsafeValue { name, value } => {
                write!(f, "Refusing to write {name:?}={value:?} to rc.conf.")
            }
            Self::UnsupportedSecurity(security) => {
                write!(f, "{security} is not a PSK or WEP network")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// 校验并拼出 `name=value`，等价 `set_rc_conf` 里那两行 fullmatch 之后的结果。
pub fn rc_conf_assignment(name: &str, value: &str) -> Result<String, ConfigError> {
    if !rc_conf_name_is_safe(name) {
        return Err(ConfigError::UnsafeName(name.to_string()));
    }
    if !rc_conf_value_is_safe(value) {
        return Err(ConfigError::UnsafeValue {
            name: name.to_string(),
            value: value.to_string(),
        });
    }
    Ok(format!("{name}={value}"))
}

/// `sysrc name=value` 的完整参数列表。
///
/// 用参数列表而不是拼 shell 字符串，只防住了命令拼接；写入值本身会不会变成
/// shell 代码，仍然由上一步的 `rc_conf_value_is_safe` 负责。
pub fn sysrc_set_args(name: &str, value: &str) -> Result<Vec<String>, ConfigError> {
    Ok(vec!["sysrc".to_string(), rc_conf_assignment(name, value)?])
}

/// `sysrc -x name` 的完整参数列表。
pub fn sysrc_unset_args(name: &str) -> Result<Vec<String>, ConfigError> {
    if !rc_conf_name_is_safe(name) {
        return Err(ConfigError::UnsafeName(name.to_string()));
    }
    Ok(vec![
        "sysrc".to_string(),
        "-x".to_string(),
        name.to_string(),
    ])
}

/// 接口的地址获取方式，对应配置窗口的两个标签页。
pub enum AddressMethod<'a> {
    /// `DHCP`；无线接口写 `WPA DHCP`。
    Dhcp,
    /// 静态地址；无线接口写 `WPA inet ... netmask ...`。
    Static { inet: &'a str, netmask: &'a str },
}

/// 生成 `ifconfig_<nic>` 的值，等价 `update_system` 里的分支。
pub fn ifconfig_value(nic: &str, method: AddressMethod<'_>) -> String {
    let wireless = nic.contains("wlan");
    match method {
        AddressMethod::Dhcp => {
            if wireless {
                "WPA DHCP".to_string()
            } else {
                "DHCP".to_string()
            }
        }
        AddressMethod::Static { inet, netmask } => {
            if wireless {
                format!("WPA inet {inet} netmask {netmask}")
            } else {
                format!("inet {inet} netmask {netmask}")
            }
        }
    }
}

/// 生成静态配置时整份改写的 `/etc/resolv.conf`。
///
/// Python 版无条件写 `nameserver {dns1}`（调用前已校验非空），这里对空串做了
/// 过滤，避免写出 `nameserver ` 这种半行。`search` 为空时整行省略。
pub fn render_resolv_conf(search: Option<&str>, nameservers: &[&str]) -> String {
    let mut out = String::from("# Generated by NetworkMgr\n");
    if let Some(search) = search.filter(|value| !value.is_empty()) {
        out.push_str(&format!("search {search}\n"));
    }
    for dns in nameservers.iter().filter(|dns| !dns.is_empty()) {
        out.push_str(&format!("nameserver {dns}\n"));
    }
    out
}

/// 读出全部 `nameserver`，IPv4 与 IPv6 都在内，由调用方按需过滤。
pub fn parse_nameservers(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.trim_start().strip_prefix("nameserver "))
        .map(|rest| rest.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect()
}

/// 读搜索域：`search` 优先，没有时看 `domain`，等价 `query.py` 的两段正则。
pub fn parse_search_domain(text: &str) -> Option<String> {
    for key in ["search ", "domain "] {
        for line in text.lines() {
            if let Some(rest) = line.trim_start().strip_prefix(key) {
                let value = rest.trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// 追加一个 IPv6 nameserver，已存在时原样返回，等价 `add_ipv6_dns`。
pub fn append_nameserver(existing: &str, dns: &str) -> String {
    if existing.contains(&format!("nameserver {dns}")) {
        existing.to_string()
    } else {
        format!("{existing}nameserver {dns}\n")
    }
}

/// 从 `dhclient.leases.<nic>` 取当前网关。
///
/// dhclient 是追加写，所以最后一条 `option routers` 才是当前租约，等价
/// `query.py` 里 `routers[-1]`。
pub fn dhclient_lease_gateway(text: &str) -> Option<String> {
    let mut gateway = None;
    for line in text.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("option routers ") {
            let value = rest
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(';');
            if !value.is_empty() {
                gateway = Some(value.to_string());
            }
        }
    }
    gateway
}

/// WEP 密钥：10/26/32 个十六进制字符按 hex 传，其余按 ASCII 加引号。
///
/// wpa_supplicant 对裸值按 hex 解读、对引号值按 ASCII 解读，两种都要求
/// 5/13/16 字节，所以只有这三种长度可能本意是 hex。
pub fn wep_key_value(key: &str) -> String {
    let hex_length = matches!(key.len(), 10 | 26 | 32);
    if hex_length && key.chars().all(|c| c.is_ascii_hexdigit()) {
        key.to_string()
    } else {
        quoted(key)
    }
}

/// 一条 `set_network` 的字段：名字是固定字面量，值已按 daemon 要求加引号。
pub type NetworkField = (&'static str, String);

/// wpa_supplicant 全局控制接口，与安装模板使用同一路径。
pub const WPA_CTRL_LINE: &str = "ctrl_interface=/var/run/wpa_supplicant";
/// 控制 socket 的属组。
///
/// 没有这一行时 socket 归 `root:wheel` 且权限 660，只有 root 能连 `wpa_cli`，
/// 托盘就**必须**以 root 运行。用 `wheel` 而不是 `operator`：桌面用户的 wheel
/// 成员资格是安装前提，`operator` 则不一定。
pub const WPA_CTRL_GROUP_LINE: &str = "ctrl_interface_group=wheel";

/// 内容里是否已有有效的 `ctrl_interface`（忽略注释行）。
///
/// `ctrl_interface_group` 是另一个 key，不提供控制 socket，所以必须精确匹配。
pub fn has_ctrl_interface(text: &str) -> bool {
    text.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.starts_with('#')
            && trimmed
                .split_once('=')
                .is_some_and(|(key, _)| key.trim() == "ctrl_interface")
    })
}

/// 内容里是否已有有效的 `ctrl_interface_group`（忽略注释行）。
pub fn has_ctrl_interface_group(text: &str) -> bool {
    text.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.starts_with('#')
            && trimmed
                .split_once('=')
                .is_some_and(|(key, _)| key.trim() == "ctrl_interface_group")
    })
}

/// 缺哪行补哪行，返回补好文件头的新内容；两行都在则返回 `None`。
///
/// 老机器上的 `/etc/wpa_supplicant.conf` 往往只有 `network={...}`。
/// 只补 `ctrl_interface` 是不够的：socket 属组仍是 root、权限 660，
/// 普通用户照样连不上 `wpa_cli`，托盘就只能靠 root 跑。
pub fn ensure_ctrl_interface(text: &str) -> Option<String> {
    let mut header = String::new();
    if !has_ctrl_interface(text) {
        header.push_str(WPA_CTRL_LINE);
        header.push('\n');
    }
    if !has_ctrl_interface_group(text) {
        header.push_str(WPA_CTRL_GROUP_LINE);
        header.push('\n');
    }
    if header.is_empty() {
        None
    } else {
        Some(format!("{header}{text}"))
    }
}

/// 给指定文件补 `ctrl_interface`，已有则不改。
///
/// 写前备份到 `<path>.bak-networkmgr`，写后把权限压回 0600。返回给用户看的
/// 说明；调用方负责提示「重启 wpa_supplicant 才会生效」。
pub fn fix_ctrl_interface_file(path: &str) -> Result<String, String> {
    let current = std::fs::read_to_string(path).map_err(|error| format!("read {path}: {error}"))?;
    let Some(updated) = ensure_ctrl_interface(&current) else {
        return Ok(format!("{path} already has ctrl_interface"));
    };
    let backup = format!("{path}.bak-networkmgr");
    std::fs::copy(path, &backup).map_err(|error| format!("backup {backup}: {error}"))?;
    std::fs::write(path, updated).map_err(|error| format!("write {path}: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(format!(
        "fixed {path}; backup at {backup}; restart wpa_supplicant"
    ))
}

/// PSK / WEP 网络的字段，顺序与 `save_psk_network` 完全一致。
///
/// `WPA2-PSK` 与 `WPA3-SAE` 都写成 `RSN`：WPA2/WPA3 过渡 AP 会同时广播
/// SAE 与 PSK，用口令即可加入。
pub fn psk_network_fields(
    ssid: &str,
    security: &str,
    pwd: &str,
) -> Result<Vec<NetworkField>, ConfigError> {
    let fields = match security {
        "WPA2-PSK" | "WPA3-SAE" => vec![
            ("ssid", quoted(ssid)),
            ("key_mgmt", "WPA-PSK".to_string()),
            ("proto", "RSN".to_string()),
            ("psk", plain_quoted(pwd)),
        ],
        "WPA-PSK" => vec![
            ("ssid", quoted(ssid)),
            ("key_mgmt", "WPA-PSK".to_string()),
            ("proto", "WPA".to_string()),
            ("psk", plain_quoted(pwd)),
        ],
        "WEP" => vec![
            ("ssid", quoted(ssid)),
            ("key_mgmt", "NONE".to_string()),
            ("wep_tx_keyidx", "0".to_string()),
            ("wep_key0", wep_key_value(pwd)),
        ],
        other => return Err(ConfigError::UnsupportedSecurity(other.to_string())),
    };
    Ok(fields)
}

/// 开放网络的字段，等价 `save_open_network`。
pub fn open_network_fields(ssid: &str) -> Vec<NetworkField> {
    vec![("ssid", quoted(ssid)), ("key_mgmt", "NONE".to_string())]
}

/// 企业级（802.1X）对话框收集到的凭据。
///
/// `eap_method` 与 `phase2` 用 `Option` 是为了保留 Python 的两种缺省语义：
/// 缺 key 时分别取 `PEAP` / `MSCHAPV2`，而显式空串表示「不写这个字段」。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EapConfig {
    pub eap_method: Option<String>,
    pub identity: String,
    pub password: String,
    pub phase2: Option<String>,
    pub anonymous_identity: String,
    pub ca_cert: String,
    pub client_cert: String,
    pub private_key: String,
    pub private_key_passwd: String,
    pub domain_suffix_match: String,
}

/// 内层认证方式：PEAP 用 `auth=`，TTLS 的 EAP 内层方法必须走 `autheap=`。
///
/// `eap_ttls.c` 只接受 MSCHAPV2 / MSCHAP / PAP / CHAP 跟在 `auth=` 后面，
/// 其余一律拒绝启动。
pub fn phase2_value(eap_method: &str, phase2: &str) -> String {
    if eap_method == "TTLS" && !matches!(phase2, "MSCHAPV2" | "MSCHAP" | "PAP" | "CHAP") {
        format!("autheap={phase2}")
    } else {
        format!("auth={phase2}")
    }
}

/// 企业级网络的字段，顺序与 `save_eap_network` 一致。
pub fn eap_network_fields(ssid: &str, config: &EapConfig) -> Vec<NetworkField> {
    let eap_method = config.eap_method.as_deref().unwrap_or("PEAP");
    let mut fields = vec![
        ("ssid", quoted(ssid)),
        ("key_mgmt", "WPA-EAP".to_string()),
        ("eap", eap_method.to_string()),
        ("identity", quoted(&config.identity)),
    ];

    if !config.anonymous_identity.is_empty() {
        fields.push(("anonymous_identity", quoted(&config.anonymous_identity)));
    }

    if eap_method == "TLS" {
        // TLS 用客户端证书认证，没有 password 与 phase2。
        for (name, value) in [
            ("client_cert", &config.client_cert),
            ("private_key", &config.private_key),
            ("private_key_passwd", &config.private_key_passwd),
        ] {
            if !value.is_empty() {
                fields.push((name, quoted(value)));
            }
        }
    } else {
        fields.push(("password", quoted(&config.password)));
        let phase2 = config.phase2.as_deref().unwrap_or("MSCHAPV2");
        if !phase2.is_empty() {
            fields.push(("phase2", quoted(&phase2_value(eap_method, phase2))));
        }
    }

    for (name, value) in [
        ("ca_cert", &config.ca_cert),
        ("domain_suffix_match", &config.domain_suffix_match),
    ] {
        if !value.is_empty() {
            fields.push((name, quoted(value)));
        }
    }

    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_interface_and_group_are_added_when_missing() {
        let missing = "network={\n}\n";
        let fixed = ensure_ctrl_interface(missing).expect("should add both lines");
        assert_eq!(
            fixed,
            format!("{WPA_CTRL_LINE}\n{WPA_CTRL_GROUP_LINE}\n{missing}")
        );
        assert!(ensure_ctrl_interface(&fixed).is_none());

        // 只有 ctrl_interface 时补 group：否则 socket 仍归 root，普通用户连不上。
        let only_ctrl = format!("{WPA_CTRL_LINE}\nnetwork={{\n}}\n");
        let fixed = ensure_ctrl_interface(&only_ctrl).expect("should add group");
        assert!(fixed.starts_with(WPA_CTRL_GROUP_LINE));
        assert!(ensure_ctrl_interface(&fixed).is_none());

        // 只有 group 时补 ctrl_interface。
        let only_group = "ctrl_interface_group=operator\nnetwork={\n}\n";
        let fixed = ensure_ctrl_interface(only_group).expect("should add ctrl_interface");
        assert!(fixed.starts_with(WPA_CTRL_LINE));

        // 注释掉的行不算已有配置。
        let commented = "# ctrl_interface=/old\nnetwork={\n}\n";
        assert!(ensure_ctrl_interface(commented).is_some());
    }

    #[test]
    fn ctrl_interface_group_line_uses_wheel() {
        assert_eq!(WPA_CTRL_GROUP_LINE, "ctrl_interface_group=wheel");
    }

    #[test]
    fn fix_ctrl_interface_file_backs_up_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("nm-ctrl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wpa_supplicant.conf");
        std::fs::write(&path, "network={\n}\n").unwrap();
        let message = fix_ctrl_interface_file(path.to_str().unwrap()).unwrap();
        assert!(message.contains("fixed"));
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(updated.starts_with(WPA_CTRL_LINE));
        assert!(dir.join("wpa_supplicant.conf.bak-networkmgr").exists());
        let again = fix_ctrl_interface_file(path.to_str().unwrap()).unwrap();
        assert!(again.contains("already has"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rc_conf_names_follow_the_python_regex() {
        for good in ["ifconfig_em0", "defaultrouter", "_x", "A1"] {
            assert!(rc_conf_name_is_safe(good), "{good} should be accepted");
        }
        for bad in [
            "",
            "0abc",
            "ifconfig_em0_10-x",
            "ifconfig em0",
            "ifconfig_em0\n",
        ] {
            assert!(!rc_conf_name_is_safe(bad), "{bad:?} should be refused");
        }
    }

    #[test]
    fn rc_conf_values_reject_shell_metacharacters() {
        for good in [
            "DHCP",
            "WPA DHCP",
            "inet 10.0.0.2 netmask 255.255.255.0",
            "inet6 accept_rtadv",
            "fe80::1%em0",
            "",
        ] {
            assert!(rc_conf_value_is_safe(good), "{good:?} should be accepted");
        }
        for bad in [
            "WPA DHCP\"",
            "DHCP; reboot",
            "WPA $(reboot)",
            "WPA `reboot`",
            "DHCP\\",
            "DHCP\nreboot",
        ] {
            assert!(!rc_conf_value_is_safe(bad), "{bad:?} should be refused");
        }
    }

    #[test]
    fn assignment_and_sysrc_arguments() {
        assert_eq!(
            rc_conf_assignment("ifconfig_em0", "DHCP").unwrap(),
            "ifconfig_em0=DHCP"
        );
        assert_eq!(
            sysrc_set_args("ifconfig_em0", "inet 10.0.0.2 netmask 255.255.255.0").unwrap(),
            vec![
                "sysrc".to_string(),
                "ifconfig_em0=inet 10.0.0.2 netmask 255.255.255.0".to_string()
            ]
        );
        assert_eq!(
            sysrc_unset_args("defaultrouter").unwrap(),
            vec![
                "sysrc".to_string(),
                "-x".to_string(),
                "defaultrouter".to_string()
            ]
        );
        assert_eq!(
            rc_conf_assignment("ifconfig_em0", "DHCP; reboot"),
            Err(ConfigError::UnsafeValue {
                name: "ifconfig_em0".to_string(),
                value: "DHCP; reboot".to_string()
            })
        );
        assert_eq!(
            rc_conf_assignment("0bad", "DHCP"),
            Err(ConfigError::UnsafeName("0bad".to_string()))
        );
    }

    #[test]
    fn ifconfig_values_match_the_python_branches() {
        assert_eq!(ifconfig_value("em0", AddressMethod::Dhcp), "DHCP");
        assert_eq!(ifconfig_value("wlan0", AddressMethod::Dhcp), "WPA DHCP");
        assert_eq!(
            ifconfig_value(
                "em0",
                AddressMethod::Static {
                    inet: "10.0.0.2",
                    netmask: "255.255.255.0"
                }
            ),
            "inet 10.0.0.2 netmask 255.255.255.0"
        );
        assert_eq!(
            ifconfig_value(
                "wlan0",
                AddressMethod::Static {
                    inet: "10.0.0.2",
                    netmask: "255.255.255.0"
                }
            ),
            "WPA inet 10.0.0.2 netmask 255.255.255.0"
        );
    }

    #[test]
    fn resolv_conf_rendering_and_parsing() {
        let rendered = render_resolv_conf(Some("example.org"), &["10.0.0.1", "10.0.0.2"]);
        assert_eq!(
            rendered,
            "# Generated by NetworkMgr\nsearch example.org\nnameserver 10.0.0.1\nnameserver 10.0.0.2\n"
        );
        assert_eq!(
            render_resolv_conf(None, &["10.0.0.1"]),
            "# Generated by NetworkMgr\nnameserver 10.0.0.1\n"
        );
        assert_eq!(parse_nameservers(&rendered), ["10.0.0.1", "10.0.0.2"]);
        assert_eq!(
            parse_search_domain(&rendered).as_deref(),
            Some("example.org")
        );
        assert_eq!(
            parse_search_domain("domain lan.example\n"),
            Some("lan.example".to_string())
        );
        assert_eq!(parse_search_domain("nameserver 10.0.0.1\n"), None);
    }

    #[test]
    fn ipv6_nameserver_is_appended_once() {
        let existing = "nameserver 10.0.0.1\n";
        let once = append_nameserver(existing, "2001:db8::1");
        assert_eq!(once, "nameserver 10.0.0.1\nnameserver 2001:db8::1\n");
        assert_eq!(append_nameserver(&once, "2001:db8::1"), once);
    }

    #[test]
    fn dhclient_leases_use_the_last_router() {
        let lease = concat!(
            "lease {\n",
            "  option routers 192.0.2.1;\n",
            "}\n",
            "lease {\n",
            "  option routers 192.0.2.254;\n",
            "}\n"
        );
        assert_eq!(
            dhclient_lease_gateway(lease),
            Some("192.0.2.254".to_string())
        );
        assert_eq!(dhclient_lease_gateway("lease {\n}\n"), None);
    }

    #[test]
    fn wep_keys_are_hex_only_at_hex_lengths() {
        assert_eq!(wep_key_value("0123456789"), "0123456789");
        assert_eq!(
            wep_key_value("0123456789abcdef0123456789"),
            "0123456789abcdef0123456789"
        );
        // 10 位但不是十六进制 → 按 ASCII 加引号
        assert_eq!(wep_key_value("012345678z"), r#"P"012345678z""#);
        // 5 字节 ASCII 密钥
        assert_eq!(wep_key_value("abcde"), r#"P"abcde""#);
    }

    #[test]
    fn psk_and_wep_field_order_matches_python() {
        let wpa2 = psk_network_fields("ExampleNet", "WPA2-PSK", "secret123").unwrap();
        assert_eq!(wpa2[0], ("ssid", r#"P"ExampleNet""#.to_string()));
        assert_eq!(wpa2[1], ("key_mgmt", "WPA-PSK".to_string()));
        assert_eq!(wpa2[2], ("proto", "RSN".to_string()));
        assert_eq!(wpa2[3], ("psk", "\"secret123\"".to_string()));

        let wpa3 = psk_network_fields("Net", "WPA3-SAE", "secret123").unwrap();
        assert_eq!(wpa3[2], ("proto", "RSN".to_string()));

        let wpa1 = psk_network_fields("Net", "WPA-PSK", "secret123").unwrap();
        assert_eq!(wpa1[2], ("proto", "WPA".to_string()));

        let wep = psk_network_fields("Net", "WEP", "0123456789").unwrap();
        assert_eq!(wep[1], ("key_mgmt", "NONE".to_string()));
        assert_eq!(wep[2], ("wep_tx_keyidx", "0".to_string()));
        assert_eq!(wep[3], ("wep_key0", "0123456789".to_string()));

        assert_eq!(
            psk_network_fields("Net", "WPA2-EAP", "x"),
            Err(ConfigError::UnsupportedSecurity("WPA2-EAP".to_string()))
        );
        assert_eq!(
            psk_network_fields("Net", "OPEN", "x"),
            Err(ConfigError::UnsupportedSecurity("OPEN".to_string()))
        );
    }

    #[test]
    fn open_network_has_only_ssid_and_key_mgmt() {
        let fields = open_network_fields("Guest");
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0], ("ssid", r#"P"Guest""#.to_string()));
        assert_eq!(fields[1], ("key_mgmt", "NONE".to_string()));
    }

    #[test]
    fn phase2_switches_to_autheap_for_ttls_eap_methods() {
        assert_eq!(phase2_value("PEAP", "MSCHAPV2"), "auth=MSCHAPV2");
        assert_eq!(phase2_value("TTLS", "MSCHAPV2"), "auth=MSCHAPV2");
        assert_eq!(phase2_value("TTLS", "PAP"), "auth=PAP");
        assert_eq!(phase2_value("TTLS", "GTC"), "autheap=GTC");
        assert_eq!(phase2_value("TTLS", "TLS"), "autheap=TLS");
        assert_eq!(phase2_value("PEAP", "GTC"), "auth=GTC");
    }

    #[test]
    fn eap_defaults_and_tls_branch() {
        let config = EapConfig {
            identity: "user@example.org".to_string(),
            password: "secret".to_string(),
            ..Default::default()
        };
        let fields = eap_network_fields("Corp", &config);
        assert_eq!(fields[1], ("key_mgmt", "WPA-EAP".to_string()));
        assert_eq!(fields[2], ("eap", "PEAP".to_string()));
        assert_eq!(fields[4], ("password", r#"P"secret""#.to_string()));
        assert_eq!(fields[5], ("phase2", r#"P"auth=MSCHAPV2""#.to_string()));
        assert_eq!(fields.len(), 6);

        let tls = EapConfig {
            eap_method: Some("TLS".to_string()),
            identity: "user".to_string(),
            client_cert: "/etc/ssl/client.pem".to_string(),
            private_key: "/etc/ssl/client.key".to_string(),
            ..Default::default()
        };
        let fields = eap_network_fields("Corp", &tls);
        let names: Vec<&str> = fields.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "ssid",
                "key_mgmt",
                "eap",
                "identity",
                "client_cert",
                "private_key"
            ]
        );
        assert!(!names.contains(&"password"));
        assert!(!names.contains(&"phase2"));
    }

    #[test]
    fn empty_phase2_is_omitted_like_python() {
        let config = EapConfig {
            identity: "user".to_string(),
            phase2: Some(String::new()),
            ..Default::default()
        };
        let names: Vec<&str> = eap_network_fields("Corp", &config)
            .iter()
            .map(|(name, _)| *name)
            .collect();
        assert!(!names.contains(&"phase2"));
        assert!(names.contains(&"password"));
    }

    #[test]
    fn unmanaged_patterns_match_and_update_safely() {
        let patterns =
            parse_unmanaged_patterns("em1, wg*", Some("# comment\ntap0 # inline\nem1\n\n"));
        assert_eq!(patterns, vec!["em1", "wg*", "tap0"]);
        assert!(is_interface_unmanaged("em1", &patterns));
        assert!(is_interface_unmanaged("wg0", &patterns));
        assert!(is_interface_unmanaged("tap0", &patterns));
        assert!(!is_interface_unmanaged("em0", &patterns));

        assert_eq!(
            update_unmanaged_rc_value("em1", "em2", false).unwrap(),
            Some("em1 em2".to_string())
        );
        assert_eq!(update_unmanaged_rc_value("em1", "em1", true).unwrap(), None);
        assert!(update_unmanaged_rc_value("em1", "em0;reboot", false).is_err());
        assert_eq!(
            remove_unmanaged_file_entry("# keep\nem1\nem2\n", "em1"),
            Some("# keep\nem2\n".to_string())
        );
    }

    #[test]
    fn static_routes_roundtrip_and_plan_preserves_other_interfaces() {
        let r4 = vec![Ipv4Route {
            network: "10.8.0.0".to_string(),
            netmask: "24".to_string(),
            gateway: "192.168.1.1".to_string(),
        }];
        let r6 = vec![Ipv6Route {
            network: "fd00:10::".to_string(),
            prefixlen: "64".to_string(),
            gateway: "fd00::1".to_string(),
        }];
        let rendered = render_interface_routes("em0.10", &r4, &r6).unwrap();
        let (parsed4, parsed6) = parse_interface_routes(&rendered);
        assert_eq!(parsed4[0].netmask, "255.255.255.0");
        assert_eq!(parsed6[0].prefixlen, "64");

        let (sets, unsets) =
            plan_rc_conf_routes("em0_10", "custom nm_em0_10_0", "nm6_em0_10_0", &r4, &[]).unwrap();
        assert!(unsets.contains(&"route_nm_em0_10_0".to_string()));
        assert!(unsets.contains(&"ipv6_route_nm6_em0_10_0".to_string()));
        assert!(unsets.contains(&"ipv6_static_routes".to_string()));
        assert!(sets.contains(&(
            "route_nm_em0_10_0".to_string(),
            "-net 10.8.0.0 192.168.1.1 255.255.255.0".to_string(),
        )));
        assert!(sets.contains(&(
            "static_routes".to_string(),
            "custom nm_em0_10_0".to_string(),
        )));
    }
}
