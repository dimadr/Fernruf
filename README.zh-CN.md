# Fernruf

## 下载 · 0.8.6 RC

| 平台 | 下载 | 发布说明 |
| --- | --- | --- |
| macOS 13+ · ARM64 | [DMG](https://github.com/dimadr/Fernruf/releases/download/v0.8.6-rc/Fernruf_0.8.6_aarch64.dmg) | [说明](https://github.com/dimadr/Fernruf/releases/tag/v0.8.6-rc) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.8.6-rc/SHA256SUMS) |
| Windows 11 · x64 | [安装包 EXE](https://github.com/dimadr/Fernruf/releases/download/v0.8.6-rc-windows/Fernruf_0.8.6_x64-setup.exe) · [便携版 ZIP](https://github.com/dimadr/Fernruf/releases/download/v0.8.6-rc-windows/Fernruf_0.8.6_x64-portable.zip) | [说明](https://github.com/dimadr/Fernruf/releases/tag/v0.8.6-rc-windows) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.8.6-rc-windows/SHA256SUMS.release) |

免费 · FSAL-1.0 · 预发行版

<sub>macOS：ad-hoc 签名，未经公证。Windows：未经代码签名。</sub>

**你的服务器。你的密钥。你的基础设施。**

面向系统管理员、开发者和自托管爱好者的轻量级、本地优先 SSH 客户端与服务器管理应用。

在一个桌面应用中集成 SSH 终端、实时服务器指标、历史图表和双面板 SFTP 文件管理器。基于系统 OpenSSH，而非专有连接服务。

[English](README.md) · [Русский](README.ru.md) · [安全性](SECURITY.md) · [加密同步](SYNC.md) · [更新日志](CHANGELOG.md) · [发行版本](https://github.com/dimadr/Fernruf/releases)

![版本](https://img.shields.io/badge/version-0.8.6%20RC-477a68)
![状态](https://img.shields.io/badge/status-pre--release-777777)
![平台](https://img.shields.io/badge/macOS%20ARM64%20%7C%20Windows%20x64-555555)
![SSH](https://img.shields.io/badge/SSH-OpenSSH-477a68)

> **v0.8.6 RC** — 支持 Apple Silicon (ARM64) 和 macOS 13 或更高版本。[变更与原生验收结果](CHANGELOG.md)。

## 界面截图

![macOS 上的 Fernruf 仪表板](https://raw.githubusercontent.com/dimadr/fernruf-site/main/assets/dashboard.webp)

## 为什么选择 Fernruf？

- **本地优先。** 直接从自己的计算机管理服务器，无需部署管理网关。
- **沿用现有 SSH 配置。** 启动时，Fernruf 根据 `~/.ssh/config` 及其支持的 Include 文件中的显式主机别名生成服务器列表。收藏和分组与这些别名关联。每次新建 SSH 或 SFTP 连接时，均使用当前 OpenSSH 配置、已配置的身份凭据和主机信任文件。
- **无需强制注册或使用厂商云服务。** 可选同步功能使用自己的 SFTP 存储。
- **无应用遥测。** 应用架构不包含由开发者运营的分析或同步服务。
- **以免费为设计原则。** 项目旨在免费提供核心功能，不设置订阅要求或付费功能限制。
- **轻量级桌面应用。** Rust 和 Tauri 使用操作系统自带的 WebView，无需捆绑完整的 Chromium 运行时。

## 功能

| 模块 | 功能 |
| --- | --- |
| 主机 | 从 OpenSSH 配置中发现别名；显示连接状态；通过本地 SSH agent 解锁加密密钥 |
| 终端 | 使用真正的伪终端 (PTY) 和 xterm.js 运行交互式 SSH 会话；遵循用户 SSH 配置中的端口转发设置，而后台探测和 SFTP 禁用端口转发；关闭标签页不会阻塞窗口，其他会话继续运行 |
| 工作区 | 每个工作区最多容纳四个终端窗口，上方一排三个，下方为当前活动窗口；可将侧边栏中的任意服务器拖入工作区以打开会话；侧边栏列出所有工作区中的已打开会话，可通过拖放将会话移动到其他工作区，无需重新连接 |
| 本地终端 | `+ Terminal` 打开用户的登录 shell，无需连接服务器；本地终端和 SSH 标签页共用标签栏及 App Lock 锁定机制 |
| 仪表板 | 自动监控受支持的远程系统，包括 CPU、内存和磁盘使用情况；在左侧面板选择服务器后，右侧显示相应内容，App Lock 解锁前后均支持此操作 |
| 分组 | 支持嵌套分组的创建、重命名、删除及拖放；删除分组不会删除其中的服务器或 SSH 配置；重启应用后恢复分组结构 |
| 收藏和搜索 | 左侧面板提供收藏区域；支持按别名、地址、用户名和分组搜索，不修改源数据 |
| SSH 标签页 | 最多 12 个独立会话；切换标签页和界面导航不会终止会话；每个标签页保留独立的终端回滚缓冲区；支持连接状态显示、重命名和关闭确认；保留用户 SSH 配置中的端口转发，并报告被占用的本地端口 |
| 历史记录 | 本地 SQLite 存储及历史指标图表 |
| SFTP | 本地/远程双面板文件浏览器；支持排序、隐藏文件、多选、拖放、文件和目录传输、进度、速度、取消、重命名、创建及删除 |
| 安全机制 | 文件覆盖和删除确认、传输文件的分阶段发布，以及严格的 SSH 主机密钥验证：未知主机须明确确认指纹，已变更的主机密钥则被拒绝 |
| 窗口 | 初始尺寸可容纳四张服务器卡片 (2×2)；重启后恢复用户设定的窗口大小，并根据缩放比例限制在屏幕可用工作区域内 |
| 同步 | 可选的加密 SFTP 同步，涵盖主机别名、分组元数据和选定的设置；支持冲突处理和显式删除记录 |
| 备份 | 显式执行加密的 `.fernbackup` 导出和导入，包含配置记录、设置及工作区布局；支持预览，以及从早期备份中恢复 SSH 配置与密钥 |
| App Lock | 可选的六位数字 PIN 和 Touch ID；支持启动时、macOS 锁屏后、睡眠/唤醒时及空闲 1–30 分钟后的自动锁定；可通过侧边栏或 `Cmd+L` 手动锁定；连续失败后逐步增加重试延迟；锁定状态由后端强制执行 |
| 外观 | 浅色和深色主题；俄语、英语、德语和简体中文界面；支持自定义界面颜色，保持文本对比度，并可恢复默认设置 |
| 新建 SSH 主机 | 通过对话框向 `~/.ssh/config` 添加条目：别名、主机名、用户名、端口、SSH agent、现有密钥、通过系统 `ssh-keygen` 生成的新 Ed25519 密钥或密码认证；支持配置预览、追加前备份及连接测试 |
| 工作区域 | 隐藏监控时，终端占满工作区域；启用监控时可通过分隔条调整比例，重启应用后保留；支持最大化、还原和折叠 |

监控功能取决于远程主机上可用的命令。SFTP 存在已记录的实现限制；符号链接不会作为普通文件进行复制。

### 0.8.6 RC 版的变更

- 在受支持的 OpenSSH 服务器上提高 SFTP 重命名的安全性，改进中断传输恢复、备份和同步的可靠性，加强 App Lock、SSH 进程清理及 macOS 打包检查。
- AST-01、AST-10 和 R-02 已在 macOS 27.3 上通过隔离测试 APP 的原生验收，发行版产品代码保持不变。根据验收结果，Astra 的全部 16 项问题均已关闭。参见[更新日志](CHANGELOG.md)。

### 0.8.5 版的变更

- 支持恢复中断的旧版 SSH 备份还原操作和 SFTP 上传。
- 提高 SSH 配置写入的安全性，并保留 Fernruf 创建的最近十份配置备份。
- App Lock 的重试延迟在重启后仍然有效。
- 修复工作区、同步和翻译相关问题；更新依赖项。
- 最低支持 macOS 13.0；Apple Silicon 构建版本已通过验证。参见[更新日志](CHANGELOG.md)。

### 0.8.3 版的变更

- **密码认证。** 新建 SSH 主机对话框增加了第四种认证方式。`~/.ssh/config` 中的相应条目只允许 `password` 和 `keyboard-interactive` 认证；建立连接时，由 OpenSSH 在 SSH 终端中提示输入密码。Fernruf 不提供密码输入字段：密码不会保存在 SSH 配置或本地数据库中，不会写入日志或终端历史，不会进入同步数据或备份，也不会通过进程参数或环境变量传递。严格的主机密钥检查和指纹确认机制保持不变。
- **后台操作与密码认证。** 监控和 SFTP 不使用交互式终端，无法输入密码。此类服务器显示“需要密码”，不进行监控轮询；SFTP 面板会提示不支持密码认证。后台命令不会等待输入密码。密钥及 SSH agent 认证方式保持不变。
- **SSH 错误。** 过去，无法连接的服务器被报告为无法验证主机密钥，错误信息显示在侧边栏底部且无法关闭。现在根据 OpenSSH 的错误文本区分连接超时、连接被拒绝、网络不可达、DNS 解析失败、认证失败、未知服务器密钥、服务器密钥变更及其他 SSH 错误。错误对话框显示当前界面语言的说明和技术原文，并可关闭。主机密钥检查未被放宽。
- **品牌图标。** Fernruf 使用独立的应用图标。

### 0.7.1 版的变更

- **终端稳定性。** 关闭标签页（包括仍有未读输出的标签页）不再阻塞窗口：会话在后台线程中终止，处理待接收的输出，并在不额外等待宽限期的情况下停止子进程。向停止读取输入的 shell 写入数据时会超时，而非挂起。其他标签页（包括同一服务器上的第二个会话）继续运行；本地转发端口被占用时会报告错误而不阻塞。关闭确认对话框在应用界面内部渲染，在两种主题下均清晰可读。
- **本地终端。** `+ SSH` 旁的 `+ Terminal` 可打开当前用户的登录 shell。App Lock 会停止本地和 SSH 终端进程，并保留其工作区布局。
- **工作区域。** 调整尺寸时，xterm.js 和 PTY 会适配新尺寸，连接本身不受影响。
- **新建 SSH 主机。** 新密钥的可选口令通过伪终端传给 `ssh-keygen`，不会出现在进程参数、环境变量、日志或同步数据中。不会覆盖现有密钥、已有别名或通过符号链接指向的配置文件；未知服务器的主机密钥只有在确认后才会被接受。不修改远程服务器上的任何内容。
- **界面语言。** 在设置中选择语言后立即生效，并保存在当前设备。终端输出、服务器名称和文件名称不会被翻译。
- **侧边栏颜色。** 可通过颜色选择器或 HEX 值指定任意颜色；根据所选颜色计算文本色调，以保持至少 4.5:1 的对比度。
- **为 0.8 版做准备。** 终端面板和工作区域采用独立组件；拆分终端时复用工作区域中的终端插槽。

## 安全性与数据所有权

Fernruf 使用系统 OpenSSH 可执行文件及其信任模型。用户通过 OpenSSH 配置掌控 SSH 连接参数；应用不会静默信任未知主机密钥，也不要求修改远程 sshd 配置。

**密码认证仅通过系统 OpenSSH 完成。** 对于使用密码方式创建的配置条目，`ssh` 本身会在终端中提示输入密码。应用本身不接收或索取密码：密码不保存在输入字段、命令参数、环境变量、日志、同步数据或备份中。监控和 SFTP 无法对此类条目进行认证，并会明确提示；不会为了支持这些功能而保存密码。

可选同步功能使用 **Argon2id** 派生密钥，并使用 **XChaCha20-Poly1305** 进行认证加密。服务器保存加密的设置容器，但仍可观察到文件大小、更新时间等元数据。

**SSH 私钥、公钥、密码、密钥口令、SSH 配置、known_hosts、终端内容和监控历史均不参与自动同步。**

加密的 `.fernbackup` 包含配置记录、设置和工作区布局。应用导入的布局需要确认，恢复的标签页等待用户手动启动。早期备份仍可用于恢复 SSH 配置和密钥，支持预览、覆盖确认、分阶段写入、恢复日志及回滚。导入和导出使用系统原生文件对话框，并记住上次使用的目录。

同步功能默认禁用。请选择已配置的 SSH 别名作为 SFTP 目标。每次连接时均由 OpenSSH 提供地址、端口和用户名。禁用同步不会影响本地 SSH、监控或 SFTP 功能。本地数据库不会使用同步口令加密。

App Lock 为可选功能，其数据仅保存在当前 Mac 上。钥匙串保存随机盐值和 Argon2id 验证值，而非 PIN 本身；Touch ID 通过 macOS LocalAuthentication 进行验证。Rust 后端掌控锁定状态，在锁定期间拒绝敏感命令，包括终端输入、新建 SFTP 操作、密钥解锁、同步和备份。锁定时会清除缓存的同步及备份密钥信息、清空终端缓冲区，并停止 Fernruf 的终端进程及其 SSH 端口转发。工作区和布局仍然保留，解锁后可手动启动终端。已经开始的 SFTP 传输会继续执行。如果无法读取钥匙串，App Lock 将保持锁定，并提供重试选项。PIN 验证值不会进入同步数据或 `.fernbackup` 归档。忘记 PIN 后无法通过应用找回；可在“钥匙串访问”中删除 `com.dimadr.sshmanager.applock` 条目以禁用锁定功能。

启用同步前，请阅读完整的[安全模型](SECURITY.md)和[同步规范](SYNC.md)。请保留独立备份。针对性回归测试已通过；完整回归测试和不同 macOS 版本的兼容性测试尚未完成。

## Fernruf 在 SSH 工具中的定位

不同产品解决不同的问题。以下比较仅描述各产品的公开定位，并非安全性排名，也不代表功能优劣。

| 项目 | 主要方式 | 主要特点 |
| --- | --- | --- |
| **Fernruf** | 使用系统 OpenSSH 的本地桌面应用 | 集成监控、历史记录和双面板 SFTP；支持在用户自己的存储上进行可选的加密同步 |
| [Termius](https://www.termius.com/pricing) | 跨平台 SSH 客户端，包含本地功能和订阅功能 | 主机管理、SSH/SFTP，以及符合条件的套餐所提供的跨设备同步 |
| [Tabby](https://tabby.sh/about/features) | 可扩展的跨平台终端 | SSH、本地 shell、串口连接、标签页、分屏和插件 |
| [OmnySSH](https://github.com/timhartmann7/omnyssh) | 基于 Rust 的服务器管理器，提供 GUI 和 TUI | 实时监控、SSH 终端、双面板 SFTP 和管理工具 |
| [Termix](https://github.com/Termix-SSH/Termix) | 基于插件的自托管服务器管理平台 | SSH、文件管理、指标监控、远程桌面及其他管理插件 |

Fernruf 专注于一种简单的组合：沿用现有 OpenSSH 基础设施、直接通过桌面应用访问服务器、保存本地历史记录，并提供可选的自托管同步，无需强制注册中心账户。

其他产品的描述依据截至 2026-12-01 的所链接官方文档；其功能和套餐可能发生变化。

## 架构

    Desktop UI — SvelteKit / TypeScript / xterm.js
                 |
          Tauri IPC boundary
                 |
              Rust core
         /       |        \
      OpenSSH   SQLite    encrypted sync container
         |                  |
    SSH / SFTP          user-owned SFTP storage

- Tauri 2 和 Rust — 桌面运行时、进程生命周期和后端。
- SvelteKit、Svelte 5 和 TypeScript — 用户界面。
- xterm.js 和 portable-pty — 交互式终端。
- 界面文本 — 统一的文本目录 (`src/lib/i18n/messages.ts`)，每条文本拥有独立键值和四种语言译文；后端消息通过精确文本或模板映射。
- 公共 UI — shadcn-svelte Button 和 Dialog 组件，使用语义化颜色变量。对话框在应用界面内部渲染。`TerminalArea` 管理监控区域和终端区域的划分。
- OpenSSH — 连接传输和主机验证。
- SQLite — 本地设置和监控历史。
- RustCrypto — 采用认证加密的同步容器。

## 安装与开发

macOS 安装包要求 Apple Silicon 芯片和 macOS 13 或更高版本。v0.8.6 RC DMG 现可下载。APP 使用临时签名 (ad-hoc)，未经过 Apple 公证 (notarization)，首次启动时可能被 Gatekeeper 阻止。本次发行不提供 Intel Mac 和 Linux 安装包。

**SFTP 文件覆盖：** 现有远程文件不得超过 32 MiB；在发布替换文件的过程中，该文件名会暂时不可用。通过保留的恢复日志和钥匙串密钥，可在发起传输的原始 Mac 上恢复中断的传输。有关前提条件和恢复方法，请参见 [SECURITY.md](SECURITY.md)。

如需从源码构建，请安装 Rust、Node.js/npm、OpenSSH 及 [Tauri 平台依赖项](https://v2.tauri.app/start/prerequisites/)。在 macOS 上还需安装 Xcode 命令行工具。

~~~sh
git clone https://github.com/dimadr/Fernruf.git
cd Fernruf
npm ci
npm run tauri dev
~~~

构建并验证 macOS 磁盘映像：

~~~sh
npm run tauri build -- --bundles app
npm run package:macos
~~~

打包脚本使用配置的签名身份或 ad-hoc 签名对 APP 进行签名。在打包前和挂载磁盘映像后验证 APP 签名，并使用 `hdiutil verify` 验证磁盘映像。

检查前端和后端：

~~~sh
npm run check
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
node --test tests/*.test.mjs
~~~

保留应用包标识符 `com.dimadr.sshmanager` 和 Cargo crate 名称，以确保与现有本地数据和构建配置兼容。构建产物路径取决于 Cargo target 目录。

## 开发路线图

| 版本 | 里程碑 | 状态 |
| --- | --- | --- |
| 0.6.1 | 修复同步可靠性和安全性问题 | 已完成 |
| 0.6.2 | 离线加密导出/导入；可选的显式选定 SSH 密钥；至少 20 个字符的口令；更名为 Fernruf | 已完成 |
| 0.6.3 | 六位数字 PIN 和 Touch ID 的 App Lock；自动和手动锁定；后端强制执行命令访问限制；清除敏感缓存 | 已完成 |
| 0.7.0 | 支持拖放的嵌套主机分组、收藏与搜索、独立 SSH 标签页，以及分组和收藏的同步与备份 | 已完成 |
| 0.7.1 | 终端稳定性、本地终端标签页、可调整的工作区域、新建 SSH 主机对话框、界面语言、侧边栏颜色 | 已完成 |
| 0.7.2 | 公共 Button 和 Dialog 组件、全局界面颜色、侧边栏修复、SSH 标签页中的指纹确认 | 已完成 |
| 0.8.0 | 每个工作区最多四个终端窗口，侧边栏列出已打开的会话，并支持拖放会话至其他工作区 | 已完成 |
| 0.8.2 | 加强 App Lock、SSH 主机密钥确认、同步和备份的安全性 | 已完成 |
| 0.8.3 | 通过系统 OpenSSH 进行密码认证、SSH 错误分类与对话框、品牌图标 | 已完成 |
| 0.8.4 | 使用最新 SSH 配置记录、修复 FR-013、更安全的 SFTP 文件覆盖 | 已完成 |
| 0.8.5 RC | SSH 文件事务式恢复、中断的 SFTP 传输恢复、安全性增强、FSAL-1.0、首个公开发布的 macOS ARM64 版本 | 已发布 |
| **0.8.6 RC** | 提高 SFTP 重命名安全性、备份与同步可靠性、加强 App Lock、修复 SSH 进程生命周期问题、验证 macOS 打包 | **已发布** |
| **0.8.6 RC · Windows** | Windows 11 x64，便携版 ZIP 和 NSIS 安装包；Windows 原生验收 | **已发布（预发行版）** |
| 0.9 | macOS、Windows 和 Linux 跨平台支持，GitHub Actions | 进行中 |
| 1.0 | 独立安全审计、稳定性完善及首个跨平台稳定发行版 | 已规划 |

离线备份/导入是一项独立的显式操作，不改变自动同步排除 SSH 密钥和认证凭据的规则。

## 支持与反馈

Fernruf 免费提供，按 AS IS（“现状”）条件交付。不提供个别技术支持。请通过 [Issues](https://github.com/dimadr/Fernruf/issues/new/choose) 提交可复现的缺陷和具体功能建议。维护者自行决定是否处理提交内容；不保证回复、修复或交付时间。报告安全漏洞前，请阅读 [SECURITY.md](SECURITY.md)。请勿公开认证凭据或私有配置。

## 许可证与项目状态

Fernruf 是依据 [Fernruf Source Available License 1.0 (FSAL-1.0)](LICENSE)（[俄语译本](LICENSE.ru.md)）发布的免费、源代码可获取软件。允许个人及商业使用、内部修改，以及免费分发未经修改的副本。销售、分发修改后的版本或在其他产品中复用 Fernruf 代码，均须事先获得著作权人的书面授权。欢迎自愿捐助，但捐助不授予任何额外权利。软件按 AS IS（“现状”）条件提供。

Fernruf 目前处于预发行阶段。请保留独立备份，并在用于关键基础设施之前评估其适用性。

第三方依赖许可证清单：[THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md)。

项目网站：[Fernruf](https://dimadr.github.io/fernruf-site/)。

维护者：[dimadr](https://github.com/dimadr)。
