//! `ifconfig` / `netstat` 输出的解析。
//!
//! 这些函数只读文本、不执行任何命令，因此可以直接用 FreeBSD 实机录制的样本
//! 在 Linux 宿主上做契约测试。对应 Python 版 `net_api.py` 的 `nics_list` /
//! `default_card`，以及 `src/auto-switch.py` 里的默认路由判断。

/// 从 `ifconfig -a` 输出中提取接口名。
///
/// 接口段落的首行顶格且形如 `vtnet0: flags=...`，其余行都以空白开头。
pub fn interface_names(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|line| {
            let first = line.chars().next()?;
            if first.is_whitespace() {
                return None;
            }
            line.split_once(':').map(|(name, _)| name)
        })
        .collect()
}

/// 解析 `ifconfig -l ether` 的空白分隔接口名列表。
pub fn ether_interfaces(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

/// 判断指定接口在其 `ifconfig -a` 段落里是否为 `status: active`。
pub fn interface_is_active(text: &str, interface: &str) -> bool {
    let mut in_section = false;
    for line in text.lines() {
        let top_level = line
            .chars()
            .next()
            .is_some_and(|first| !first.is_whitespace());
        if top_level {
            in_section = line
                .split_once(':')
                .is_some_and(|(name, _)| name == interface);
            continue;
        }
        if in_section && line.trim() == "status: active" {
            return true;
        }
    }
    false
}

/// 从 `netstat -rn` 中取 IPv4 默认路由所在接口。
///
/// 形如 `default  192.168.122.1  UGS  vtnet0`，最后一列即 Netif。
pub fn default_route_interface(text: &str) -> Option<&str> {
    text.lines()
        .find(|line| line.starts_with("default "))
        .and_then(|line| line.split_whitespace().last())
}

/// 从 `ifconfig wlan0` 输出取当前关联的 SSID。
///
/// 形如 `ssid ExampleNet channel 11 (2462 MHz ...) bssid ...`；只取 ssid 后的
/// 第一个词。含空格的 SSID 在 ifconfig 里的表现形式需用 mock 另行覆盖。
pub fn wireless_ssid(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("ssid "))
        .and_then(|rest| rest.split_whitespace().next())
}

/// 从 `ifconfig wlan0` 输出取 BSSID。
pub fn wireless_bssid(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|line| line.split_once("bssid "))
        .and_then(|(_, rest)| rest.split_whitespace().next())
}

/// 判断是否已关联（`status: associated`）。
pub fn wireless_is_associated(text: &str) -> bool {
    text.lines().any(|line| line.trim() == "status: associated")
}

/// 取无线克隆接口的父物理接口，例如 `parent interface: iwn0` → `iwn0`。
pub fn wireless_parent_interface(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("parent interface: "))
        .map(str::trim)
}

/// 一块网卡的实时详情快照，供总览页与配置详情页直接展示和预填表单。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InterfaceDetails {
    pub name: String,
    pub is_wireless: bool,
    pub state: &'static str,
    pub ipv4: Option<String>,
    pub netmask: Option<String>,
    pub ipv6: Vec<String>,
    pub mac: Option<String>,
    pub media: Option<String>,
    pub gateway4: Option<String>,
    pub gateway6: Option<String>,
    pub method4: &'static str,
    pub method6: &'static str,
}

/// 从 `netstat -rn` 中提取指定接口的 IPv4 / IPv6 默认网关下一跳。
///
/// IPv4 行形如 `default  192.168.122.1  UGS  vtnet0`，
/// IPv6 行形如 `default  fe80::1%vtnet0  UG  vtnet0`。
pub fn parse_default_gateways(netstat_text: &str, nic: &str) -> (Option<String>, Option<String>) {
    let mut gw4 = None;
    let mut gw6 = None;
    for line in netstat_text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 || cols[0] != "default" {
            continue;
        }
        let Some(iface) = cols.last() else {
            continue;
        };
        if *iface != nic {
            continue;
        }
        let gw = cols[1];
        if gw.contains(':') {
            if gw6.is_none() {
                gw6 = Some(gw.to_string());
            }
        } else if gw.contains('.') && gw4.is_none() {
            gw4 = Some(gw.to_string());
        }
    }
    (gw4, gw6)
}

