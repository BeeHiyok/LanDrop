# LanDrop

LanDrop 是一个面向可信局域网的 Windows / Android 文件传输项目。它使用 Rust 共享协议与传输核心，Windows 端使用 egui，Android 端使用 Kotlin + Compose/MIUIX，并预留 JNI 接入 Rust 核心。

> **当前状态（2026-12-27，0.3.6）**：Windows 与 Android 端均已编译；核心包含双向 UDP/定向发现、mDNS 辅助发现、端口诊断、单实例、二维码/IP 直连、接收确认、进度、取消、路径安全检查、已配对设备持久化，以及持久化检查点、断线重连和已完成分块跳过。已授权的对端 ID 现在同时视为互信配对，后续连接自动跳过配对码；Android 发送会先将 SAF 选中文件缓存到应用私有目录，重连时由 Rust 核心重新打开并 seek；前台服务保持核心与任务存活。交付前应按下方矩阵复验 Windows↔Android 双向 Wi-Fi 传输。

## 已实现

- Rust workspace：`landrop-protocol`、`landrop-core`、`landrop-ffi`
- Windows egui 客户端：
  - 中文字体运行时加载，避免中文显示为豆腐块
  - 双栏界面：发送内容、局域网设备、状态卡片、传输进度
  - 文件 / 文件夹选择、设备选择、接收确认、取消传输
  - 1 MiB 分块发送与实时进度
- 局域网通信：
  - UDP 广播发现，端口 `39001`
  - TCP 动态端口传输
  - 四字节大端长度前缀 + bincode 消息
  - 六位一次性配对码；配对成功后写入 `peers.json` 并自动信任
- 接收安全：
  - 拒绝绝对路径、空路径和 `..` 路径
  - 校验分块大小、顺序、偏移和最终文件大小
  - 取消时清理本次已写入的非空文件
- Android：Kotlin Activity、前台服务入口、JNI 导出函数、arm64-v8a 放置目录和构建说明

## 目录结构

```text
<project-root>
├─ crates\landrop-protocol    # 消息定义与帧编解码
├─ crates\landrop-core        # 发现、配对、发送、接收与文件安全
├─ crates\landrop-ffi         # Android JNI 导出
├─ apps\windows-egui          # Windows egui 客户端
├─ apps\android               # Android 工程骨架
├─ docs\protocol.md           # 协议说明与边界
├─ docs\windows-build.md      # Windows 构建说明
├─ docs\android-build.md      # Android 构建说明
└─ scripts\build-windows.ps1 # Windows 发布构建脚本
```

## Windows 构建与运行

本机默认 MSVC 链接器缺少 `link.exe`，请显式使用已经安装的 GNU 工具链：

```powershell
Set-Location <project-root>
cargo +stable-x86_64-pc-windows-gnu fmt --all -- --check
cargo +stable-x86_64-pc-windows-gnu check --workspace
cargo +stable-x86_64-pc-windows-gnu test --workspace
cargo +stable-x86_64-pc-windows-gnu build --release -p landrop-windows
cargo +stable-x86_64-pc-windows-gnu run -p landrop-windows
```

发布产物：

```text
<project-root>\target\release\landrop-windows.exe
```

Windows 默认接收目录：

```text
%USERPROFILE%\LanDrop\downloads
```

首次运行时请允许应用通过 Windows 防火墙访问**专用网络**。双方设备需要连接到同一个局域网；发现不到设备时，先检查网络隔离和防火墙规则。

## Android 构建

需要安装：

- JDK 17
- Android SDK 35
- Android NDK `27.0.12077973`
- Gradle
- `cargo-ndk`

构建步骤详见 [`docs/android-build.md`](docs/android-build.md)。核心流程为：

```powershell
Set-Location <project-root>
cargo ndk -t arm64-v8a build --release -p landrop-ffi
New-Item -ItemType Directory -Force apps\android\app\src\main\jniLibs\arm64-v8a
Copy-Item target\aarch64-linux-android\release\liblandrop_ffi.so `
  apps\android\app\src\main\jniLibs\arm64-v8a\ -Force
Set-Location apps\android
.\gradlew assembleDebug
```

0.3.6 交付包已包含 ARM64 APK；docs/android-build.md 仍记录可复现构建步骤。

## 成品验收矩阵

每个方向都使用至少一个中文文件夹、一个空文件、一个空文件夹和一个超过 1 MiB 的文件。传输完成后使用 SHA-256 校验大文件和目录内文件。

### Windows 到 Android

1. 两台设备连接同一可信 Wi-Fi，确认双方都能发现对方。
2. Windows 发送文件清单，Android 在确认前检查公共 Downloads/LanDrop 目录没有新文件。
3. 分别验证同意、拒绝、稍后处理后取消，以及 Activity 旋转后的继续确认。
4. 同意后确认 Android 收件箱中的目录结构、空文件、空目录和 SHA-256。

### Android 到 Windows

1. Android 通过系统文件选择器选择文件或目录，确认发送缓存位于应用私有目录。
2. Windows 在确认前检查下载目录没有临时或最终文件。
3. 分别验证错误配对码、拒绝、取消和正确配对后的发送。
4. 同意后确认 Windows 下载目录中的目录结构、空文件、空目录和 SHA-256。

### 自动化回归

```powershell
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
node --check apps/web/static/app.js
```

浏览器场景使用 `scripts/browser-e2e.cjs`，Android 模拟器场景使用 `scripts/android-emulator-e2e.py`。真实设备验收不能由本机单元测试替代。

## 协议与安全边界

首版在可信局域网内使用 UDP 广播和**明文 TCP**，尚未加入 TLS。配对码只用于首次建立信任，`peers.json` 用临时文件写入后原子替换。不要在不可信网络中运行，也不要把配对码当作加密密钥。

详细流程与消息限制见 [`docs/protocol.md`](docs/protocol.md)。

## 验证记录

仓库保留的最近一次完整 Windows 验证包括：

- `cargo +stable-x86_64-pc-windows-gnu fmt --all -- --check`：通过
- `cargo +stable-x86_64-pc-windows-gnu check --workspace`：通过
- `cargo +stable-x86_64-pc-windows-gnu test --workspace`：通过
- `cargo +stable-x86_64-pc-windows-gnu build --release -p landrop-windows`：通过
- 发布程序启动后窗口保持响应；中文 UI 文本可被系统无障碍树正确读取

本轮收尾改动增加了配对失败终止重试和 Android 缓存目录回归测试。当前执行环境没有 `cargo`、`rustc` 和 `python3`，这些新增测试尚未在本机重新运行。交付前必须按成品验收矩阵重新执行 workspace 测试、Android 构建和两台真实设备的双向 Wi-Fi 验收。


