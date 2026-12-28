# Fernruf

**你的服务器。你的密钥。你的基础设施。**

面向系统管理员、开发者和自托管爱好者的轻量级、本地优先 SSH 客户端与服务器管理应用。

[English](README.md) · [Русский](README.ru.md) · [Deutsch](README.de.md) · [安全性](SECURITY.md) · [加密同步](SYNC.md) · [更新日志](CHANGELOG.md) · [网站](https://dimadr.github.io/fernruf-site/zh.html)

在一个桌面应用中集成 SSH 终端、实时服务器指标、历史图表和双面板 SFTP 文件管理器。基于系统 **OpenSSH**，而非专有连接服务。**macOS**、**Windows** 与 **Linux** 拥有完全一致的核心功能。

## 下载

| 平台 | 安装包 | 系统要求 | 使用方式与校验 |
| --- | --- | --- | --- |
| **macOS** | [Fernruf_0.9.1_aarch64.dmg](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_aarch64.dmg) | macOS 13+ · Apple Silicon (ARM64) | 打开映像并将 Fernruf 拖入“应用程序” · [发行说明](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) |
| **Windows** | [安装程序 (.exe)](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_x64-setup.exe) · [便携版 ZIP](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_x64-portable.zip) · [独立版 (`Fernruf.exe`)](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf.exe) | Windows 10/11 · x64 | 运行 NSIS 安装程序、解压便携版 ZIP 或运行 `Fernruf.exe` · [发行说明](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) |
| **Linux** | [AppImage](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_amd64.AppImage) · [DEB](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_amd64.deb) | Debian 13 / Ubuntu 26.04 Desktop · x86-64 | `chmod +x` 后运行 AppImage 或执行 `sudo apt install ./Fernruf_0.9.1_amd64.deb` · [发行说明](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) |

> [!NOTE]
> **Fernruf 0.9.1 正式发布** · macOS · Windows · Linux · [SHA256SUMS](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS)。
> Fernruf 使用系统 OpenSSH。macOS 应用采用 ad-hoc 签名且未经 Apple 公证；Windows 二进制文件未签名。**Linux 测试说明：** 休眠与唤醒过程中的 App Lock 行为仍需在物理 x86-64 硬件上验证。

### 验证下载文件

下载 [SHA256SUMS](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS)，并在下载目录计算本地 SHA-256 校验值进行比对（如有需要请替换为对应文件名）：

- **macOS:** `shasum -a 256 Fernruf_0.9.1_aarch64.dmg`
- **Windows PowerShell:** `Get-FileHash -Algorithm SHA256 .\Fernruf_0.9.1_x64-setup.exe`
- **Linux:** `sha256sum Fernruf_0.9.1_amd64.AppImage`

## 界面截图

![Fernruf 仪表板上的九张紧凑型服务器卡片](https://raw.githubusercontent.com/dimadr/fernruf-site/main/assets/dashboard.webp)

*英文界面 · AI 生成的示意图，使用示例服务器*

## 目录

- [为什么选择 Fernruf？](#为什么选择-fernruf)
- [功能](#功能)
- [近期版本亮点](#近期版本亮点)
- [安全性与数据所有权](#安全性与数据所有权)
- [架构](#架构)
- [与其他 SSH 工具的定位比较](#与其他-ssh-工具的定位比较)
- [安装与开发](#安装与开发)
- [开发路线图](#开发路线图)
- [支持与反馈](#支持与反馈)
- [许可证与项目状态](#许可证与项目状态)

## 为什么选择 Fernruf？

- **本地优先。** 直接从自己的计算机管理服务器，无需部署管理网关。
- **沿用现有 SSH 配置。** 启动时根据 `~/.ssh/config` 及支持的 `Include` 文件中的显式别名生成服务器列表。收藏和分组与别名关联；新建 SSH/SFTP 连接直接使用当前 OpenSSH 配置、身份凭据和主机信任文件。
- **无需注册或厂商云服务。** 可选同步功能使用你自己的 SFTP 存储。
- **无应用遥测。** 架构不包含由开发者运营的分析或同步服务。
- **免费设计原则。** 核心功能不设订阅或付费限制。
- **轻量级桌面应用。** Rust 和 Tauri 使用系统自带的 WebView，无需捆绑完整的 Chromium 运行时。

## 功能

| 模块 | 功能 |
| --- | --- |
| **主机** | 从 OpenSSH 配置中发现别名；显示连接状态；通过本地 SSH agent 解锁加密密钥 |
| **终端** | 使用真正的 PTY 和 `xterm.js` 运行交互式 SSH 会话；遵循 SSH 配置中的端口转发（后台探测和 SFTP 禁用）；关闭标签页不会阻塞窗口或影响其他会话 |
| **工作区** | 每个工作区最多四个终端窗口，上方一排三个、下方为当前活动窗口；侧边栏任意服务器可拖入工作区打开会话；侧边栏列出所有已打开会话并支持跨工作区拖放移动 |
| **本地终端** | `+ Terminal` 打开用户登录 shell；本地与 SSH 标签页共用标签栏及 App Lock 机制 |
| **仪表板** | 自动监控受支持远程系统的 CPU、内存和磁盘使用情况；左侧选择服务器后右侧显示详情，解锁前后均可用 |
| **分组** | 支持嵌套分组的创建、重命名、删除及拖放；删除分组不删除服务器或 SSH 配置；重启后恢复结构 |
| **收藏与搜索** | 左侧面板提供收藏区；支持按别名、地址、用户名和分组搜索，不修改源数据 |
| **SSH 标签页** | 最多 12 个独立会话；切换标签页不中断连接；各自保留回滚缓冲区；显示连接状态、重命名、关闭确认；保留端口转发并提示占用端口 |
| **历史记录** | 本地 SQLite 存储与历史指标图表 |
| **SFTP** | 本地/远程双面板文件浏览器；排序、隐藏文件、多选、拖放、文件/目录传输、进度、速度、取消、重命名、创建和删除 |
| **安全机制** | 覆盖与删除确认、传输文件分阶段发布，以及严格的 SSH 主机密钥验证（未知主机确认指纹，变更密钥拒绝连接） |
| **窗口** | 初始尺寸适配四张卡片 (2×2)；重启后恢复窗口大小，并根据缩放比例限制在屏幕可用区域内 |
| **同步** | 可选的加密 SFTP 同步，覆盖主机别名、分组元数据及选定设置；支持冲突处理和显式删除记录 |
| **备份** | 显式加密 `.fernbackup` 导出和导入（配置、设置及工作区布局），支持预览以及从旧备份恢复 SSH 配置与密钥 |
| **App Lock** | 全平台支持可选 6 位 PIN（macOS 另支持 Touch ID）；启动时、系统锁屏或睡眠/唤醒时及空闲 1–30 分钟自动锁定；侧边栏或 `Cmd+L` / `Ctrl+L` 手动锁定；失败后递增延迟；后端强制锁定 |
| **外观** | 浅色和深色主题；俄语、英语、德语和简体中文界面；支持自定义界面颜色并保持对比度，可恢复默认 |
| **新建 SSH 主机** | 向 `~/.ssh/config` 添加条目：别名、主机名、用户名、端口、SSH agent、现有密钥、`ssh-keygen` 生成 Ed25519 或密码认证；预览、备份并测试连接 |
| **工作区域** | 隐藏监控时终端占满区域；启用监控时可通过分隔条调整比例（自动记忆）；支持最大化、还原和折叠 |

> 监控功能取决于远程主机可用命令。SFTP 存在已记录的实现限制；符号链接不会作为普通文件复制。

## 近期版本亮点

### [v0.9.1](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1)

Fernruf 0.9.1 在 macOS、Windows 和 Linux 上将服务器卡片的高度统一为 205 像素。收到监控数据时，按钮和 CPU、内存、磁盘用量条的位置保持不变。

“自动”开关位于服务器地址旁，“解锁”按钮位于状态旁。将鼠标悬停在“需要密码”上即可查看说明。可在卡片内滚动查看较长的名称和消息。

### v0.9.0

- **跨平台版本同步。** **macOS**、**Windows** 与 **Linux** 统一至同一 `0.9.0` 版本号，三大平台提供一致的核心功能。
- **Linux 桌面安装包。** 为 Debian 13 与 Ubuntu 26.04 (x86-64) 提供正式 `AppImage` 与 `.deb` 安装包，支持匹配主题的控件样式、突出显示危险操作，并提供本地化的 SSH 恢复启动警告（恢复未完成前 SSH 保持阻止）。
- **德语界面。** 对齐三大平台的德语翻译并适配平台专属提示（macOS Keychain、Windows Credential Manager）。在设置中选择 **Deutsch**，Fernruf 会在当前设备上记住您的选择。

### v0.8.6 RC

- 在受支持的 OpenSSH 服务器上提高 SFTP 重命名的安全性，改进中断传输恢复、备份与同步可靠性，加强 App Lock、SSH 进程清理及 macOS 打包检查。
- AST-01、AST-10 和 R-02 已在 macOS 27.3 上通过隔离测试 APP 的原生验收，发行版代码保持不变。Astra 的全部 16 项问题均已关闭。参见[更新日志](CHANGELOG.md)。

#### v0.8.5

- 支持恢复中断的旧版 SSH 备份还原操作与 SFTP 上传。
- 提高 SSH 配置写入安全性，保留 Fernruf 创建的最近十份备份。
- App Lock 重试延迟在重启后继续生效。
- 修复工作区、同步与翻译问题；更新依赖项。
- 最低支持 macOS 13.0；Apple Silicon 构建已验证。参见[更新日志](CHANGELOG.md)。

#### v0.8.3

- **密码认证。** 新建 SSH 主机对话框新增第四种方式：`~/.ssh/config` 仅允许 `password` 和 `keyboard-interactive`，连接时由 OpenSSH 在终端中提示密码。Fernruf 不存储、记录、同步或通过参数/环境变量传递密码。
- **后台操作与密码。** 监控和 SFTP 无交互终端，无法输入密码；此类服务器显示“需要密码”并跳过轮询。密钥和 SSH agent 方式保持不变。
- **SSH 错误。** 根据 OpenSSH 错误文本区分超时、拒绝连接、网络不可达、DNS 失败、认证失败、未知主机密钥、密钥变更等错误，并在可关闭的对话框中显示本地化说明和技术原文。
- **品牌图标。** Fernruf 启用独立应用图标。

#### v0.7.1

- **终端稳定性。** 关闭标签页在后台线程终止会话并清理输出，不再阻塞窗口。
- **本地终端。** `+ Terminal` 可打开当前用户登录 shell；App Lock 停止本地和 SSH 终端进程并保留布局。
- **工作区域。** 调整尺寸时自适应 `xterm.js` 与 PTY，不影响连接。
- **新建 SSH 主机。** 可选口令仅通过 PTY 传给 `ssh-keygen`；不覆盖现有密钥、别名或符号链接配置。
- **界面语言与侧边栏颜色。** 语言切换立即生效并保存在本地；自定义颜色保证至少 4.5 对比度。
- **为 0.8 做准备。** 终端面板与工作区域拆分为独立组件。

## 安全性与数据所有权

Fernruf 使用系统 OpenSSH 及其信任模型。用户通过 OpenSSH 配置掌控连接参数；应用不会静默信任未知主机密钥，也不要求修改远程 `sshd` 配置。

- **密码认证：** 仅通过系统 OpenSSH 在终端完成。任何输入框、参数、环境变量、日志、同步或备份均不保存密码。监控和 SFTP 会明确提示不支持密码认证。
- **加密同步：** 默认禁用。使用 **Argon2id** 派生密钥及 **XChaCha20-Poly1305** 认证加密，存储于用户自己的 SFTP 服务器上。服务器仅可观察文件大小、更新时间等元数据。
- **同步排除项：** SSH 私钥、公钥、密码、密钥口令、SSH 配置、`known_hosts`、终端内容及监控历史均不参与自动同步。
- **备份：** 加密 `.fernbackup` 包含配置记录、设置和工作区布局。旧备份仍支持恢复 SSH 配置与密钥，提供预览、覆盖确认、分阶段写入、恢复日志及回滚。
- **App Lock：** 可选功能，凭据保存在操作系统的本地凭据库中（macOS Keychain、Windows 凭据管理器或 Linux Secret Service）。其中仅存储随机盐值和 Argon2id 验证值（不存 PIN）；macOS 上的 Touch ID 使用 `LocalAuthentication`。Rust 后端强制锁定、清除缓存密钥和终端缓冲区、停止终端进程及端口转发（已开始的 SFTP 传输继续）。忘记 PIN 时请在系统凭据库（例如 macOS 的“钥匙串访问”）中删除 `com.dimadr.sshmanager.applock`。

> [!IMPORTANT]
> 启用同步前，请阅读完整的[安全模型](SECURITY.md)和[同步规范](SYNC.md)。请保留独立备份。本地数据库不会使用同步口令加密。

## 架构

```text
Desktop UI — SvelteKit / TypeScript / xterm.js
             |
      Tauri IPC boundary
             |
          Rust core
     /       |        \
  OpenSSH   SQLite    encrypted sync container
     |                  |
SSH / SFTP          user-owned SFTP storage
```

| 层级 | 技术 / 职责 |
| --- | --- |
| **运行时与后端** | Tauri 2 与 Rust — 桌面运行时、进程生命周期和后端访问控制 |
| **界面与终端** | SvelteKit、Svelte 5、TypeScript、`xterm.js` 与 `portable-pty` |
| **UI 与本地化** | `shadcn-svelte` Button/Dialog 组件与语义化颜色变量；统一文本目录 (`src/lib/i18n/messages.ts`) 支持 4 种语言 |
| **传输与信任** | 系统 OpenSSH — 连接传输和主机密钥验证 |
| **本地存储** | SQLite — 本地设置和监控历史 |
| **加密** | `RustCrypto` — 认证加密同步容器 (`Argon2id` + `XChaCha20-Poly1305`) |

## 与其他 SSH 工具的定位比较

以下比较依据截至 `2026-12-01` 的官方文档（非安全性排名或功能优劣断言）：

| 项目 | 主要方式 | 主要特点 |
| --- | --- | --- |
| [**Fernruf**](https://dimadr.github.io/fernruf-site/zh.html) | 使用系统 OpenSSH 的本地桌面应用 | 集成监控、历史记录和双面板 SFTP；支持在用户自己的存储上进行可选加密同步 |
| [Termius](https://www.termius.com/pricing) | 跨平台 SSH 客户端，含本地与订阅功能 | 主机管理、SSH/SFTP 及跨设备同步 |
| [Tabby](https://tabby.sh/about/features) | 可扩展的跨平台终端 | SSH、本地 shell、串口连接、标签页、分屏和插件 |
| [OmnySSH](https://github.com/timhartmann7/omnyssh) | 基于 Rust 的 GUI/TUI 服务器管理器 | 实时监控、SSH 终端、双面板 SFTP 和管理工具 |
| [Termix](https://github.com/Termix-SSH/Termix) | 基于插件的自托管服务器管理平台 | SSH、文件管理、指标监控、远程桌面及其他插件 |

## 安装与开发

### 平台说明

三大平台均提供一致的 Fernruf 核心功能，并使用系统 OpenSSH：

- **macOS：** 需 Apple Silicon 与 macOS 13+。打开 `Fernruf_0.9.1_aarch64.dmg` 并将 Fernruf 拖入“应用程序”。应用采用 ad-hoc 签名，未公证，首次启动可能触发 Gatekeeper 提示。
- **Windows：** 需 Windows 10/11 x64。可使用 NSIS 安装程序（`Fernruf_0.9.1_x64-setup.exe`）、解压便携版 ZIP（`Fernruf_0.9.1_x64-portable.zip`）或直接运行独立版 `Fernruf.exe`（与压缩包内相同）。二进制文件均未签名，首次运行可能提示 SmartScreen 警告。源码见 [`windows-foundation` 分支](https://github.com/dimadr/Fernruf/tree/windows-foundation)。
- **Linux：** 面向 Debian 13 / Ubuntu 26.04 Desktop (x86-64)。可通过 `sudo apt install ./Fernruf_0.9.1_amd64.deb` 安装 DEB 包，或运行 `chmod +x Fernruf_0.9.1_amd64.AppImage && ./Fernruf_0.9.1_amd64.AppImage`。休眠与唤醒过程中的 App Lock 行为仍需在物理 x86-64 硬件上验证。源码见 [`linux-port` 分支](https://github.com/dimadr/Fernruf/tree/linux-port)。

> [!WARNING]
> **SFTP 文件覆盖限制：** 现有远程文件不得超过 `32 MiB`，发布替换期间该文件名暂时不可用。中断的传输可通过恢复日志与钥匙串密钥在原始 Mac 上恢复。详见 [SECURITY.md](SECURITY.md)。

### 从源码构建

需安装 Rust、Node.js/npm、OpenSSH 及 [Tauri 平台依赖项](https://v2.tauri.app/start/prerequisites/)。macOS 另需 Xcode 命令行工具。

```sh
git clone https://github.com/dimadr/Fernruf.git
cd Fernruf
npm ci
npm run tauri dev
```

构建并验证 macOS 磁盘映像：

```sh
npm run tauri build -- --bundles app
npm run package:macos
```

运行前端与后端检查：

```sh
npm run check
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
node --test tests/*.test.mjs
```

> 保留包标识符 `com.dimadr.sshmanager` 和 Cargo crate 名称以兼容现有本地数据及构建配置。

## 开发路线图

| 版本 | 里程碑 | 状态 |
| --- | --- | --- |
| `0.6.1` | 修复同步可靠性和安全性问题 | 已完成 |
| `0.6.2` | 离线加密导出/导入；可选 SSH 密钥；20+ 字符口令；更名为 Fernruf | 已完成 |
| `0.6.3` | App Lock (6 位 PIN 与 Touch ID)；自动/手动锁定；后端限制；清除敏感缓存 | 已完成 |
| `0.7.0` | 支持拖放的嵌套分组、收藏与搜索、独立 SSH 标签页 | 已完成 |
| `0.7.1` | 终端稳定性、本地终端标签页、可调整工作区、新建主机对话框、多语言、侧边栏颜色 | 已完成 |
| `0.7.2` | 公共 Button/Dialog 组件、全局颜色、侧边栏修复、SSH 标签页指纹确认 | 已完成 |
| `0.8.0` | 工作区支持最多四个终端窗口；会话跨工作区拖放 | 已完成 |
| `0.8.2` | 加强 App Lock、SSH 主机密钥确认、同步与备份安全性 | 已完成 |
| `0.8.3` | 系统 OpenSSH 密码认证、SSH 错误分类对话框、品牌图标 | 已完成 |
| `0.8.4` | 最新 SSH 配置解析、修复 FR-013、更安全的 SFTP 覆盖 | 已完成 |
| `0.8.5 RC` | SSH 文件事务式恢复、SFTP 恢复、FSAL-1.0、首个 macOS ARM64 公开版本 | 已发布 |
| **`0.8.6 RC`** | SFTP 重命名安全性、备份/同步可靠性、App Lock 及 SSH 进程修复 (macOS ARM64, Windows x64) | 已发布 |
| **`0.9.0`** | **macOS · Windows · Linux · Deutsch**（跨平台功能与版本同步） | **已发布** |
| **`0.9.1`** | 紧凑型服务器卡片 · macOS · Windows · Linux | **已发布** |
| `1.0` | 独立安全审计、稳定性完善及首个跨平台稳定版本 | 已规划 |

## 支持与反馈

Fernruf 免费提供，按 **AS IS**（“现状”）条件交付，不提供个别技术支持。请通过 [GitHub Issues](https://github.com/dimadr/Fernruf/issues/new/choose) 提交可复现的缺陷与功能建议。报告漏洞前请阅读 [SECURITY.md](SECURITY.md)，切勿公开凭据或私有配置。

## 许可证与项目状态

Fernruf 是依据 [Fernruf Source Available License 1.0 (FSAL-1.0)](LICENSE)（[俄语译本](LICENSE.ru.md)）发布的免费、源代码可获取软件。允许个人和商业使用、内部修改以及免费分发未经修改的副本。销售、分发修改版本或在其他产品中复用代码须事先获得著作权人书面授权。

项目目前处于预发行阶段，请保留独立备份并在关键基础设施中使用前做好评估。

- **第三方依赖许可证：** [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md)
- **项目网站：** [dimadr.github.io/fernruf-site/](https://dimadr.github.io/fernruf-site/zh.html)
- **维护者：** [dimadr](https://github.com/dimadr)