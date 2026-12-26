# LanDrop

LanDrop 是一个面向可信局域网的 Windows / Android 文件传输项目。它使用 Rust 共享协议与传输核心，Windows 端使用 egui，Android 端使用 Kotlin + Compose/MIUIX，并预留 JNI 接入 Rust 核心。

> **当前状态（2026-12-26，0.3.6）**：Windows 与 Android 端均已编译；核心包含双向 UDP/定向发现、mDNS 辅助发现、端口诊断、单实例、二维码/IP 直连、接收确认、进度、取消、路径安全检查、已配对设备持久化，以及持久化检查点、断线重连和已完成分块跳过。已授权的对端 ID 现在同时视为互信配对，后续连接自动跳过配对码；Android 发送会先将 SAF 选中文件缓存到应用私有目录，重连时由 Rust 核心重新打开并 seek；前台服务保持核心与任务存活。0.3.4 ARM64 APK 已在 HUAWEI NOH-AL10 上完成手机→PC Wi-Fi 实传和直接打开验证；0.3.6 需重新安装后复验免配对连接。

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
I:\LanDrop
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
Set-Location I:\LanDrop
cargo +stable-x86_64-pc-windows-gnu fmt --all -- --check
cargo +stable-x86_64-pc-windows-gnu check --workspace
cargo +stable-x86_64-pc-windows-gnu test --workspace
cargo +stable-x86_64-pc-windows-gnu build --release -p landrop-windows
cargo +stable-x86_64-pc-windows-gnu run -p landrop-windows
```

发布产物：

```text
I:\LanDrop\target\release\landrop-windows.exe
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
Set-Location I:\LanDrop
cargo ndk -t arm64-v8a build --release -p landrop-ffi
New-Item -ItemType Directory -Force apps\android\app\src\main\jniLibs\arm64-v8a
Copy-Item target\aarch64-linux-android\release\liblandrop_ffi.so `
  apps\android\app\src\main\jniLibs\arm64-v8a\ -Force
Set-Location apps\android
.\gradlew assembleDebug
```

0.3.0 交付包已包含 ARM64 APK；docs/android-build.md 仍记录可复现构建步骤。

## 协议与安全边界

首版在可信局域网内使用 UDP 广播和**明文 TCP**，尚未加入 TLS。配对码只用于首次建立信任，`peers.json` 用临时文件写入后原子替换。不要在不可信网络中运行，也不要把配对码当作加密密钥。

详细流程与消息限制见 [`docs/protocol.md`](docs/protocol.md)。

## 验证记录

最近一次 Windows 验证包括：

- `cargo +stable-x86_64-pc-windows-gnu fmt --all -- --check`：通过
- `cargo +stable-x86_64-pc-windows-gnu check --workspace`：通过
- `cargo +stable-x86_64-pc-windows-gnu test --workspace`：通过，包含协议帧、路径安全、空文件/目录传输和接收端取消测试
- `cargo +stable-x86_64-pc-windows-gnu build --release -p landrop-windows`：通过
- 发布程序启动后窗口保持响应；中文 UI 文本可被系统无障碍树正确读取

这些结果证明的是当前 Windows 工程的编译与本机行为，不等同于 Android APK 或两台真实设备之间的最终验收。