/// 综合 `ifconfig <nic>`、`netstat -rn` 与 `rc.conf` 值解析实时接口详情。
pub fn parse_interface_details(
    nic: &str,
    ifconfig_text: &str,
    netstat_text: &str,
    rc_v4: &str,
    rc_v6: &str,
) -> InterfaceDetails {
    let is_wireless = nic.contains("wlan");
    let state = if is_wireless {
        crate::state::wireless_state(ifconfig_text, None, None).connection
    } else {
        crate::state::wired_state(ifconfig_text)
    };
    let mut ipv4 = None;
    let mut netmask = None;
    let mut ipv6 = Vec::new();
    let mut mac = None;
    let mut media = None;

    for raw in ifconfig_text.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("inet ") {
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            if ipv4.is_none() {
                if let Some(ip) = tokens.first() {
                    ipv4 = Some((*ip).to_string());
                }
                if let Some(pos) = tokens.iter().position(|t| *t == "netmask") {
                    if let Some(raw_mask) = tokens.get(pos + 1) {
                        let converted = if let Some(hex) = raw_mask.strip_prefix("0x") {
                            u32::from_str_radix(hex, 16)
                                .ok()
                                .map(|val| std::net::Ipv4Addr::from(val).to_string())
                        } else {
                            Some((*raw_mask).to_string())
                        };
                        netmask = converted;
                    }
                }
            }
        } else if let Some(rest) = line.strip_prefix("inet6 ") {
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            if let Some(addr) = tokens.first() {
                let mut formatted = (*addr).to_string();
                if let Some(pos) = tokens.iter().position(|t| *t == "prefixlen") {
                    if let Some(plen) = tokens.get(pos + 1) {
                        formatted = format!("{addr}/{plen}");
                    }
                }
                ipv6.push(formatted);
            }
        } else if let Some(rest) = line.strip_prefix("ether ") {
            if mac.is_none() {
                mac = rest.split_whitespace().next().map(str::to_string);
            }
        } else if let Some(rest) = line.strip_prefix("media: ") {
            if media.is_none() {
                media = Some(rest.trim().to_string());
            }
        }
    }

    // 非 link-local 地址排在前面，便于界面优先显示全局单播地址。
    ipv6.sort_by_key(|addr| addr.starts_with("fe80:"));
    let (gateway4, gateway6) = parse_default_gateways(netstat_text, nic);
    let method4 = if rc_v4.contains("inet ") {
        "Manual"
    } else {
        "DHCP"
    };
    let method6 = if rc_v6.contains("inet6 ") && !rc_v6.contains("accept_rtadv") {
        "Manual"
    } else {
        "SLAAC"
    };

    InterfaceDetails {
        name: nic.to_string(),
        is_wireless,
        state,
        ipv4,
        netmask,
        ipv6,
        mac,
        media,
        gateway4,
        gateway6,
        method4,
        method6,
    }
}

