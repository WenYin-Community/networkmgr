# NetworkMgr 0.3.0

**同步上游主线核心特性，并重设计高信息密度配置窗口。** 本版补齐默认 SLAAC、Unmanaged 接口管理、静态路由、多协议 VPN（WireGuard / OpenVPN / IPsec-L2TP）与 10 种语言翻译。

## 下载

| 架构 | 文件 |
|---|---|
| FreeBSD 15 amd64 | `networkmgr-rust-0.3.0-amd64.pkg` |

> aarch64 暂未发布：arm64 runner 上跑 FreeBSD 虚拟机容易超时，需要时可通过 `workflow_dispatch` 的 `arch=aarch64` 单独补包。

## 这版改了什么

### 1. 同步上游主线核心特性

- **默认 SLAAC**：`networkmgr-devd` 为新声明的有线/无线接口默认写入 `ifconfig_<nic>_ipv6=inet6 accept_rtadv`，且不覆盖已有配置。
- **Unmanaged 接口管理**：支持 `networkmgr_ignore_interfaces`、`apply-config --set-managed <nic> <true|false>`，并在 `devd`、`dump-state` 与托盘菜单中统一过滤已忽略接口。
- **静态 IPv4 默认网关保护**：静态 IPv4 未填写网关时保留现有 `defaultrouter`，不再误删默认路由。
- **IPv4 / IPv6 静态路由**：支持按接口持久化到 `/usr/local/etc/networkmgr/routes/<nic>.routes`（`0600 root:wheel`）并生成 `rc.conf` `route_nm_*` 规则，以及 `apply-config --route4` / `--route6`。
- **离线 Wi-Fi 列表回退**：`wpa_cli` 不可用时回退解析 `/etc/wpa_supplicant.conf` 中的已保存网络。
- **多协议 VPN**：新增 WireGuard / OpenVPN / IPsec-L2TP 隧道发现、状态展示、启停、基础配置生成、OpenVPN 危险指令净化导入与防路径穿越/拒软链安全写盘。

### 2. 高信息密度配置窗口重设计

- 采用 **960×640 三区布局**：220px 左侧实时状态导航栏 + 42px 顶部动作栏 + 100% 全宽自适应卡片工作区。
- **网络总览页**：4 列等高 KPI 摘要卡片、5 列双行活动连接与接口总表（含快捷 `[配置]`、`[忽略]` / `[管理]` 按钮），以及过滤 loopback 与空协议段的 `netstat -rn` 路由快照。
- **网卡详情页**：4 列运行态摘要、自动预填双栏 IPv4/IPv6 表单、IPv4/IPv6 静态路由快添表（带左对齐列标签），无线网卡专属 Wi-Fi 凭据卡补齐 EAP-TLS 完整证书/私钥与密钥密码选择。
- **VPN 中心**：展示后端检测状态、隧道配置表、安全文件导入浏览器与新建隧道表单。
- 保留明暗两套高对比主题与默认 dry-run 安全校验。

### 3. 托盘联动与多语言同步

- 托盘菜单过滤 unmanaged 网卡，新增 `Settings` 入口以及 OpenVPN / IPsec-L2TP 启停项。
- 翻译扩展至 **10 种语言**：引入 `es`、`it_IT`、`pl`、`zh_TW`，并补齐 `zh_CN` 与 `zh_TW` 的全部 Rust UI 词条。

## 安装 / 升级

```sh
sudo pkg add -f ./networkmgr-rust-0.3.0-amd64.pkg
```

卸载：`sudo pkg delete -y networkmgr-rust`。

## 已知限制

- 无线扫描/连接依赖 wpa socket 的组权限（`ctrl_interface_group=wheel`）；如从更早版本升级，请确认已执行 `sudo apply-config --fix-wpa-ctrl` 并重启 `wpa_supplicant`。
- 真实 EAP 认证仍需企业级 AP + FreeRADIUS（`docs/TESTING_ENTERPRISE_WPA.md`）。
- 尚未进入 FreeBSD port。
