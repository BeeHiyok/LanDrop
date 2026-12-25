# Windows 构建

在 PowerShell 中进入 `I:\LanDrop` 后执行：

```powershell
cargo fmt --all -- --check
cargo build --release -p landrop-windows
```

程序输出在 `target\release\landrop-windows.exe`。

Windows 目标默认使用 MSVC 工具链。机器需要 Visual Studio Build Tools 的 Desktop development with C++ 工作负载，其中包含 `link.exe`。当前开发机已安装 Rust 和 MinGW，但没有发现 MSVC linker，因此只能完成 manifest 检查、依赖解析和 rustfmt 解析。

程序使用 UDP 广播端口 39001 发现设备，传输使用动态 TCP 端口。Windows 防火墙需要允许 LanDrop 访问局域网。
