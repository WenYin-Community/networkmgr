//! 高信息密度 `networkmgr_configuration` 配置面板（`eframe`/`egui`）。
//!
//! 设计要点：
//! - 左侧 220px 设备导航栏（总览 / 有线 / 无线 / VPN 实时状态点、方式徽章与 IP 副行）；
//! - 右侧顶部紧凑动作栏 + 100% 全宽自适应卡片工作区，彻底消除旧版孤岛卡片与右半边留白；
//! - 明暗两套高对比 COSMIC 配色，显式绘制输入框底色与边框；
//! - 默认 dry-run 校验与命令预览，`--apply` 才写盘（静态 IPv4 无网关时保留现有 `defaultrouter`）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, CornerRadius, Margin, RichText, Stroke};
use networkmgr_core::config::{self, Ipv4Route, Ipv6Route};
use networkmgr_core::ifconfig::{self, InterfaceDetails};
use networkmgr_core::sys::{RealRunner, Sys};
use networkmgr_core::vpn::{self, ImportedVpn, VpnKind, VpnProfile};
use networkmgr_core::{i18n, tr, validate};

// ---------------------------------------------------------------- 主题

struct Theme {
    is_dark: bool,
    window: Color32,
    sidebar: Color32,
    card: Color32,
    card_alt: Color32,
    card_hover: Color32,
    input_bg: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    accent_text: Color32,
    secondary: Color32,
    secondary_text: Color32,
    positive: Color32,
    positive_bg: Color32,
    warn: Color32,
    warn_bg: Color32,
    destructive: Color32,
    destructive_bg: Color32,
    border: Color32,
}

impl Theme {
    fn light() -> Self {
        Self {
            is_dark: false,
            window: Color32::from_rgb(237, 240, 245),
            sidebar: Color32::from_rgb(247, 248, 250),
            card: Color32::from_rgb(255, 255, 255),
            card_alt: Color32::from_rgb(245, 247, 250),
            card_hover: Color32::from_rgb(234, 238, 244),
            input_bg: Color32::from_rgb(242, 245, 249),
            text: Color32::from_rgb(23, 28, 36),
            muted: Color32::from_rgb(98, 109, 125),
            accent: Color32::from_rgb(0, 108, 160),
            accent_text: Color32::from_rgb(255, 255, 255),
            secondary: Color32::from_rgb(225, 230, 238),
            secondary_text: Color32::from_rgb(33, 40, 50),
            positive: Color32::from_rgb(34, 130, 74),
            positive_bg: Color32::from_rgb(222, 245, 230),
            warn: Color32::from_rgb(168, 108, 14),
            warn_bg: Color32::from_rgb(253, 241, 214),
            destructive: Color32::from_rgb(190, 42, 48),
            destructive_bg: Color32::from_rgb(253, 226, 226),
            border: Color32::from_rgb(207, 214, 225),
        }
    }

    fn dark() -> Self {
        Self {
            is_dark: true,
            window: Color32::from_rgb(22, 24, 28),
            sidebar: Color32::from_rgb(29, 32, 38),
            card: Color32::from_rgb(35, 39, 47),
            card_alt: Color32::from_rgb(29, 33, 40),
            card_hover: Color32::from_rgb(47, 53, 64),
            input_bg: Color32::from_rgb(21, 24, 29),
            text: Color32::from_rgb(233, 237, 242),
            muted: Color32::from_rgb(148, 158, 173),
            accent: Color32::from_rgb(79, 209, 197),
            accent_text: Color32::from_rgb(16, 22, 24),
            secondary: Color32::from_rgb(56, 63, 75),
            secondary_text: Color32::from_rgb(230, 234, 240),
            positive: Color32::from_rgb(72, 187, 120),
            positive_bg: Color32::from_rgb(26, 56, 40),
            warn: Color32::from_rgb(236, 201, 75),
            warn_bg: Color32::from_rgb(64, 52, 22),
            destructive: Color32::from_rgb(245, 101, 101),
            destructive_bg: Color32::from_rgb(66, 30, 32),
            border: Color32::from_rgb(56, 63, 75),
        }
    }

    fn for_mode(dark: bool) -> Self {
        if dark {
            Self::dark()
        } else {
            Self::light()
        }
    }
}

fn apply_visuals(ctx: &egui::Context, theme: &Theme) {
    let mut visuals = if theme.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = theme.window;
    visuals.window_fill = theme.card;
    visuals.extreme_bg_color = theme.input_bg;
    visuals.override_text_color = Some(theme.text);
    visuals.selection.bg_fill = theme.accent;
    visuals.selection.stroke = Stroke::new(1.0, theme.accent_text);
    visuals.widgets.noninteractive.bg_fill = theme.card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, theme.border);
    visuals.widgets.inactive.bg_fill = theme.secondary;
    visuals.widgets.inactive.weak_bg_fill = theme.secondary;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, theme.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, theme.secondary_text);
    visuals.widgets.hovered.weak_bg_fill = theme.card_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, theme.accent);
    visuals.widgets.active.weak_bg_fill = theme.accent;
    let egui_theme = if theme.is_dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    let mut style = (*ctx.style_of(egui_theme)).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(6.0, 5.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    style.spacing.interact_size.y = 24.0;
    ctx.set_style_of(egui_theme, style);
    ctx.set_theme(egui_theme);
}

// ---------------------------------------------------------------- 基础 UI 组件

/// 全宽紧凑卡片：强制占满右侧主区可用宽度，避免孤岛与大面积留白。
fn full_card<R>(
    ui: &mut egui::Ui,
    theme: &Theme,
    stroke_color: Option<Color32>,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::Frame::NONE
        .fill(theme.card)
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0, stroke_color.unwrap_or(theme.border)))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui)
        })
        .inner
}

/// 等高 KPI 摘要卡片：统一最小高度保证 4 列底边严格齐平。
fn kpi_card<R>(
    ui: &mut egui::Ui,
    theme: &Theme,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    full_card(ui, theme, None, |ui| {
        ui.set_min_height(66.0);
        add_contents(ui)
    })
}

/// 将 `netstat -rn` 输出精简为高密度路由快照：剔除 loopback 与无有效路由的空协议段。
fn format_route_snapshot(netstat: &str) -> String {
    let mut sections: Vec<String> = Vec::new();
    let mut current_title: Option<String> = None;
    let mut current_header: Option<String> = None;
    let mut current_rows: Vec<String> = Vec::new();

    let flush = |sections: &mut Vec<String>,
                 title: &mut Option<String>,
                 header: &mut Option<String>,
                 rows: &mut Vec<String>| {
        if !rows.is_empty() {
            let mut block = Vec::new();
            if let Some(t) = title.take() {
                block.push(t);
            }
            if let Some(h) = header.take() {
                block.push(h);
            }
            block.extend(rows.drain(..));
            sections.push(block.join("\n"));
        } else {
            title.take();
            header.take();
            rows.clear();
        }
    };

    for raw in netstat.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "Internet:" || trimmed == "Internet6:" {
            flush(
                &mut sections,
                &mut current_title,
                &mut current_header,
                &mut current_rows,
            );
            current_title = Some(raw.to_string());
            continue;
        }
        if trimmed.starts_with("Destination") {
            current_header = Some(raw.to_string());
            continue;
        }
        if current_rows.len() >= 5 {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let dest = cols[0];
        let flags = cols[2];
        let netif = cols[3];
        if netif == "lo0"
            || dest.starts_with("127.")
            || dest == "::1"
            || dest.starts_with("ff0")
            || dest.starts_with("fe80::1%lo0")
        {
            continue;
        }
        let is_meaningful =
            dest == "default" || flags.contains("UG") || flags.contains("UGS") || flags == "U";
        if is_meaningful {
            current_rows.push(raw.to_string());
        }
    }
    flush(
        &mut sections,
        &mut current_title,
        &mut current_header,
        &mut current_rows,
    );
    sections.join("\n\n")
}

fn section_title(ui: &mut egui::Ui, theme: &Theme, text: &str) {
    ui.label(RichText::new(text).size(13.0).strong().color(theme.text));
}

fn badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::NONE
        .fill(bg)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.5).strong().color(fg));
        });
}

fn status_colors(theme: &Theme, state: &str, unmanaged: bool) -> (Color32, Color32) {
    if unmanaged {
        return (theme.warn, theme.warn_bg);
    }
    match state {
        "Connected" => (theme.positive, theme.positive_bg),
        "Connecting" => (theme.warn, theme.warn_bg),
        "Disabled" | "Unplug" => (theme.muted, theme.card_alt),
        _ => (theme.destructive, theme.destructive_bg),
    }
}

fn status_label(state: &str, unmanaged: bool) -> &'static str {
    if unmanaged {
        return tr!("Unmanaged");
    }
    match state {
        "Connected" => tr!("Connected"),
        "Connecting" => tr!("Connecting"),
        "Disabled" => tr!("Disabled"),
        "Unplug" => tr!("Unplug"),
        _ => tr!("Disconnected"),
    }
}

fn primary_btn(ui: &mut egui::Ui, theme: &Theme, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.0).color(theme.accent_text))
            .fill(theme.accent)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(6))
            .min_size(egui::vec2(64.0, 26.0)),
    )
}

fn secondary_btn(ui: &mut egui::Ui, theme: &Theme, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.0).color(theme.secondary_text))
            .fill(theme.secondary)
            .stroke(Stroke::new(1.0, theme.border))
            .corner_radius(CornerRadius::same(6))
            .min_size(egui::vec2(56.0, 26.0)),
    )
}

fn table_btn(ui: &mut egui::Ui, theme: &Theme, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(11.0).color(theme.secondary_text))
            .fill(theme.secondary)
            .stroke(Stroke::new(1.0, theme.border))
            .corner_radius(CornerRadius::same(5))
            .min_size(egui::vec2(42.0, 22.0)),
    )
}

fn danger_btn(ui: &mut egui::Ui, theme: &Theme, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(11.5).color(theme.destructive))
            .fill(theme.destructive_bg)
            .stroke(Stroke::new(1.0, theme.destructive))
            .corner_radius(CornerRadius::same(5))
            .min_size(egui::vec2(48.0, 22.0)),
    )
}

fn pill(ui: &mut egui::Ui, theme: &Theme, text: &str, selected: bool) -> egui::Response {
    let (fill, color, stroke) = if selected {
        (theme.accent, theme.accent_text, Stroke::NONE)
    } else {
        (theme.card_alt, theme.muted, Stroke::new(1.0, theme.border))
    };
    ui.add(
        egui::Button::new(RichText::new(text).size(11.5).color(color))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(5))
            .min_size(egui::vec2(56.0, 24.0)),
    )
}

fn compact_input(ui: &mut egui::Ui, text: &mut String, hint: &str, password: bool) {
    ui.add_sized(
        [ui.available_width().max(80.0), 24.0],
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .password(password)
            .font(egui::TextStyle::Monospace),
    );
}

// ---------------------------------------------------------------- 状态定义

