# LanDrop 0.3.0 网络与连接

## 自动发现
- UDP 39001 默认发现端口仍保留。
- 广播同时发送到 255.255.255.255 和每个有效物理网卡的子网定向广播。
- 收到广播后向对方发现端口单播回应；响应限速、只接受私有/链路本地 IPv4。
- mDNS _landrop._tcp.local. 是辅助发现，不替代 UDP。
- 自动模式排除 WSL、Hyper-V、VMware、Docker、VPN、FlClash、TAP/TUN 等虚拟网卡；可在设置中显式选择。
- 设备按 UUID 去重，9 秒过期；Wi-Fi 恢复会刷新地址、清理旧设备并重新广播。
- Android 前台持有 Wi-Fi multicast lock；Activity 使用 singleTask，Native Core 使用共享 owner，避免重建重复监听。

## 备用连接
- Windows 设置二维码包含一次性、90 秒、分离于 Web token 的 native ticket。
- Android 支持相机扫码、相册识别和 IPv4:TCP 手动连接。
- 直连只建立配对/身份，不会自动同意任何文件请求。
- 历史已配对设备只在同一子网、有限次数、无 PIN/文件数据的情况下重连。

## 端口和生命周期
- TCP 文件传输、HTTP Web、UDP 发现分别配置；TCP/HTTP 同地址不允许同端口。
- 0 表示自动端口；自定义端口在保存前预绑定检测，应用失败保留原服务。
- 端口占用按 UDP/TCP、错误类型、PID/进程名（Windows 可获取时）报告；UDP 失败不阻断 TCP、二维码和 IP 直连。
- Windows 使用命名事件单实例；第二次启动唤醒已有窗口，不创建第二套监听。
- 网络诊断不记录 PIN、二维码授权值或文件正文。