/// 配置窗口里可以配置的接口。
///
/// `ifconfig -l` 会列出 `lo0`、`bridge0`、`wg0` 这类伪接口，选它们写
/// `rc.conf` 没有意义；无线克隆接口 `wlan0` 必须保留，所以不能直接复用
/// devd 的 `is_not_nic`（它会排除 wlan）。
pub fn is_configurable_interface(name: &str) -> bool {
    const PSEUDO: &[&str] = &[
        "lo", "enc", "bridge", "wg", "tun", "tap", "ppp", "faith", "gif", "stf", "ipfw", "pflog",
        "pfsync", "usbus",
    ];
    if name.starts_with("vm-") {
        return false;
    }
    !PSEUDO.iter().any(|prefix| {
        name.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_digit()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // 样本录制自 FreeBSD 15.1-RELEASE-p6（libvirt 域 freebsd15），只读采集。
    const IFCONFIG: &str = include_str!("../tests/fixtures/ifconfig-a.txt");
    const ETHER: &str = include_str!("../tests/fixtures/ifconfig-l-ether.txt");
    const NETSTAT: &str = include_str!("../tests/fixtures/netstat-rn.txt");
    const SYSRC: &str = include_str!("../tests/fixtures/sysrc-network.txt");
    // 样本来自实体机 X200-BSD（FreeBSD 15.1-RELEASE-p6），值已脱敏。
    const WLAN: &str = include_str!("../tests/fixtures/ifconfig-wlan0.txt");
    const SYSRC_WIRELESS: &str = include_str!("../tests/fixtures/sysrc-wireless.txt");

    #[test]
    fn parses_real_freebsd_15_interfaces() {
        assert_eq!(interface_names(IFCONFIG), vec!["vtnet0", "lo0"]);
        assert_eq!(ether_interfaces(ETHER), vec!["vtnet0"]);
    }

    #[test]
    fn configurable_interfaces_skip_pseudo_devices() {
        for name in [
            "lo0",
            "bridge0",
            "wg0",
            "tun1",
            "vm-bhyve0",
            "enc0",
            "usbus0",
        ] {
            assert!(!is_configurable_interface(name), "{name} should be hidden");
        }
        for name in ["em0", "vtnet0", "wlan0", "iwn0", "em0.10"] {
            assert!(is_configurable_interface(name), "{name} should be listed");
        }
    }

    #[test]
    fn reads_link_status_and_default_route() {
        assert!(interface_is_active(IFCONFIG, "vtnet0"));
        assert!(!interface_is_active(IFCONFIG, "lo0"));
        assert_eq!(default_route_interface(NETSTAT), Some("vtnet0"));
    }

    #[test]
    fn sysrc_sample_uses_ifconfig_default() {
        assert!(SYSRC.contains("ifconfig_DEFAULT: DHCP"));
        assert!(SYSRC.contains("hostname: freebsd"));
    }

    #[test]
    fn parses_real_associated_wireless_interface() {
        assert_eq!(wireless_ssid(WLAN), Some("ExampleNet"));
        assert_eq!(wireless_bssid(WLAN), Some("00:11:22:33:44:55"));
        assert!(wireless_is_associated(WLAN));
        assert_eq!(wireless_parent_interface(WLAN), Some("iwn0"));
    }

    #[test]
    fn real_rc_conf_uses_wpa_with_static_address() {
        assert!(SYSRC_WIRELESS.contains("ifconfig_wlan0: WPA inet 192.0.2.77"));
        assert!(SYSRC_WIRELESS.contains("wlans_iwn0: wlan0"));
        assert!(SYSRC_WIRELESS.contains("create_args_wlan0"));
    }

    #[test]
    fn parses_interface_details_and_default_gateways() {
        let ifconfig_sample = concat!(
            "em0: flags=8863<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST> metric 0 mtu 1500\n",
            "\tether 52:54:00:aa:bb:cc\n",
            "\tinet6 fe80::1%em0 prefixlen 64 scopeid 0x1\n",
            "\tinet6 2001:db8::10 prefixlen 64 autoconf\n",
            "\tinet 192.168.122.170 netmask 0xffffff00 broadcast 192.168.122.255\n",
            "\tmedia: Ethernet autoselect (1000baseT <full-duplex>)\n",
            "\tstatus: active\n",
        );
        let netstat_sample = concat!(
            "Internet:\n",
            "default            192.168.122.1      UGS         em0\n",
            "Internet6:\n",
            "default            fe80::1%em0        UG          em0\n",
        );
        let details = parse_interface_details(
            "em0",
            ifconfig_sample,
            netstat_sample,
            "inet 192.168.122.170 netmask 255.255.255.0",
            "inet6 accept_rtadv",
        );
        assert_eq!(details.state, "Connected");
        assert_eq!(details.ipv4.as_deref(), Some("192.168.122.170"));
        assert_eq!(details.netmask.as_deref(), Some("255.255.255.0"));
        assert_eq!(details.mac.as_deref(), Some("52:54:00:aa:bb:cc"));
        assert_eq!(
            details.media.as_deref(),
            Some("Ethernet autoselect (1000baseT <full-duplex>)")
        );
        assert_eq!(details.gateway4.as_deref(), Some("192.168.122.1"));
        assert_eq!(details.gateway6.as_deref(), Some("fe80::1%em0"));
        assert_eq!(details.ipv6[0], "2001:db8::10/64");
        assert_eq!(details.method4, "Manual");
        assert_eq!(details.method6, "SLAAC");
    }
}