#[derive(PartialEq, Eq, Clone)]
enum Nav {
    Overview,
    Interface(String),
    Vpn,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Method4 {
    Dhcp,
    Manual,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Method6 {
    Slaac,
    Manual,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum WifiSecurity {
    Psk,
    Eap,
    Open,
}

#[derive(Clone, Copy)]
enum CertTarget {
    Ca,
    Client,
    Key,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum VpnPanel {
    None,
    Import,
    Create,
}

struct NicForm {
    method4: Method4,
    ip: String,
    netmask: String,
    gateway: String,
    dns1: String,
    dns2: String,
    search: String,
    method6: Method6,
    ip6: String,
    prefix6: String,
    gateway6: String,
    routes4: Vec<Ipv4Route>,
    routes6: Vec<Ipv6Route>,
    new_r4_net: String,
    new_r4_mask: String,
    new_r4_gw: String,
    new_r6_net: String,
    new_r6_plen: String,
    new_r6_gw: String,
}

impl Default for NicForm {
    fn default() -> Self {
        Self {
            method4: Method4::Dhcp,
            ip: String::new(),
            netmask: "255.255.255.0".to_string(),
            gateway: String::new(),
            dns1: String::new(),
            dns2: String::new(),
            search: String::new(),
            method6: Method6::Slaac,
            ip6: String::new(),
            prefix6: "64".to_string(),
            gateway6: String::new(),
            routes4: Vec::new(),
            routes6: Vec::new(),
            new_r4_net: String::new(),
            new_r4_mask: "255.255.255.0".to_string(),
            new_r4_gw: String::new(),
            new_r6_net: String::new(),
            new_r6_plen: "64".to_string(),
            new_r6_gw: String::new(),
        }
    }
}

struct ConfigWindow {
    started: Instant,
    limit: Option<Duration>,
    dark: bool,
    apply_for_real: bool,
    nav: Nav,
    runner: RealRunner,

    // 实时系统快照
    interfaces: Vec<InterfaceDetails>,
    unmanaged_patterns: Vec<String>,
    default_card: Option<String>,
    default_gw4: Option<String>,
    resolv_dns: Vec<String>,
    resolv_search: Option<String>,
    route_table_preview: String,
    vpn_profiles: Vec<VpnProfile>,
    vpn_installed: (bool, bool, bool), // (wg, openvpn, ipsec)

    // 按接口缓存编辑状态与 Wi-Fi 状态
    forms: BTreeMap<String, NicForm>,
    wifi_ssid: String,
    wifi_security: WifiSecurity,
    wifi_password: String,
    eap_method: String,
    eap_identity: String,
    eap_password: String,
    eap_phase2: String,
    eap_ca: String,
    eap_client_cert: String,
    eap_private_key: String,
    eap_key_password: String,
    wifi_status: String,
    wpa_ready: Option<bool>,
    saved_wifi: Vec<(String, &'static str, bool)>,
    saved_wifi_offline: bool,
    picker_target: Option<CertTarget>,
    picker_dir: Option<PathBuf>,
    picker_entries: Vec<(String, bool)>,

    // 校验与预览
    errors: Vec<String>,
    preview: String,
    commands: Vec<(String, String)>,
    resolv_preview: Option<String>,
    status: String,

    // VPN 中心交互状态
    vpn_panel: VpnPanel,
    vpn_status: String,
    import_dir: PathBuf,
    import_entries: Vec<(String, bool)>,
    import_preview: Option<ImportedVpn>,
    import_error: String,
    new_vpn_kind: VpnKind,
    new_vpn_name: String,
    new_vpn_gateway: String,
    new_vpn_port: String,
    new_vpn_proto: String,
    new_vpn_address: String,
    new_vpn_privkey: String,
    new_vpn_pubkey: String,
    new_vpn_user: String,
    new_vpn_psk: String,
}

impl Default for ConfigWindow {
    fn default() -> Self {
        let mut form = NicForm::default();
        form.ip = "192.0.2.10".to_string();
        let mut forms = BTreeMap::new();
        forms.insert("em0".to_string(), form);

        Self {
            started: Instant::now(),
            limit: None,
            dark: true,
            apply_for_real: false,
            nav: Nav::Overview,
            runner: RealRunner::new(),
            interfaces: vec![InterfaceDetails {
                name: "em0".to_string(),
                is_wireless: false,
                state: "Connected",
                ipv4: Some("192.0.2.10".to_string()),
                netmask: Some("255.255.255.0".to_string()),
                ipv6: vec!["fe80::1%em0/64".to_string()],
                mac: Some("52:54:00:aa:bb:cc".to_string()),
                media: Some("Ethernet autoselect (1000baseT)".to_string()),
                gateway4: Some("192.0.2.1".to_string()),
                gateway6: None,
                method4: "DHCP",
                method6: "SLAAC",
            }],
            unmanaged_patterns: Vec::new(),
            default_card: Some("em0".to_string()),
            default_gw4: Some("192.0.2.1".to_string()),
            resolv_dns: Vec::new(),
            resolv_search: None,
            route_table_preview: String::new(),
            vpn_profiles: Vec::new(),
            vpn_installed: (false, false, false),
            forms,
            wifi_ssid: String::new(),
            wifi_security: WifiSecurity::Psk,
            wifi_password: String::new(),
            eap_method: "PEAP".to_string(),
            eap_identity: String::new(),
            eap_password: String::new(),
            eap_phase2: "MSCHAPV2".to_string(),
            eap_ca: String::new(),
            eap_client_cert: String::new(),
            eap_private_key: String::new(),
            eap_key_password: String::new(),
            wifi_status: String::new(),
            wpa_ready: None,
            saved_wifi: Vec::new(),
            saved_wifi_offline: false,
            picker_target: None,
            picker_dir: None,
            picker_entries: Vec::new(),
            errors: Vec::new(),
            preview: String::new(),
            commands: Vec::new(),
            resolv_preview: None,
            status: String::new(),
            vpn_panel: VpnPanel::None,
            vpn_status: String::new(),
            import_dir: std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
            import_entries: Vec::new(),
            import_preview: None,
            import_error: String::new(),
            new_vpn_kind: VpnKind::WireGuard,
            new_vpn_name: String::new(),
            new_vpn_gateway: String::new(),
            new_vpn_port: "1194".to_string(),
            new_vpn_proto: "udp".to_string(),
            new_vpn_address: "10.66.0.2/32".to_string(),
            new_vpn_privkey: String::new(),
            new_vpn_pubkey: String::new(),
            new_vpn_user: String::new(),
            new_vpn_psk: String::new(),
        }
    }
}

impl ConfigWindow {
    /// 从真实系统采集接口、网关、DNS、静态路由、已忽略规则与多协议 VPN 快照。
    fn refresh_system(&mut self) {
        let sys = Sys::new(&self.runner);
        self.unmanaged_patterns = sys.unmanaged_patterns();
        let netstat = sys.netstat_rn();
        self.default_card = ifconfig::default_route_interface(&netstat).map(str::to_string);
        self.default_gw4 = self
            .default_card
            .as_deref()
            .and_then(|nic| ifconfig::parse_default_gateways(&netstat, nic).0);
        self.route_table_preview = format_route_snapshot(&netstat);

        if let Ok(resolv) = std::fs::read_to_string("/etc/resolv.conf") {
            self.resolv_dns = config::parse_nameservers(&resolv);
            self.resolv_search = config::parse_search_domain(&resolv);
        } else {
            self.resolv_dns.clear();
            self.resolv_search = None;
        }

        let discovered: Vec<String> = sys
            .ifconfig_list()
            .split_whitespace()
            .map(str::to_string)
            .filter(|name| ifconfig::is_configurable_interface(name))
            .collect();
        if !discovered.is_empty() {
            let mut details = Vec::new();
            for nic in &discovered {
                details.push(sys.interface_details(nic));
            }
            drop(sys);
            for det in &details {
                self.load_form_from_details(det);
            }
            self.interfaces = details;
        }
        let sys = Sys::new(&self.runner);

        self.vpn_installed = sys.vpn_backends_installed();
        self.vpn_profiles = sys.all_vpn_profiles();

        if let Nav::Interface(ref nic) = self.nav.clone() {
            if nic.contains("wlan") {
                self.refresh_wifi_state(nic);
            }
        }
    }

    fn load_form_from_details(&mut self, det: &InterfaceDetails) {
        let rc_nic = validate::rc_conf_interface(&det.name);
        let route_path = Path::new(config::INTERFACE_ROUTES_DIR).join(format!("{rc_nic}.routes"));
        let (r4, r6) = std::fs::read_to_string(route_path)
            .map(|text| config::parse_interface_routes(&text))
            .unwrap_or_default();

        let entry = self.forms.entry(det.name.clone()).or_default();
        entry.method4 = if det.method4 == "Manual" {
            Method4::Manual
        } else {
            Method4::Dhcp
        };
        entry.ip = det.ipv4.clone().unwrap_or_default();
        entry.netmask = det
            .netmask
            .clone()
            .unwrap_or_else(|| "255.255.255.0".to_string());
        entry.gateway = det.gateway4.clone().unwrap_or_default();
        entry.dns1 = self.resolv_dns.first().cloned().unwrap_or_default();
        entry.dns2 = self.resolv_dns.get(1).cloned().unwrap_or_default();
        entry.search = self.resolv_search.clone().unwrap_or_default();
        entry.method6 = if det.method6 == "Manual" {
            Method6::Manual
        } else {
            Method6::Slaac
        };
        if let Some(first6) = det.ipv6.first() {
            let (addr, plen) = first6.split_once('/').unwrap_or((first6, "64"));
            if !addr.starts_with("fe80:") {
                entry.ip6 = addr.to_string();
                entry.prefix6 = plen.to_string();
            }
        }
        entry.gateway6 = det.gateway6.clone().unwrap_or_default();
        entry.routes4 = r4;
        entry.routes6 = r6;
    }

    fn refresh_wifi_state(&mut self, nic: &str) {
        let sys = Sys::new(&self.runner);
        self.wpa_ready = Some(!sys.wpa_status(nic).is_empty());
        let (list, offline) = sys.saved_wifi_networks(nic);
        self.saved_wifi = list;
        self.saved_wifi_offline = offline;
    }

    fn switch_nav(&mut self, target: Nav) {
        if self.nav == target {
            return;
        }
        self.errors.clear();
        self.preview.clear();
        self.status.clear();
        self.nav = target.clone();
        if let Nav::Interface(nic) = target {
            if nic.contains("wlan") {
                self.refresh_wifi_state(&nic);
            }
        }
    }

    fn is_unmanaged(&self, nic: &str) -> bool {
        config::is_interface_unmanaged(nic, &self.unmanaged_patterns)
    }

    /// 校验当前接口表单并生成（或在 `--apply` 时写入）`rc.conf`、`resolv.conf` 与静态路由。
    fn apply_nic(&mut self, nic: &str) {
        self.errors.clear();
        self.commands.clear();
        self.resolv_preview = None;
        self.preview.clear();
        self.status.clear();

        let rc_nic = match validate::interface(nic) {
            Ok(_) => validate::rc_conf_interface(nic),
            Err(error) => {
                self.errors.push(error);
                return;
            }
        };

        let Some(form) = self.forms.get(nic) else {
            return;
        };
        let method4 = form.method4;
        let ip_raw = form.ip.clone();
        let mask_raw = form.netmask.clone();
        let gw_raw = form.gateway.clone();
        let dns1_raw = form.dns1.clone();
        let dns2_raw = form.dns2.clone();
        let search_raw = form.search.clone();
        let method6 = form.method6;
        let ip6_raw = form.ip6.clone();
        let prefix6_raw = form.prefix6.clone();
        let gw6_raw = form.gateway6.clone();
        let routes4 = form.routes4.clone();
        let routes6 = form.routes6.clone();

        match method4 {
            Method4::Dhcp => {
                let value = config::ifconfig_value(nic, config::AddressMethod::Dhcp);
                self.commands.push((format!("ifconfig_{rc_nic}"), value));
            }
            Method4::Manual => {
                let ip = self.check(validate::ipv4_address(&ip_raw, "IP"));
                let netmask = self.check(validate::ipv4_netmask(&mask_raw));
                if let (Some(ip), Some(netmask)) = (ip, netmask) {
                    let value = config::ifconfig_value(
                        nic,
                        config::AddressMethod::Static {
                            inet: &ip,
                            netmask: &netmask,
                        },
                    );
                    self.commands.push((format!("ifconfig_{rc_nic}"), value));
                }
                // 对齐上游 PR #136：静态 IP 未填写网关时保留现有 defaultrouter，绝不清除。
                if !gw_raw.trim().is_empty() {
                    if let Some(gateway) = self.check(validate::ipv4_address(&gw_raw, "Gateway")) {
                        self.commands.push(("defaultrouter".to_string(), gateway));
                    }
                }
                let dns1 = if dns1_raw.trim().is_empty() {
                    None
                } else {
                    self.check(validate::ipv4_address(&dns1_raw, "DNS Server 1"))
                };
                let dns2 = if dns2_raw.trim().is_empty() {
                    None
                } else {
                    self.check(validate::ipv4_address(&dns2_raw, "DNS Server 2"))
                };
                let search = if search_raw.trim().is_empty() {
                    Some(String::new())
                } else {
                    self.check(validate::search_domains(&search_raw))
                };
                if let (Some(dns1), Some(search)) = (dns1, search) {
                    let mut nameservers = vec![dns1];
                    if let Some(dns2) = dns2 {
                        nameservers.push(dns2);
                    }
                    let refs: Vec<&str> = nameservers.iter().map(String::as_str).collect();
                    let search_opt = if search.is_empty() {
                        None
                    } else {
                        Some(search.as_str())
                    };
                    self.resolv_preview = Some(config::render_resolv_conf(search_opt, &refs));
                }
            }
        }

        match method6 {
            Method6::Slaac => {
                self.commands.push((
                    format!("ifconfig_{rc_nic}_ipv6"),
                    "inet6 accept_rtadv".to_string(),
                ));
                self.commands
                    .push(("rtsold_enable".to_string(), "YES".to_string()));
            }
            Method6::Manual => {
                let ip6 = self.check(validate::ipv6_address(&ip6_raw, "IPv6 Address", false));
                let prefix = self.check(validate::ipv6_prefixlen(&prefix6_raw));
                let gw6 = if gw6_raw.trim().is_empty() {
                    None
                } else {
                    self.check(validate::ipv6_address(&gw6_raw, "IPv6 Gateway", true))
                };
                if let (Some(ip6), Some(prefix)) = (ip6, prefix) {
                    self.commands.push((
                        format!("ifconfig_{rc_nic}_ipv6"),
                        format!("inet6 {ip6} prefixlen {prefix}"),
                    ));
                    self.commands
                        .push(("rtsold_enable".to_string(), "NO".to_string()));
                }
                if let Some(gw6) = gw6 {
                    self.commands.push(("ipv6_defaultrouter".to_string(), gw6));
                }
            }
        }

        // 校验静态路由计划
        let route_plan = if !routes4.is_empty() || !routes6.is_empty() {
            match config::plan_rc_conf_routes(&rc_nic, "", "", &routes4, &routes6) {
                Ok((sets, _)) => Some(sets),
                Err(error) => {
                    self.errors.push(error);
                    None
                }
            }
        } else {
            None
        };

        if !self.errors.is_empty() {
            return;
        }

        let mut lines: Vec<String> = self
            .commands
            .iter()
            .map(|(k, v)| format!("sysrc {k}={v}"))
            .collect();
        if let Some(ref sets) = route_plan {
            for (k, v) in sets {
                lines.push(format!("sysrc {k}={v}"));
            }
        }
        if let Some(ref content) = self.resolv_preview {
            lines.push("--- /etc/resolv.conf ---".to_string());
            lines.push(content.trim_end().to_string());
        }
        self.preview = lines.join("\n");

        if !self.apply_for_real {
            self.status = tr!("Dry run (pass --apply to write).").to_string();
            return;
        }

        let sys = Sys::new(&self.runner);
        for (name, value) in &self.commands {
            if let Err(error) = sys.sysrc_set(name, value) {
                self.status = format!("FAILED: {name}: {error}");
                return;
            }
        }
        if let Some(ref content) = self.resolv_preview {
            if let Err(error) = std::fs::write("/etc/resolv.conf", content) {
                self.status = format!("FAILED: /etc/resolv.conf: {error}");
                return;
            }
        }
        if !routes4.is_empty() || !routes6.is_empty() {
            if let Err(error) = sys.apply_interface_routes_rc(nic, &routes4, &routes6) {
                self.status = format!("FAILED: routes: {error}");
                return;
            }
        }
        self.status = tr!("Applied successfully.").to_string();
        self.refresh_system();
    }

    fn toggle_managed(&mut self, nic: &str) {
        let now_unmanaged = self.is_unmanaged(nic);
        let new_managed = now_unmanaged;
        if !self.apply_for_real {
            let sys = Sys::new(&self.runner);
            let existing = sys.sysrc_get(config::UNMANAGED_RC_VAR);
            match config::update_unmanaged_rc_value(&existing, nic, new_managed) {
                Ok(Some(v)) => {
                    self.preview = format!("sysrc {}={v}", config::UNMANAGED_RC_VAR);
                }
                Ok(None) => {
                    self.preview = format!("sysrc -x {}", config::UNMANAGED_RC_VAR);
                }
                Err(e) => {
                    self.errors.push(e);
                    return;
                }
            }
            self.status = tr!("Dry run (pass --apply to write).").to_string();
            return;
        }
        let sys = Sys::new(&self.runner);
        match sys.set_interface_managed(nic, new_managed) {
            Ok(()) => {
                self.status = if new_managed {
                    format!("{}: {}", nic, tr!("Managed"))
                } else {
                    format!("{}: {}", nic, tr!("Unmanaged"))
                };
                self.refresh_system();
            }
            Err(e) => self.status = format!("FAILED: {e}"),
        }
    }

    fn toggle_interface_power(&mut self, nic: &str, currently_disabled: bool) {
        if !self.apply_for_real {
            self.preview = if currently_disabled {
                format!("service netif start {nic}")
            } else {
                format!("ifconfig {nic} down")
            };
            self.status = tr!("Dry run (pass --apply to write).").to_string();
            return;
        }
        let sys = Sys::new(&self.runner);
        let res = if currently_disabled {
            sys.interface_enable(nic)
        } else {
            sys.interface_disable(nic)
        };
        match res {
            Ok(()) => {
                self.status = if currently_disabled {
                    format!("{nic}: {}", tr!("Enabled"))
                } else {
                    format!("{nic}: {}", tr!("Disabled"))
                };
                self.refresh_system();
            }
            Err(e) => self.status = format!("FAILED: {e}"),
        }
    }

    fn check(&mut self, result: Result<String, String>) -> Option<String> {
        match result {
            Ok(v) => Some(v),
            Err(e) => {
                self.errors.push(e);
                None
            }
        }
    }

    fn connect_wifi(&mut self, nic: &str) {
        if self.wifi_ssid.trim().is_empty() {
            self.wifi_status = format!("FAILED: {}", tr!("SSID is required."));
            return;
        }
        if !self.apply_for_real {
            self.wifi_status = tr!("Dry run (pass --apply to write).").to_string();
            return;
        }
        let sys = Sys::new(&self.runner);
        let result = match self.wifi_security {
            WifiSecurity::Psk => {
                sys.wpa_save_network(nic, &self.wifi_ssid, "WPA2-PSK", Some(&self.wifi_password))
            }
            WifiSecurity::Open => sys.wpa_save_network(nic, &self.wifi_ssid, "OPEN", None),
            WifiSecurity::Eap => {
                let eap = config::EapConfig {
                    eap_method: Some(self.eap_method.clone()),
                    identity: self.eap_identity.clone(),
                    password: self.eap_password.clone(),
                    phase2: Some(self.eap_phase2.clone()),
                    ca_cert: self.eap_ca.clone(),
                    client_cert: self.eap_client_cert.clone(),
                    private_key: self.eap_private_key.clone(),
                    private_key_passwd: self.eap_key_password.clone(),
                    ..Default::default()
                };
                sys.wpa_save_eap_network(nic, &self.wifi_ssid, &eap)
            }
        };
        let Some(id) = result else {
            self.wifi_status = format!("FAILED {nic}: network block rejected");
            return;
        };
        let ok = sys.wpa_select_network(nic, &id) && sys.wpa_save_config(nic);
        self.wifi_status = if ok {
            format!("{} {}", tr!("Saved"), self.wifi_ssid)
        } else {
            format!("FAILED {nic}: select/save failed")
        };
        self.refresh_wifi_state(nic);
    }

    fn load_import_entries(&mut self) {
        let mut entries = Vec::new();
        if let Ok(read) = std::fs::read_dir(&self.import_dir) {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_dir = entry.file_type().map(|k| k.is_dir()).unwrap_or(false);
                if is_dir
                    || name.ends_with(".ovpn")
                    || name.ends_with(".conf")
                    || name.ends_with(".ipsec")
                    || name.ends_with(".sswan")
                {
                    entries.push((name, is_dir));
                }
            }
        }
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        self.import_entries = entries;
    }

    fn open_cert_picker(&mut self, target: CertTarget) {
        self.picker_target = Some(target);
        let preferred = Path::new("/etc/ssl");
        self.picker_dir = Some(if preferred.is_dir() {
            preferred.to_path_buf()
        } else {
            PathBuf::from("/")
        });
        self.load_picker_entries();
    }

    fn load_picker_entries(&mut self) {
        let Some(ref dir) = self.picker_dir else {
            return;
        };
        let mut entries = Vec::new();
        if let Ok(read) = std::fs::read_dir(dir) {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_dir = entry.file_type().map(|k| k.is_dir()).unwrap_or(false);
                if is_dir
                    || name.ends_with(".pem")
                    || name.ends_with(".crt")
                    || name.ends_with(".cer")
                    || name.ends_with(".key")
                {
                    entries.push((name, is_dir));
                }
            }
        }
        entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        self.picker_entries = entries;
    }

    fn apply_picker_choice(&mut self, path: String) {
        match self.picker_target {
            Some(CertTarget::Ca) => self.eap_ca = path,
            Some(CertTarget::Client) => self.eap_client_cert = path,
            Some(CertTarget::Key) => self.eap_private_key = path,
            None => {}
        }
        self.picker_target = None;
        self.picker_dir = None;
        self.picker_entries.clear();
    }

    // ------------------------------------------------------------ 渲染

    fn render_sidebar(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("NetworkMgr")
                    .size(16.0)
                    .strong()
                    .color(theme.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.apply_for_real {
                    badge(ui, "Live", theme.positive, theme.positive_bg);
                } else {
                    badge(ui, "Dry-run", theme.warn, theme.warn_bg);
                }
            });
        });
        ui.label(
            RichText::new(tr!("System network configuration"))
                .size(10.5)
                .color(theme.muted),
        );
        ui.add_space(10.0);

        let total_conns = self.interfaces.len() + self.vpn_profiles.len();
        let active_vpn = self.vpn_profiles.iter().filter(|p| p.connected).count();

        // 总览入口
        if self.nav_row(
            ui,
            theme,
            "◉",
            tr!("Overview"),
            Some(&format!("{total_conns}")),
            self.nav == Nav::Overview,
            None,
        ) {
            self.switch_nav(Nav::Overview);
        }

        // 有线网卡分组
        let wired: Vec<InterfaceDetails> = self
            .interfaces
            .iter()
            .filter(|d| !d.is_wireless)
            .cloned()
            .collect();
        if !wired.is_empty() {
            ui.add_space(10.0);
            ui.label(
                RichText::new(tr!("ETHERNET"))
                    .size(10.0)
                    .strong()
                    .color(theme.muted),
            );
            ui.add_space(2.0);
            for det in wired {
                let unmanaged = self.is_unmanaged(&det.name);
                let dot_color = status_colors(theme, det.state, unmanaged).0;
                let tag = if unmanaged {
                    tr!("Ignored")
                } else if det.method4 == "Manual" {
                    tr!("Manual")
                } else {
                    "DHCP"
                };
                let sub = det.ipv4.as_deref().unwrap_or("—");
                if self.nav_device_row(
                    ui,
                    theme,
                    dot_color,
                    &det.name,
                    tag,
                    sub,
                    self.nav == Nav::Interface(det.name.clone()),
                ) {
                    self.switch_nav(Nav::Interface(det.name));
                }
            }
        }

        // 无线网卡分组
        let wireless: Vec<InterfaceDetails> = self
            .interfaces
            .iter()
            .filter(|d| d.is_wireless)
            .cloned()
            .collect();
        if !wireless.is_empty() {
            ui.add_space(10.0);
            ui.label(
                RichText::new(tr!("WI-FI"))
                    .size(10.0)
                    .strong()
                    .color(theme.muted),
            );
            ui.add_space(2.0);
            for det in wireless {
                let unmanaged = self.is_unmanaged(&det.name);
                let dot_color = status_colors(theme, det.state, unmanaged).0;
                let tag = if unmanaged {
                    tr!("Ignored")
                } else {
                    status_label(det.state, false)
                };
                let sub = det.ipv4.as_deref().unwrap_or(tr!("Not connected"));
                if self.nav_device_row(
                    ui,
                    theme,
                    dot_color,
                    &det.name,
                    tag,
                    sub,
                    self.nav == Nav::Interface(det.name.clone()),
                ) {
                    self.switch_nav(Nav::Interface(det.name));
                }
            }
        }

        // VPN 入口
        ui.add_space(10.0);
        ui.label(
            RichText::new(tr!("VPN TUNNELS"))
                .size(10.0)
                .strong()
                .color(theme.muted),
        );
        ui.add_space(2.0);
        let vpn_badge = format!("{active_vpn}/{}", self.vpn_profiles.len());
        if self.nav_row(
            ui,
            theme,
            "◈",
            tr!("VPN Connections"),
            Some(&vpn_badge),
            self.nav == Nav::Vpn,
            if active_vpn > 0 {
                Some(theme.positive)
            } else {
                None
            },
        ) {
            self.switch_nav(Nav::Vpn);
        }

        // 底部固定主题与刷新栏
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            ui.horizontal(|ui| {
                if pill(ui, theme, tr!("Light"), !self.dark).clicked() {
                    self.dark = false;
                }
                if pill(ui, theme, tr!("Dark"), self.dark).clicked() {
                    self.dark = true;
                }
                if secondary_btn(ui, theme, "↻").clicked() {
                    self.refresh_system();
                }
            });
            ui.separator();
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn nav_row(
        &self,
        ui: &mut egui::Ui,
        theme: &Theme,
        icon: &str,
        title: &str,
        right_badge: Option<&str>,
        selected: bool,
        dot: Option<Color32>,
    ) -> bool {
        let fill = if selected {
            theme.accent
        } else {
            Color32::TRANSPARENT
        };
        let fg = if selected {
            theme.accent_text
        } else {
            theme.text
        };
        let resp = egui::Frame::NONE
            .fill(fill)
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    if let Some(c) = dot {
                        ui.label(RichText::new("●").size(10.0).color(c));
                    } else {
                        ui.label(RichText::new(icon).size(12.0).color(fg));
                    }
                    ui.label(RichText::new(title).size(12.5).strong().color(fg));
                    if let Some(b) = right_badge {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(b).size(10.5).monospace().color(if selected {
                                theme.accent_text
                            } else {
                                theme.muted
                            }));
                        });
                    }
                });
            })
            .response
            .interact(egui::Sense::click());
        resp.clicked()
    }

    #[allow(clippy::too_many_arguments)]
    fn nav_device_row(
        &self,
        ui: &mut egui::Ui,
        theme: &Theme,
        dot: Color32,
        name: &str,
        tag: &str,
        sub: &str,
        selected: bool,
    ) -> bool {
        let fill = if selected {
            theme.accent
        } else {
            theme.card_alt
        };
        let fg = if selected {
            theme.accent_text
        } else {
            theme.text
        };
        let sub_fg = if selected {
            theme.accent_text
        } else {
            theme.muted
        };
        let resp = egui::Frame::NONE
            .fill(fill)
            .corner_radius(CornerRadius::same(6))
            .stroke(Stroke::new(
                1.0,
                if selected { theme.accent } else { theme.border },
            ))
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").size(9.5).color(if selected {
                        theme.accent_text
                    } else {
                        dot
                    }));
                    ui.label(RichText::new(name).size(12.0).strong().color(fg));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(tag).size(10.0).color(sub_fg));
                    });
                });
                ui.label(RichText::new(sub).size(10.5).monospace().color(sub_fg));
            })
            .response
            .interact(egui::Sense::click());
        resp.clicked()
    }

    fn render_header_bar(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        egui::Frame::NONE
            .fill(theme.sidebar)
            .stroke(Stroke::new(1.0, theme.border))
            .inner_margin(Margin::symmetric(14, 8))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| match self.nav.clone() {
                    Nav::Overview => {
                        ui.label(
                            RichText::new(tr!("Network Overview"))
                                .size(16.0)
                                .strong()
                                .color(theme.text),
                        );
                        if let Some(ref dc) = self.default_card {
                            badge(
                                ui,
                                &format!("{}: {dc}", tr!("Default")),
                                theme.positive,
                                theme.positive_bg,
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if primary_btn(ui, theme, tr!("Import VPN...")).clicked() {
                                self.nav = Nav::Vpn;
                                self.vpn_panel = VpnPanel::Import;
                                self.load_import_entries();
                            }
                            if secondary_btn(ui, theme, tr!("Refresh")).clicked() {
                                self.refresh_system();
                            }
                        });
                    }
                    Nav::Interface(nic) => {
                        let det = self.interfaces.iter().find(|d| d.name == nic).cloned();
                        let unmanaged = self.is_unmanaged(&nic);
                        ui.label(
                            RichText::new(&nic)
                                .size(16.0)
                                .strong()
                                .monospace()
                                .color(theme.text),
                        );
                        if let Some(ref d) = det {
                            let (fg, bg) = status_colors(theme, d.state, unmanaged);
                            badge(ui, status_label(d.state, unmanaged), fg, bg);
                            if let Some(ref mac) = d.mac {
                                ui.label(
                                    RichText::new(mac).size(11.0).monospace().color(theme.muted),
                                );
                            }
                        }
                        let is_disabled = det.as_ref().is_some_and(|d| d.state == "Disabled");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let apply_text = if self.apply_for_real {
                                tr!("Apply")
                            } else {
                                tr!("Preview")
                            };
                            if primary_btn(ui, theme, apply_text).clicked() {
                                self.apply_nic(&nic);
                            }
                            let m_text = if unmanaged {
                                tr!("Manage")
                            } else {
                                tr!("Ignore")
                            };
                            if secondary_btn(ui, theme, m_text).clicked() {
                                self.toggle_managed(&nic);
                            }
                            let p_text = if is_disabled {
                                tr!("Enable")
                            } else {
                                tr!("Disable")
                            };
                            if secondary_btn(ui, theme, p_text).clicked() {
                                self.toggle_interface_power(&nic, is_disabled);
                            }
                        });
                    }
                    Nav::Vpn => {
                        ui.label(
                            RichText::new(tr!("VPN Connections"))
                                .size(16.0)
                                .strong()
                                .color(theme.text),
                        );
                        let active = self.vpn_profiles.iter().filter(|p| p.connected).count();
                        badge(
                            ui,
                            &format!("{active} / {}", self.vpn_profiles.len()),
                            if active > 0 {
                                theme.positive
                            } else {
                                theme.muted
                            },
                            if active > 0 {
                                theme.positive_bg
                            } else {
                                theme.card_alt
                            },
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if secondary_btn(ui, theme, tr!("Refresh")).clicked() {
                                self.refresh_system();
                            }
                            if secondary_btn(ui, theme, tr!("New Tunnel")).clicked() {
                                self.vpn_panel = if self.vpn_panel == VpnPanel::Create {
                                    VpnPanel::None
                                } else {
                                    VpnPanel::Create
                                };
                            }
                            if primary_btn(ui, theme, tr!("Import VPN...")).clicked() {
                                self.vpn_panel = if self.vpn_panel == VpnPanel::Import {
                                    VpnPanel::None
                                } else {
                                    self.load_import_entries();
                                    VpnPanel::Import
                                };
                            }
                        });
                    }
                });
            });
    }

    fn render_overview(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let connected_nics = self
            .interfaces
            .iter()
            .filter(|d| d.state == "Connected" && !self.is_unmanaged(&d.name))
            .count();
        let active_vpn = self.vpn_profiles.iter().filter(|p| p.connected).count();
        let default_iface = self.default_card.clone().unwrap_or_else(|| "—".to_string());
        let default_gw = self.default_gw4.clone().unwrap_or_else(|| "—".to_string());
        let dns_summary = if self.resolv_dns.is_empty() {
            "—".to_string()
        } else {
            self.resolv_dns.join(", ")
        };

        // 4 列等宽 KPI 摘要条
        ui.columns(4, |cols| {
            kpi_card(&mut cols[0], theme, |ui| {
                ui.label(
                    RichText::new(tr!("DEFAULT ROUTE"))
                        .size(10.0)
                        .color(theme.muted),
                );
                ui.label(
                    RichText::new(&default_iface)
                        .size(15.0)
                        .strong()
                        .monospace()
                        .color(theme.text),
                );
                ui.label(
                    RichText::new(format!("GW {default_gw}"))
                        .size(11.0)
                        .monospace()
                        .color(theme.muted),
                );
            });
            kpi_card(&mut cols[1], theme, |ui| {
                ui.label(
                    RichText::new(tr!("INTERFACES"))
                        .size(10.0)
                        .color(theme.muted),
                );
                ui.label(
                    RichText::new(format!("{connected_nics} / {}", self.interfaces.len()))
                        .size(15.0)
                        .strong()
                        .monospace()
                        .color(theme.positive),
                );
                ui.label(
                    RichText::new(format!(
                        "{} {}",
                        self.unmanaged_patterns.len(),
                        tr!("ignored rules")
                    ))
                    .size(11.0)
                    .color(theme.muted),
                );
            });
            kpi_card(&mut cols[2], theme, |ui| {
                ui.label(
                    RichText::new(tr!("DNS SERVERS"))
                        .size(10.0)
                        .color(theme.muted),
                );
                ui.label(
                    RichText::new(&dns_summary)
                        .size(12.5)
                        .strong()
                        .monospace()
                        .color(theme.text),
                );
                ui.label(
                    RichText::new(self.resolv_search.as_deref().unwrap_or("—"))
                        .size(11.0)
                        .monospace()
                        .color(theme.muted),
                );
            });
            kpi_card(&mut cols[3], theme, |ui| {
                ui.label(
                    RichText::new(tr!("VPN TUNNELS"))
                        .size(10.0)
                        .color(theme.muted),
                );
                ui.label(
                    RichText::new(format!("{active_vpn} / {}", self.vpn_profiles.len()))
                        .size(15.0)
                        .strong()
                        .monospace()
                        .color(if active_vpn > 0 {
                            theme.positive
                        } else {
                            theme.text
                        }),
                );
                let (wg, ov, ip) = self.vpn_installed;
                ui.label(
                    RichText::new(format!(
                        "WG:{} OVPN:{} IPsec:{}",
                        if wg { "✓" } else { "–" },
                        if ov { "✓" } else { "–" },
                        if ip { "✓" } else { "–" },
                    ))
                    .size(10.5)
                    .monospace()
                    .color(theme.muted),
                );
            });
        });

        ui.add_space(8.0);

        // 全宽连接总表（5 列双行布局，确保操作按钮完整落在卡片内部）
        let mut goto_nav: Option<Nav> = None;
        let mut toggle_unmanaged: Option<String> = None;
        full_card(ui, theme, None, |ui| {
            section_title(ui, theme, tr!("Active Connections & Interfaces"));
            ui.add_space(6.0);
            egui::Grid::new("overview_table")
                .striped(true)
                .num_columns(5)
                .min_col_width(84.0)
                .spacing([20.0, 8.0])
                .show(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    for h in [
                        tr!("Interface / Profile"),
                        tr!("IPv4 / IPv6"),
                        tr!("Gateway / Endpoint"),
                        tr!("Mode / Status"),
                        tr!("Actions"),
                    ] {
                        ui.label(RichText::new(h).size(11.0).strong().color(theme.muted));
                    }
                    ui.end_row();

                    for det in &self.interfaces {
                        let unmanaged = self.is_unmanaged(&det.name);
                        let (fg, bg) = status_colors(theme, det.state, unmanaged);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("●").size(9.5).color(fg));
                                ui.label(
                                    RichText::new(&det.name)
                                        .size(12.0)
                                        .strong()
                                        .monospace()
                                        .color(theme.text),
                                );
                            });
                            ui.label(
                                RichText::new(if det.is_wireless { "Wi-Fi" } else { "Ethernet" })
                                    .size(10.0)
                                    .color(theme.muted),
                            );
                        });
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(det.ipv4.as_deref().unwrap_or("—"))
                                    .size(11.5)
                                    .monospace()
                                    .color(theme.text),
                            );
                            if let Some(ip6) = det.ipv6.first() {
                                ui.label(
                                    RichText::new(ip6).size(10.0).monospace().color(theme.muted),
                                );
                            }
                        });
                        ui.label(
                            RichText::new(det.gateway4.as_deref().unwrap_or("—"))
                                .size(11.5)
                                .monospace()
                                .color(theme.text),
                        );
                        ui.horizontal(|ui| {
                            badge(
                                ui,
                                &format!(
                                    "{} · {}",
                                    det.method4,
                                    status_label(det.state, unmanaged)
                                ),
                                fg,
                                bg,
                            );
                        });
                        ui.horizontal(|ui| {
                            if table_btn(ui, theme, tr!("Configure")).clicked() {
                                goto_nav = Some(Nav::Interface(det.name.clone()));
                            }
                            let m_lbl = if unmanaged {
                                tr!("Manage")
                            } else {
                                tr!("Ignore")
                            };
                            if table_btn(ui, theme, m_lbl).clicked() {
                                toggle_unmanaged = Some(det.name.clone());
                            }
                        });
                        ui.end_row();
                    }

                    for p in &self.vpn_profiles {
                        let (fg, bg) = status_colors(
                            theme,
                            if p.connected {
                                "Connected"
                            } else {
                                "Disconnected"
                            },
                            false,
                        );
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("●").size(9.5).color(fg));
                                ui.label(
                                    RichText::new(&p.name).size(12.0).strong().color(theme.text),
                                );
                            });
                            ui.label(RichText::new(&p.protocol).size(10.0).color(theme.muted));
                        });
                        ui.label(
                            RichText::new(&p.summary)
                                .size(10.5)
                                .monospace()
                                .color(theme.muted),
                        );
                        ui.label(
                            RichText::new(if p.gateway.is_empty() {
                                "—"
                            } else {
                                &p.gateway
                            })
                            .size(11.5)
                            .monospace()
                            .color(theme.text),
                        );
                        badge(
                            ui,
                            status_label(
                                if p.connected {
                                    "Connected"
                                } else {
                                    "Disconnected"
                                },
                                false,
                            ),
                            fg,
                            bg,
                        );
                        if table_btn(ui, theme, tr!("Open VPN")).clicked() {
                            goto_nav = Some(Nav::Vpn);
                        }
                        ui.end_row();
                    }
                });
        });

        if let Some(target) = goto_nav {
            self.switch_nav(target);
        }
        if let Some(nic) = toggle_unmanaged {
            self.toggle_managed(&nic);
        }

        // 路由与系统摘要卡
        if !self.route_table_preview.is_empty() {
            ui.add_space(8.0);
            full_card(ui, theme, None, |ui| {
                section_title(ui, theme, tr!("Routing Snapshot (netstat -rn)"));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(&self.route_table_preview)
                        .monospace()
                        .size(11.0)
                        .color(theme.muted),
                );
            });
        }
    }

    fn render_interface_detail(&mut self, ui: &mut egui::Ui, theme: &Theme, nic: &str) {
        let det = self
            .interfaces
            .iter()
            .find(|d| d.name == nic)
            .cloned()
            .unwrap_or_else(|| InterfaceDetails {
                name: nic.to_string(),
                is_wireless: nic.contains("wlan"),
                state: "Disconnected",
                method4: "DHCP",
                method6: "SLAAC",
                ..Default::default()
            });
        let unmanaged = self.is_unmanaged(nic);

        // 顶部 4 列实时运行态摘要卡
        ui.columns(4, |cols| {
            kpi_card(&mut cols[0], theme, |ui| {
                ui.label(
                    RichText::new(tr!("STATE / MEDIA"))
                        .size(10.0)
                        .color(theme.muted),
                );
                let (fg, _) = status_colors(theme, det.state, unmanaged);
                ui.label(
                    RichText::new(status_label(det.state, unmanaged))
                        .size(13.0)
                        .strong()
                        .color(fg),
                );
                ui.label(
                    RichText::new(det.media.as_deref().unwrap_or("—"))
                        .size(10.5)
                        .color(theme.muted),
                );
            });
            kpi_card(&mut cols[1], theme, |ui| {
                ui.label(RichText::new("IPV4 / MASK").size(10.0).color(theme.muted));
                ui.label(
                    RichText::new(det.ipv4.as_deref().unwrap_or("—"))
                        .size(13.0)
                        .strong()
                        .monospace()
                        .color(theme.text),
                );
                ui.label(
                    RichText::new(det.netmask.as_deref().unwrap_or("—"))
                        .size(10.5)
                        .monospace()
                        .color(theme.muted),
                );
            });
            kpi_card(&mut cols[2], theme, |ui| {
                ui.label(RichText::new("IPV6").size(10.0).color(theme.muted));
                let v6_main = det.ipv6.first().map(String::as_str).unwrap_or("—");
                ui.label(
                    RichText::new(v6_main)
                        .size(10.5)
                        .strong()
                        .monospace()
                        .color(theme.text),
                );
                ui.label(
                    RichText::new(det.gateway6.as_deref().unwrap_or("—"))
                        .size(10.5)
                        .monospace()
                        .color(theme.muted),
                );
            });
            kpi_card(&mut cols[3], theme, |ui| {
                ui.label(
                    RichText::new(tr!("GATEWAY / DNS"))
                        .size(10.0)
                        .color(theme.muted),
                );
                ui.label(
                    RichText::new(det.gateway4.as_deref().unwrap_or("—"))
                        .size(13.0)
                        .strong()
                        .monospace()
                        .color(theme.text),
                );
                let dns_txt = if self.resolv_dns.is_empty() {
                    "—".to_string()
                } else {
                    self.resolv_dns.join(", ")
                };
                ui.label(
                    RichText::new(dns_txt)
                        .size(10.5)
                        .monospace()
                        .color(theme.muted),
                );
            });
        });

        ui.add_space(8.0);
        let form = self.forms.entry(nic.to_string()).or_default();

        // IPv4 配置全宽卡（含 2 列高密度表单 + IPv4 静态路由）
        full_card(ui, theme, None, |ui| {
            ui.horizontal(|ui| {
                section_title(ui, theme, tr!("IPv4 Settings"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill(ui, theme, tr!("Manual"), form.method4 == Method4::Manual).clicked() {
                        form.method4 = Method4::Manual;
                    }
                    if pill(ui, theme, "DHCP", form.method4 == Method4::Dhcp).clicked() {
                        form.method4 = Method4::Dhcp;
                    }
                });
            });
            if form.method4 == Method4::Manual {
                ui.add_space(6.0);
                ui.columns(2, |cols| {
                    cols[0].label(
                        RichText::new(tr!("IPv4 address"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    compact_input(&mut cols[0], &mut form.ip, "192.168.1.10", false);
                    cols[1].label(
                        RichText::new(tr!("Subnet mask"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    compact_input(&mut cols[1], &mut form.netmask, "255.255.255.0", false);

                    cols[0].add_space(4.0);
                    cols[0].label(
                        RichText::new(tr!("Default gateway (leave blank to keep existing)"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    compact_input(&mut cols[0], &mut form.gateway, "192.168.1.1", false);
                    cols[1].add_space(4.0);
                    cols[1].label(
                        RichText::new(tr!("Primary DNS"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    compact_input(&mut cols[1], &mut form.dns1, "1.1.1.1", false);

                    cols[0].add_space(4.0);
                    cols[0].label(
                        RichText::new(tr!("Secondary DNS"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    compact_input(&mut cols[0], &mut form.dns2, "8.8.8.8", false);
                    cols[1].add_space(4.0);
                    cols[1].label(
                        RichText::new(tr!("Search domain"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    compact_input(&mut cols[1], &mut form.search, "example.org", false);
                });
            } else {
                ui.label(
                    RichText::new(tr!(
                        "Address, gateway and DNS are obtained automatically via DHCP."
                    ))
                    .size(11.5)
                    .color(theme.muted),
                );
            }

            ui.add_space(6.0);
            ui.separator();
            ui.label(
                RichText::new(tr!("Static Routes (IPv4)"))
                    .size(11.5)
                    .strong()
                    .color(theme.muted),
            );
            let mut remove_idx4 = None;
            for (idx, rt) in form.routes4.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} / {}  via  {}",
                            rt.network, rt.netmask, rt.gateway
                        ))
                        .monospace()
                        .size(11.5)
                        .color(theme.text),
                    );
                    if danger_btn(ui, theme, tr!("Remove")).clicked() {
                        remove_idx4 = Some(idx);
                    }
                });
            }
            if let Some(idx) = remove_idx4 {
                form.routes4.remove(idx);
            }
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(tr!("Network")).size(10.0).color(theme.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut form.new_r4_net)
                            .hint_text("10.8.0.0")
                            .desired_width(140.0)
                            .font(egui::TextStyle::Monospace),
                    );
                });
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(tr!("Subnet mask"))
                            .size(10.0)
                            .color(theme.muted),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut form.new_r4_mask)
                            .hint_text("255.255.255.0")
                            .desired_width(140.0)
                            .font(egui::TextStyle::Monospace),
                    );
                });
                ui.vertical(|ui| {
                    ui.label(RichText::new(tr!("Gateway")).size(10.0).color(theme.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut form.new_r4_gw)
                            .hint_text("192.168.1.1")
                            .desired_width(140.0)
                            .font(egui::TextStyle::Monospace),
                    );
                });
                ui.vertical(|ui| {
                    ui.add_space(17.0);
                    if secondary_btn(ui, theme, tr!("+ Add")).clicked()
                        && !form.new_r4_net.trim().is_empty()
                        && !form.new_r4_gw.trim().is_empty()
                    {
                        form.routes4.push(Ipv4Route {
                            network: form.new_r4_net.trim().to_string(),
                            netmask: form.new_r4_mask.trim().to_string(),
                            gateway: form.new_r4_gw.trim().to_string(),
                        });
                        form.new_r4_net.clear();
                        form.new_r4_gw.clear();
                    }
                });
            });
        });

        ui.add_space(8.0);

        // IPv6 配置全宽卡（含 2 列高密度表单 + IPv6 静态路由）
        let form = self.forms.entry(nic.to_string()).or_default();
        full_card(ui, theme, None, |ui| {
            ui.horizontal(|ui| {
                section_title(ui, theme, tr!("IPv6 Settings"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill(ui, theme, tr!("Manual"), form.method6 == Method6::Manual).clicked() {
                        form.method6 = Method6::Manual;
                    }
                    if pill(ui, theme, "SLAAC", form.method6 == Method6::Slaac).clicked() {
                        form.method6 = Method6::Slaac;
                    }
                });
            });
            if form.method6 == Method6::Manual {
                ui.add_space(6.0);
                ui.columns(3, |cols| {
                    cols[0].label(
                        RichText::new(tr!("IPv6 address"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    compact_input(&mut cols[0], &mut form.ip6, "2001:db8::2", false);
                    cols[1].label(
                        RichText::new(tr!("Prefix length"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    compact_input(&mut cols[1], &mut form.prefix6, "64", false);
                    cols[2].label(
                        RichText::new(tr!("Default gateway"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    compact_input(&mut cols[2], &mut form.gateway6, "fe80::1%em0", false);
                });
            } else {
                ui.label(
                    RichText::new(tr!(
                        "IPv6 address is configured automatically via SLAAC (rtsold)."
                    ))
                    .size(11.5)
                    .color(theme.muted),
                );
            }

            ui.add_space(6.0);
            ui.separator();
            ui.label(
                RichText::new(tr!("Static Routes (IPv6)"))
                    .size(11.5)
                    .strong()
                    .color(theme.muted),
            );
            let mut remove_idx6 = None;
            for (idx, rt) in form.routes6.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}/{}  via  {}",
                            rt.network, rt.prefixlen, rt.gateway
                        ))
                        .monospace()
                        .size(11.5)
                        .color(theme.text),
                    );
                    if danger_btn(ui, theme, tr!("Remove")).clicked() {
                        remove_idx6 = Some(idx);
                    }
                });
            }
            if let Some(idx) = remove_idx6 {
                form.routes6.remove(idx);
            }
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(tr!("Network")).size(10.0).color(theme.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut form.new_r6_net)
                            .hint_text("fd00:10::")
                            .desired_width(160.0)
                            .font(egui::TextStyle::Monospace),
                    );
                });
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(tr!("Prefix length"))
                            .size(10.0)
                            .color(theme.muted),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut form.new_r6_plen)
                            .hint_text("64")
                            .desired_width(60.0)
                            .font(egui::TextStyle::Monospace),
                    );
                });
                ui.vertical(|ui| {
                    ui.label(RichText::new(tr!("Gateway")).size(10.0).color(theme.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut form.new_r6_gw)
                            .hint_text("fd00::1")
                            .desired_width(180.0)
                            .font(egui::TextStyle::Monospace),
                    );
                });
                ui.vertical(|ui| {
                    ui.add_space(17.0);
                    if secondary_btn(ui, theme, tr!("+ Add")).clicked()
                        && !form.new_r6_net.trim().is_empty()
                        && !form.new_r6_gw.trim().is_empty()
                    {
                        form.routes6.push(Ipv6Route {
                            network: form.new_r6_net.trim().to_string(),
                            prefixlen: form.new_r6_plen.trim().to_string(),
                            gateway: form.new_r6_gw.trim().to_string(),
                        });
                        form.new_r6_net.clear();
                        form.new_r6_gw.clear();
                    }
                });
            });
        });

        // 无线专属双卡
        if det.is_wireless {
            ui.add_space(8.0);
            self.render_wifi_cards(ui, theme, nic);
        }

        // 校验与预览输出卡
        if !self.errors.is_empty() {
            ui.add_space(8.0);
            full_card(ui, theme, Some(theme.destructive), |ui| {
                section_title(ui, theme, tr!("Validation Errors"));
                for err in &self.errors {
                    ui.label(RichText::new(err).color(theme.destructive).size(11.5));
                }
            });
        }
        if !self.preview.is_empty() {
            ui.add_space(8.0);
            full_card(ui, theme, Some(theme.accent), |ui| {
                section_title(
                    ui,
                    theme,
                    if self.apply_for_real {
                        tr!("Applied Changes")
                    } else {
                        tr!("Dry-run Preview")
                    },
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(&self.preview)
                        .monospace()
                        .size(11.5)
                        .color(theme.text),
                );
            });
        }
        if !self.status.is_empty() {
            ui.add_space(6.0);
            let color = if self.status.starts_with("FAILED") {
                theme.destructive
            } else {
                theme.positive
            };
            ui.label(RichText::new(&self.status).size(12.0).color(color));
        }
    }

    fn render_wifi_cards(&mut self, ui: &mut egui::Ui, theme: &Theme, nic: &str) {
        if self.wpa_ready == Some(false) {
            full_card(ui, theme, Some(theme.destructive), |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr!(
                            "wpa_cli is unavailable; the control interface is missing."
                        ))
                        .size(11.5)
                        .color(theme.destructive),
                    );
                    if secondary_btn(ui, theme, tr!("Fix control interface")).clicked() {
                        match config::fix_ctrl_interface_file("/etc/wpa_supplicant.conf") {
                            Ok(msg) => {
                                self.wpa_ready = Some(true);
                                self.wifi_status = msg;
                            }
                            Err(e) => self.wifi_status = format!("FAILED: {e}"),
                        }
                    }
                });
            });
            ui.add_space(8.0);
        }

        let mut pick_req: Option<CertTarget> = None;
        full_card(ui, theme, None, |ui| {
            ui.horizontal(|ui| {
                section_title(ui, theme, tr!("Wi-Fi Network Credentials"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill(ui, theme, "OPEN", self.wifi_security == WifiSecurity::Open).clicked() {
                        self.wifi_security = WifiSecurity::Open;
                    }
                    if pill(ui, theme, "EAP", self.wifi_security == WifiSecurity::Eap).clicked() {
                        self.wifi_security = WifiSecurity::Eap;
                    }
                    if pill(ui, theme, "PSK", self.wifi_security == WifiSecurity::Psk).clicked() {
                        self.wifi_security = WifiSecurity::Psk;
                    }
                });
            });
            ui.add_space(6.0);
            ui.columns(2, |cols| {
                cols[0].label(RichText::new("SSID").size(11.0).color(theme.muted));
                compact_input(&mut cols[0], &mut self.wifi_ssid, "HomeWiFi", false);
                if self.wifi_security == WifiSecurity::Psk {
                    cols[1].label(RichText::new(tr!("Password")).size(11.0).color(theme.muted));
                    compact_input(&mut cols[1], &mut self.wifi_password, "", true);
                } else {
                    cols[1].label("");
                }
            });

            if self.wifi_security == WifiSecurity::Eap {
                ui.add_space(6.0);
                ui.columns(2, |cols| {
                    cols[0].label(
                        RichText::new(tr!("EAP Method"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    egui::ComboBox::from_id_salt("eap_method")
                        .selected_text(&self.eap_method)
                        .show_ui(&mut cols[0], |ui| {
                            for m in ["PEAP", "TTLS", "TLS"] {
                                ui.selectable_value(&mut self.eap_method, m.to_string(), m);
                            }
                        });
                    cols[1].label(RichText::new(tr!("Phase 2")).size(11.0).color(theme.muted));
                    compact_input(&mut cols[1], &mut self.eap_phase2, "MSCHAPV2", false);

                    cols[0].label(RichText::new(tr!("Identity")).size(11.0).color(theme.muted));
                    compact_input(&mut cols[0], &mut self.eap_identity, "user@corp", false);
                    cols[1].label(RichText::new(tr!("Password")).size(11.0).color(theme.muted));
                    compact_input(&mut cols[1], &mut self.eap_password, "", true);

                    cols[0].label(
                        RichText::new(tr!("CA Certificate"))
                            .size(11.0)
                            .color(theme.muted),
                    );
                    cols[0].horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.eap_ca).desired_width(180.0));
                        if secondary_btn(ui, theme, "...").clicked() {
                            pick_req = Some(CertTarget::Ca);
                        }
                    });
                    if self.eap_method == "TLS" {
                        cols[1].label(
                            RichText::new(tr!("Client Cert"))
                                .size(11.0)
                                .color(theme.muted),
                        );
                        cols[1].horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.eap_client_cert)
                                    .desired_width(180.0),
                            );
                            if secondary_btn(ui, theme, "...").clicked() {
                                pick_req = Some(CertTarget::Client);
                            }
                        });

                        cols[0].label(
                            RichText::new(tr!("Private Key"))
                                .size(11.0)
                                .color(theme.muted),
                        );
                        cols[0].horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.eap_private_key)
                                    .desired_width(180.0),
                            );
                            if secondary_btn(ui, theme, "...").clicked() {
                                pick_req = Some(CertTarget::Key);
                            }
                        });
                        cols[1].label(
                            RichText::new(tr!("Key Password"))
                                .size(11.0)
                                .color(theme.muted),
                        );
                        compact_input(&mut cols[1], &mut self.eap_key_password, "", true);
                    }
                });
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if primary_btn(ui, theme, tr!("Save & Connect")).clicked() {
                    self.connect_wifi(nic);
                }
                if !self.wifi_status.is_empty() {
                    let color = if self.wifi_status.starts_with("FAILED") {
                        theme.destructive
                    } else {
                        theme.positive
                    };
                    ui.label(RichText::new(&self.wifi_status).size(11.5).color(color));
                }
            });
        });

        if let Some(target) = pick_req {
            self.open_cert_picker(target);
        }

        // 已保存 Wi-Fi 网络卡（支持离线回退）
        ui.add_space(8.0);
        let mut forget_ssid: Option<String> = None;
        full_card(ui, theme, None, |ui| {
            ui.horizontal(|ui| {
                section_title(ui, theme, tr!("Saved Wi-Fi Networks"));
                if self.saved_wifi_offline {
                    badge(
                        ui,
                        tr!("Offline config fallback"),
                        theme.warn,
                        theme.warn_bg,
                    );
                }
            });
            ui.add_space(4.0);
            if self.saved_wifi.is_empty() {
                ui.label(
                    RichText::new(tr!("No saved Wi-Fi networks found."))
                        .size(11.5)
                        .color(theme.muted),
                );
            } else {
                for (ssid, st, online) in &self.saved_wifi {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(ssid).size(12.0).strong().color(theme.text));
                        badge(ui, st, theme.muted, theme.card_alt);
                        if *online && danger_btn(ui, theme, tr!("Forget")).clicked() {
                            forget_ssid = Some(ssid.clone());
                        }
                    });
                }
            }
        });
        if let Some(ssid) = forget_ssid {
            if self.apply_for_real {
                let sys = Sys::new(&self.runner);
                sys.wpa_remove_by_ssid(nic, &ssid);
                let _ = sys.wpa_save_config(nic);
                self.refresh_wifi_state(nic);
            } else {
                self.wifi_status = format!("Dry run: forget {ssid}");
            }
        }
    }

    fn render_vpn_page(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let (wg_ok, ov_ok, ip_ok) = self.vpn_installed;
        full_card(ui, theme, None, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr!("Backends:"))
                        .size(12.0)
                        .strong()
                        .color(theme.muted),
                );
                badge(
                    ui,
                    &format!(
                        "WireGuard: {}",
                        if wg_ok {
                            tr!("Installed")
                        } else {
                            tr!("Missing")
                        }
                    ),
                    if wg_ok { theme.positive } else { theme.warn },
                    if wg_ok {
                        theme.positive_bg
                    } else {
                        theme.warn_bg
                    },
                );
                badge(
                    ui,
                    &format!(
                        "OpenVPN: {}",
                        if ov_ok {
                            tr!("Installed")
                        } else {
                            tr!("Missing")
                        }
                    ),
                    if ov_ok { theme.positive } else { theme.warn },
                    if ov_ok {
                        theme.positive_bg
                    } else {
                        theme.warn_bg
                    },
                );
                badge(
                    ui,
                    &format!(
                        "IPsec/L2TP: {}",
                        if ip_ok {
                            tr!("Installed")
                        } else {
                            tr!("Missing")
                        }
                    ),
                    if ip_ok { theme.positive } else { theme.warn },
                    if ip_ok {
                        theme.positive_bg
                    } else {
                        theme.warn_bg
                    },
                );
            });
        });

        ui.add_space(8.0);
        let mut toggle_profile: Option<VpnProfile> = None;
        let mut delete_path: Option<String> = None;
        full_card(ui, theme, None, |ui| {
            section_title(ui, theme, tr!("Configured Tunnels"));
            ui.add_space(6.0);
            if self.vpn_profiles.is_empty() {
                ui.label(
                    RichText::new(tr!(
                        "No VPN tunnels configured yet. Use Import VPN or New Tunnel above."
                    ))
                    .size(12.0)
                    .color(theme.muted),
                );
            } else {
                egui::Grid::new("vpn_table")
                    .striped(true)
                    .num_columns(5)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        for h in [
                            tr!("Name"),
                            tr!("Protocol"),
                            tr!("Gateway / Endpoint"),
                            tr!("Status"),
                            tr!("Actions"),
                        ] {
                            ui.label(RichText::new(h).size(11.0).strong().color(theme.muted));
                        }
                        ui.end_row();
                        for p in &self.vpn_profiles {
                            let (fg, bg) = status_colors(
                                theme,
                                if p.connected {
                                    "Connected"
                                } else {
                                    "Disconnected"
                                },
                                false,
                            );
                            ui.label(RichText::new(&p.name).size(12.0).strong().color(theme.text));
                            ui.label(RichText::new(&p.protocol).size(11.5).color(theme.muted));
                            ui.label(
                                RichText::new(if p.gateway.is_empty() {
                                    "—"
                                } else {
                                    &p.gateway
                                })
                                .size(11.5)
                                .monospace()
                                .color(theme.text),
                            );
                            badge(
                                ui,
                                status_label(
                                    if p.connected {
                                        "Connected"
                                    } else {
                                        "Disconnected"
                                    },
                                    false,
                                ),
                                fg,
                                bg,
                            );
                            ui.horizontal(|ui| {
                                let lbl = if p.connected {
                                    tr!("Disconnect")
                                } else {
                                    tr!("Connect")
                                };
                                if secondary_btn(ui, theme, lbl).clicked() {
                                    toggle_profile = Some(p.clone());
                                }
                                if !p.path.is_empty()
                                    && danger_btn(ui, theme, tr!("Delete")).clicked()
                                {
                                    delete_path = Some(p.path.clone());
                                }
                            });
                            ui.end_row();
                        }
                    });
            }
        });

        if let Some(p) = toggle_profile {
            if !self.apply_for_real {
                self.vpn_status = format!(
                    "Dry run: {} {} ({})",
                    if p.connected { "disconnect" } else { "connect" },
                    p.id,
                    p.kind.label()
                );
            } else {
                let sys = Sys::new(&self.runner);
                let res = match (p.kind, p.connected) {
                    (VpnKind::WireGuard, true) => sys.wg_quick("down", &p.id),
                    (VpnKind::WireGuard, false) => sys.wg_quick("up", &p.id),
                    (VpnKind::OpenVpn, true) => sys.openvpn_disconnect(&p.id),
                    (VpnKind::OpenVpn, false) => sys.openvpn_connect(&p.id, &p.path),
                    (VpnKind::Ipsec, true) => sys.ipsec_disconnect(&p.id),
                    (VpnKind::Ipsec, false) => sys.ipsec_connect(&p.id, &p.protocol),
                };
                self.vpn_status = match res {
                    Ok(()) => tr!("VPN action completed.").to_string(),
                    Err(e) => format!("FAILED: {e}"),
                };
                self.refresh_system();
            }
        }
        if let Some(path) = delete_path {
            if self.apply_for_real {
                match std::fs::remove_file(&path) {
                    Ok(()) => {
                        self.vpn_status = format!("{}: {path}", tr!("Deleted"));
                        self.refresh_system();
                    }
                    Err(e) => self.vpn_status = format!("FAILED: {e}"),
                }
            } else {
                self.vpn_status = format!("Dry run: delete {path}");
            }
        }

        // 按需展开的导入面板
        if self.vpn_panel == VpnPanel::Import {
            ui.add_space(8.0);
            self.render_vpn_import_panel(ui, theme);
        } else if self.vpn_panel == VpnPanel::Create {
            ui.add_space(8.0);
            self.render_vpn_create_panel(ui, theme);
        }

        if !self.vpn_status.is_empty() {
            ui.add_space(6.0);
            let color = if self.vpn_status.starts_with("FAILED") {
                theme.destructive
            } else {
                theme.positive
            };
            ui.label(RichText::new(&self.vpn_status).size(12.0).color(color));
        }
    }

    fn render_vpn_import_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let mut cd_target: Option<PathBuf> = None;
        let mut read_target: Option<PathBuf> = None;
        full_card(ui, theme, Some(theme.accent), |ui| {
            ui.horizontal(|ui| {
                section_title(
                    ui,
                    theme,
                    tr!("Import VPN Configuration (.ovpn / .conf / .ipsec / .sswan)"),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if secondary_btn(ui, theme, "↑").clicked() {
                        if let Some(parent) = self.import_dir.parent() {
                            cd_target = Some(parent.to_path_buf());
                        }
                    }
                });
            });
            ui.label(
                RichText::new(self.import_dir.display().to_string())
                    .size(11.0)
                    .monospace()
                    .color(theme.muted),
            );
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .id_salt("vpn_import_list")
                .max_height(130.0)
                .show(ui, |ui| {
                    for (name, is_dir) in &self.import_entries {
                        let icon = if *is_dir { "📁" } else { "📄" };
                        if ui
                            .selectable_label(false, format!("{icon}  {name}"))
                            .clicked()
                        {
                            let full = self.import_dir.join(name);
                            if *is_dir {
                                cd_target = Some(full);
                            } else {
                                read_target = Some(full);
                            }
                        }
                    }
                });
            if !self.import_error.is_empty() {
                ui.label(
                    RichText::new(&self.import_error)
                        .color(theme.destructive)
                        .size(11.5),
                );
            }
            if let Some(ref preview) = self.import_preview {
                ui.separator();
                ui.label(
                    RichText::new(format!(
                        "{}: {}  |  ID: {}  |  GW: {}",
                        tr!("Detected"),
                        preview.kind.label(),
                        preview.profile_id,
                        if preview.gateway.is_empty() {
                            "—"
                        } else {
                            &preview.gateway
                        }
                    ))
                    .size(11.5)
                    .monospace()
                    .color(theme.text),
                );
                if !preview.stripped_directives.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            tr!("Stripped unsafe OpenVPN directives"),
                            preview.stripped_directives.join(", ")
                        ))
                        .size(11.0)
                        .color(theme.warn),
                    );
                }
                if primary_btn(ui, theme, tr!("Save Imported Profile")).clicked() {
                    let ext = match preview.kind {
                        VpnKind::WireGuard => "conf",
                        VpnKind::OpenVpn => "ovpn",
                        VpnKind::Ipsec => "ipsec",
                    };
                    let fname = format!("{}.{ext}", preview.profile_id);
                    let dir = Path::new(preview.kind.config_dir());
                    if !self.apply_for_real {
                        self.vpn_status = format!("Dry run: write {}/{}", dir.display(), fname);
                    } else {
                        match vpn::write_vpn_file_secure(dir, &fname, &preview.sanitized_content) {
                            Ok(saved) => {
                                self.vpn_status = format!("{}: {}", tr!("Saved"), saved.display());
                                self.import_preview = None;
                                self.vpn_panel = VpnPanel::None;
                                self.refresh_system();
                            }
                            Err(e) => self.vpn_status = format!("FAILED: {e}"),
                        }
                    }
                }
            }
        });
        if let Some(dir) = cd_target {
            self.import_dir = dir;
            self.load_import_entries();
        }
        if let Some(file) = read_target {
            let fname = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            match std::fs::read_to_string(&file) {
                Ok(content) => match vpn::parse_import_preview(&fname, &content) {
                    Ok(parsed) => {
                        self.import_error.clear();
                        self.import_preview = Some(parsed);
                    }
                    Err(e) => {
                        self.import_preview = None;
                        self.import_error = e;
                    }
                },
                Err(e) => {
                    self.import_preview = None;
                    self.import_error = e.to_string();
                }
            }
        }
    }

    fn render_vpn_create_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        full_card(ui, theme, Some(theme.accent), |ui| {
            ui.horizontal(|ui| {
                section_title(ui, theme, tr!("Create VPN Profile"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill(ui, theme, "IPsec/L2TP", self.new_vpn_kind == VpnKind::Ipsec).clicked()
                    {
                        self.new_vpn_kind = VpnKind::Ipsec;
                    }
                    if pill(ui, theme, "OpenVPN", self.new_vpn_kind == VpnKind::OpenVpn).clicked() {
                        self.new_vpn_kind = VpnKind::OpenVpn;
                    }
                    if pill(
                        ui,
                        theme,
                        "WireGuard",
                        self.new_vpn_kind == VpnKind::WireGuard,
                    )
                    .clicked()
                    {
                        self.new_vpn_kind = VpnKind::WireGuard;
                    }
                });
            });
            ui.add_space(6.0);
            ui.columns(2, |cols| {
                cols[0].label(
                    RichText::new(tr!("Profile Name"))
                        .size(11.0)
                        .color(theme.muted),
                );
                compact_input(&mut cols[0], &mut self.new_vpn_name, "office", false);
                cols[1].label(
                    RichText::new(tr!("Gateway / Endpoint"))
                        .size(11.0)
                        .color(theme.muted),
                );
                compact_input(
                    &mut cols[1],
                    &mut self.new_vpn_gateway,
                    if self.new_vpn_kind == VpnKind::WireGuard {
                        "vpn.example.com:51820"
                    } else {
                        "vpn.example.com"
                    },
                    false,
                );
                match self.new_vpn_kind {
                    VpnKind::WireGuard => {
                        cols[0].label(
                            RichText::new(tr!("Tunnel Address"))
                                .size(11.0)
                                .color(theme.muted),
                        );
                        compact_input(
                            &mut cols[0],
                            &mut self.new_vpn_address,
                            "10.66.0.2/32",
                            false,
                        );
                        cols[1].label(
                            RichText::new(tr!("Peer Public Key"))
                                .size(11.0)
                                .color(theme.muted),
                        );
                        compact_input(&mut cols[1], &mut self.new_vpn_pubkey, "", false);
                    }
                    VpnKind::OpenVpn => {
                        cols[0].label(RichText::new(tr!("Port")).size(11.0).color(theme.muted));
                        compact_input(&mut cols[0], &mut self.new_vpn_port, "1194", false);
                        cols[1].label(RichText::new(tr!("Protocol")).size(11.0).color(theme.muted));
                        compact_input(&mut cols[1], &mut self.new_vpn_proto, "udp", false);
                    }
                    VpnKind::Ipsec => {
                        cols[0].label(RichText::new(tr!("Username")).size(11.0).color(theme.muted));
                        compact_input(&mut cols[0], &mut self.new_vpn_user, "", false);
                        cols[1].label(
                            RichText::new(tr!("Pre-Shared Key (PSK)"))
                                .size(11.0)
                                .color(theme.muted),
                        );
                        compact_input(&mut cols[1], &mut self.new_vpn_psk, "", true);
                    }
                }
            });
            ui.add_space(6.0);
            if primary_btn(ui, theme, tr!("Save Tunnel")).clicked() {
                let id = vpn::sanitize_profile_id(&self.new_vpn_name);
                let res = match self.new_vpn_kind {
                    VpnKind::WireGuard => vpn::render_basic_wg_config(
                        &self.new_vpn_name,
                        &self.new_vpn_address,
                        &self.new_vpn_privkey,
                        &self.new_vpn_pubkey,
                        &self.new_vpn_gateway,
                        "0.0.0.0/0, ::/0",
                        "",
                    )
                    .map(|c| (format!("{id}.conf"), c)),
                    VpnKind::OpenVpn => vpn::render_basic_openvpn_config(
                        &self.new_vpn_name,
                        &self.new_vpn_gateway,
                        &self.new_vpn_port,
                        &self.new_vpn_proto,
                        "tun",
                    )
                    .map(|c| (format!("{id}.ovpn"), c)),
                    VpnKind::Ipsec => vpn::render_basic_ipsec_config(
                        &self.new_vpn_name,
                        "l2tp-ipsec",
                        &self.new_vpn_gateway,
                        &self.new_vpn_user,
                        &self.new_vpn_psk,
                    )
                    .map(|c| (format!("{id}.ipsec"), c)),
                };
                match res {
                    Ok((fname, content)) => {
                        let dir = Path::new(self.new_vpn_kind.config_dir());
                        if !self.apply_for_real {
                            self.vpn_status = format!("Dry run: write {}/{}", dir.display(), fname);
                        } else {
                            match vpn::write_vpn_file_secure(dir, &fname, &content) {
                                Ok(p) => {
                                    self.vpn_status = format!("{}: {}", tr!("Saved"), p.display());
                                    self.vpn_panel = VpnPanel::None;
                                    self.refresh_system();
                                }
                                Err(e) => self.vpn_status = format!("FAILED: {e}"),
                            }
                        }
                    }
                    Err(e) => self.vpn_status = format!("FAILED: {e}"),
                }
            }
        });
    }

    fn render_cert_picker(&mut self, ctx: &egui::Context, theme: &Theme) {
        if self.picker_target.is_none() {
            return;
        }
        let mut chosen: Option<String> = None;
        let mut cd: Option<PathBuf> = None;
        let mut close = false;
        egui::Window::new(tr!("Select Certificate"))
            .collapsible(false)
            .resizable(true)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let cur = self
                        .picker_dir
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    ui.label(RichText::new(cur).monospace().size(11.0).color(theme.muted));
                    if secondary_btn(ui, theme, "↑").clicked() {
                        if let Some(parent) = self.picker_dir.as_ref().and_then(|d| d.parent()) {
                            cd = Some(parent.to_path_buf());
                        }
                    }
                });
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        for (name, is_dir) in &self.picker_entries {
                            let icon = if *is_dir { "📁" } else { "📄" };
                            if ui
                                .selectable_label(false, format!("{icon} {name}"))
                                .clicked()
                            {
                                if let Some(ref base) = self.picker_dir {
                                    let p = base.join(name);
                                    if *is_dir {
                                        cd = Some(p);
                                    } else {
                                        chosen = Some(p.display().to_string());
                                    }
                                }
                            }
                        }
                    });
                if secondary_btn(ui, theme, tr!("Cancel")).clicked() {
                    close = true;
                }
            });
        if let Some(d) = cd {
            self.picker_dir = Some(d);
            self.load_picker_entries();
        }
        if let Some(p) = chosen {
            self.apply_picker_choice(p);
        } else if close {
            self.picker_target = None;
        }
    }
}

