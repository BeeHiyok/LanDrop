# LanDrop 协议

设备通过 UDP 广播端口 39001 发布以下记录：

```text
LANDROP1|device_id|device_name|tcp_port|pairing_code
```

TCP 消息采用四字节大端长度前缀和 bincode payload。文件内容以 1 MiB 分块发送。

连接流程如下：

1. 双方交换 Hello。
2. 未信任设备发送接收方广播的配对码。
3. 接收方严格比较本机配对码，成功后把发送方 device_id 写入 peers.json。
4. 已信任 device_id 后续连接自动通过信任检查。
5. 发送方发送文件清单。
6. 接收端界面确认后发送 Accept。
7. 发送方发送文件分块。
8. 任一端可发送 Cancel 中止传输；接收端会删除本次已写入的非空临时文件。
9. 发送方发送 TransferDone。

如果传输连接在文件内容阶段中断，发送方会使用同一 `transfer_id` 重连，并
通过 `ResumeRequest` / `ResumePlan` 从接收端已持久化的分块偏移继续发送。
配对失败、清单无效、源文件变化、拒绝和取消属于当前任务的终态，不会重复
发送同一请求。

接收文件写入用户目录下的 `LanDrop\\downloads`。相对路径会进行规范化，绝对路径、`..` 路径和空路径会被拒绝；接收端还会校验每个分块的顺序、偏移和最终文件大小。

首版使用局域网 UDP 广播和明文 TCP 会话，尚未加入 TLS 1.3。请在可信局域网中使用。