impl eframe::App for ConfigWindow {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let theme = Theme::for_mode(self.dark);
        apply_visuals(ui.ctx(), &theme);

        egui::Panel::left("sidebar")
            .exact_size(220.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme.sidebar)
                    .stroke(Stroke::new(1.0, theme.border))
                    .inner_margin(Margin::symmetric(10, 12)),
            )
            .show(ui, |ui| self.render_sidebar(ui, &theme));

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme.window))
            .show(ui, |ui| {
                self.render_header_bar(ui, &theme);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Frame::NONE
                            .inner_margin(Margin::symmetric(12, 10))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                match self.nav.clone() {
                                    Nav::Overview => self.render_overview(ui, &theme),
                                    Nav::Interface(nic) => {
                                        self.render_interface_detail(ui, &theme, &nic)
                                    }
                                    Nav::Vpn => self.render_vpn_page(ui, &theme),
                                }
                            });
                    });
            });

        self.render_cert_picker(ui.ctx(), &theme);

        if let Some(limit) = self.limit {
            if self.started.elapsed() >= limit {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
        }
    }
}

const WINDOW_ICON: &[u8] = include_bytes!("../../assets/networkmgr-64.rgba");

fn window_icon() -> egui::IconData {
    egui::IconData {
        rgba: WINDOW_ICON.to_vec(),
        width: 64,
        height: 64,
    }
}

fn parse_interface_arg(args: &[String]) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == "--interface")
        .map(|pair| pair[1].clone())
}

fn main() -> eframe::Result<()> {
    i18n::init();
    let args: Vec<String> = std::env::args().collect();
    let requested = parse_interface_arg(&args);
    let limit = std::env::var("SPIKE_SECONDS")
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .map(Duration::from_secs);
    let apply_for_real = args.iter().any(|arg| arg == "--apply");
    let dark = std::env::var("NETWORKMGR_THEME")
        .map(|v| !v.eq_ignore_ascii_case("light"))
        .unwrap_or(true);
    let page = std::env::var("NETWORKMGR_PAGE").unwrap_or_default();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([960.0, 640.0])
            .with_min_inner_size([820.0, 540.0])
            .with_icon(window_icon())
            .with_title(tr!("NetworkMgr configuration")),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "networkmgr-config-window",
        options,
        Box::new(move |_cc| {
            let mut window = ConfigWindow {
                limit,
                apply_for_real,
                dark,
                ..Default::default()
            };
            window.refresh_system();
            if let Some(nic) = requested {
                window.switch_nav(Nav::Interface(nic));
            } else {
                match page.as_str() {
                    "wire" => {
                        if let Some(first) =
                            window.interfaces.iter().find(|d| !d.is_wireless).cloned()
                        {
                            window.switch_nav(Nav::Interface(first.name));
                        }
                    }
                    "wireless" => {
                        if let Some(first) =
                            window.interfaces.iter().find(|d| d.is_wireless).cloned()
                        {
                            window.switch_nav(Nav::Interface(first.name));
                        }
                    }
                    "vpn" => window.switch_nav(Nav::Vpn),
                    _ => window.switch_nav(Nav::Overview),
                }
            }
            Ok(Box::new(window))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_argument_is_parsed() {
        let args: Vec<String> = ["config-window", "--interface", "vtnet0"]
            .iter()
            .map(|item| item.to_string())
            .collect();
        assert_eq!(parse_interface_arg(&args), Some("vtnet0".to_string()));
        assert_eq!(parse_interface_arg(&args[..1]), None);
    }

    #[test]
    fn dhcp_generates_ifconfig_and_slaac() {
        let mut window = ConfigWindow::default();
        window.apply_nic("em0");
        assert!(window.errors.is_empty(), "{:?}", window.errors);
        assert!(window.preview.contains("ifconfig_em0=DHCP"));
        assert!(window
            .preview
            .contains("ifconfig_em0_ipv6=inet6 accept_rtadv"));
        assert!(window.preview.contains("rtsold_enable=YES"));
    }

    #[test]
    fn static_without_gateway_preserves_defaultrouter() {
        let mut window = ConfigWindow::default();
        let form = window.forms.get_mut("em0").unwrap();
        form.method4 = Method4::Manual;
        form.ip = "192.0.2.77".to_string();
        form.gateway.clear();
        form.dns1 = "192.0.2.53".to_string();
        window.apply_nic("em0");
        assert!(window.errors.is_empty(), "{:?}", window.errors);
        assert!(window
            .preview
            .contains("ifconfig_em0=inet 192.0.2.77 netmask 255.255.255.0"));
        assert!(!window.preview.contains("defaultrouter"));
        assert!(!window.preview.contains("sysrc -x defaultrouter"));
    }

    #[test]
    fn invalid_input_and_static_routes_work() {
        let mut window = ConfigWindow::default();
        let form = window.forms.get_mut("em0").unwrap();
        form.method4 = Method4::Manual;
        form.ip = "192.0.2.999".to_string();
        window.apply_nic("em0");
        assert!(!window.errors.is_empty());

        let form = window.forms.get_mut("em0").unwrap();
        form.ip = "192.0.2.10".to_string();
        form.routes4.push(Ipv4Route {
            network: "10.8.0.0".to_string(),
            netmask: "255.255.255.0".to_string(),
            gateway: "192.0.2.1".to_string(),
        });
        window.apply_nic("em0");
        assert!(window.errors.is_empty(), "{:?}", window.errors);
        assert!(window
            .preview
            .contains("sysrc route_nm_em0_0=-net 10.8.0.0 192.0.2.1 255.255.255.0"));
    }

    #[test]
    fn themes_differ_in_accent_and_background() {
        let light = Theme::light();
        let dark = Theme::dark();
        assert_ne!(light.accent, dark.accent);
        assert_ne!(light.window, dark.window);
        assert!(!light.is_dark);
        assert!(dark.is_dark);
    }

    #[test]
    fn route_snapshot_drops_empty_sections_and_loopback() {
        let sample = "\
Routing tables

Internet:
Destination        Gateway            Flags     Netif Expire
default            192.168.122.1      UGS      vtnet0
127.0.0.1          link#2             UH          lo0
192.168.122.0/24   link#1             U        vtnet0
192.168.122.170    link#2             UHS         lo0

Internet6:
Destination                       Gateway                       Flags     Netif Expire
::1                               link#2                        UHS         lo0
fe80::1%lo0                       link#2                        UHS         lo0
ff02::%lo0/32                     link#2                        U           lo0
";
        let out = format_route_snapshot(sample);
        assert!(out.contains("Internet:"));
        assert!(out.contains("default"));
        assert!(out.contains("192.168.122.0/24"));
        assert!(!out.contains("127.0.0.1"));
        assert!(!out.contains("Internet6:"));
        assert!(!out.contains("lo0"));
    }
}
