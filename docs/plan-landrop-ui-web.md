# LanDrop UI 与 Web 端重构计划

目标是把现有 LanDrop Windows 客户端重构成更精致、清晰且不明显牺牲传输速度的桌面界面，并增加一个浏览器界面，让用户可以通过浏览器使用同一个 LanDrop 程序发送和接收文件。本文件记录已确认的需求、设计、实施顺序和验证方式。

## In scope

- 重构 Windows egui 界面：改善层级、留白、状态反馈、设备卡片、文件选择、传输进度和接收确认。
- 保留现有 Rust 传输核心和 LAN 协议作为传输路径，避免 UI 重构改变 1 MiB 分块、配对、路径安全和取消逻辑。
- 增加 Web 服务入口和浏览器界面，复用共享 Rust 核心进行设备发现、配对、发送、接收、进度和取消。
- 设计浏览器端的文件选择、拖放、设备选择、配对码、接收确认、进度、错误和完成状态。
- 在 Windows 和 Web 界面增加实时速度、已传输字节、总字节、当前文件、预计剩余时间和速度平滑显示。
- 为桌面端和 Web 端定义共同的状态模型、事件流和验证方式。
- 记录性能边界、安全边界、构建方式和验收证据。

## Current findings

- 现有 workspace 包含 `landrop-protocol`、`landrop-core`、`landrop-ffi` 和 `apps/windows-egui`。
- Windows 客户端目前直接调用 `landrop-core::Core`，UI 状态保存在 egui `App` 中。
- 核心已经提供局域网 UDP 发现、TCP 文件传输、六位配对码、接收确认、进度、取消、路径安全校验和 `peers.json` 信任持久化。
- 当前 workspace 没有 HTTP/WebSocket/Web 前端 crate；根 workspace 成员也没有 Web 应用。
- 当前协议使用明文 TCP，面向可信局域网；增加浏览器入口后需要单独处理浏览器访问边界、跨设备访问和文件上传大小限制。
- `Core::poll_events()` 当前是全局队列；Windows 和 Web 同时轮询会互相取走事件，需要增加广播订阅或等价的多消费者事件流。

## Settled decisions

- Web 界面允许同一局域网内的手机、平板和其他电脑访问。服务随 Windows 应用自动启动，但必须提供停止 Web 服务和重新生成访问凭据的入口。
- 第一版浏览器作为完整传输端，既能选择文件发送，也能在浏览器中确认接收并下载来自其他设备的文件。
- Windows 应用启动时自动启动 Web 服务；界面需要持续显示 Web 地址、访问状态和当前访问凭据的管理入口。
- UI 采用 Windows 11 Fluent + AirDrop 风格：浅色背景、清晰的卡片层级、明显的拖放区、设备状态卡片和明确的传输状态颜色。

## Proposed direction

- 桌面端和 Web 端都作为 `landrop-core` 的控制层，不在浏览器中重复实现 TCP 文件协议。
- Web 服务采用 Rust axum，提供静态前端资源、JSON 控制接口和 SSE 事件流；实际文件传输仍由 Rust 核心完成。
- Web 前端采用原生 HTML、CSS 和 JavaScript，不引入 Node 构建链或大型前端框架；页面通过响应式布局同时适配桌面浏览器和手机浏览器。
- Web 服务监听动态端口并显示局域网访问地址；每次启动生成新的随机访问令牌，避免把长期有效凭据写入配置文件。是否提供二维码属于界面设计细节。
- Web 界面覆盖单个 LanDrop 实例中的设备发现、配对、文件发送、接收确认、进度、取消、完成状态和浏览器下载。
- 浏览器上传先使用 multipart 流式写入临时目录，再交给现有 `send_paths`；这样不会把文件整体载入内存，但会多一次本地磁盘写入和读取。浏览器接收则需要把已完成文件绑定到一次性下载凭据，并处理下载完成、过期和取消清理。
- Web 事件流倾向采用 SSE；控制操作采用同源 JSON POST。建议的最小接口为：`GET /api/state`、`GET /api/events`、`POST /api/transfers/upload`、`POST /api/transfers/:id/cancel`、`POST /api/incoming/:id/accept`、`POST /api/incoming/:id/reject` 和一次性下载接口。
- Web 访问需要随机 bearer token 换取 HttpOnly、SameSite cookie；严格校验 Origin，不启用 wildcard CORS，不把 token 放在 URL 查询参数中。由于当前 LAN TCP 和 HTTP 仍是明文，文档必须明确只在可信局域网使用。
- 前端视觉以 Windows 11 Fluent + AirDrop 风格的浅色卡片布局为基础：桌面浏览器采用双栏发送/设备布局，手机浏览器采用单栏布局；桌面 egui 与 Web 页面共享文案、状态颜色和操作顺序，但不强求像素级一致。
- Windows UI 去掉当前粗边框、整块空白和不必要的技术字段，顶部只保留应用名称、连接状态和 Web 入口；配对码、端口和访问令牌放入可复制的设置/连接面板。
- 性能目标是让 UI 和 Web 事件层不复制文件内容、不把大文件载入内存、不阻塞 Tokio 传输任务；文件内容继续按流式分块处理。

## Design walkthrough to settle

### Example: 从浏览器发送一个文件

1. 用户打开 Web 页面，看到本机 LanDrop 状态和发现到的局域网设备。
2. 用户选择文件或拖放文件，页面只把文件流交给 Rust Web 服务，不在页面中模拟 LAN 协议。
3. 用户选择目标设备；首次连接时输入六位配对码或确认当前配对请求。
4. Rust 核心建立或复用信任关系，向接收端发送清单。
5. SSE 推送当前文件、已发送字节、总字节、错误和完成状态。
6. 用户可以取消；核心发送 `Cancel`，接收端清理未完成文件，页面显示可恢复的错误或取消结果。
7. 如果浏览器是接收端，服务端为完成文件生成短时一次性下载地址；下载完成或过期后清理临时关联，避免把用户下载目录长期暴露给局域网。

## Implementation plan

### First milestone: Web UI preview

先完成可打开、可查看和可交互的 Web 静态界面，再接入 Rust API。预览版必须包含空状态、设备列表、拖放区、接收请求、传输进度和实时速度展示；接口暂时使用可替换的 mock 状态，不把 mock 数据当作真实传输证据。

### 1. 先扩展核心状态和事件边界

- 为 `Core` 增加多消费者事件订阅，Windows 继续使用兼容层，Web 使用独立订阅，避免两个界面互相消耗事件。
- 让设备发现、IncomingTransfer、Progress、Completed、Cancelled、Failed 等事件可以安全映射为 JSON/SSE 数据。
- 保持现有 UDP 广播、TCP 帧格式、配对、分块、路径检查和取消行为不变。

完成证据：现有核心测试继续通过，并增加并行 Windows/Web 订阅测试。

### 2. 增加 Web 服务和访问控制

- 新增 Web crate 或 Web 模块，使用 axum、静态资源服务、JSON API 和 SSE。
- Windows 应用启动时创建 Web 服务；绑定动态局域网端口，显示访问 URL。
- 每次启动生成随机 bearer token；首次访问换取 HttpOnly、SameSite cookie。
- 对变更 API 检查 cookie 和 Origin；拒绝无令牌请求、错误 Origin 和超大上传。

完成证据：本机和同一局域网浏览器可以访问，未授权请求被拒绝，重启后旧 token 失效。

### 3. 实现浏览器完整传输端

- 原生 HTML/CSS/JavaScript 实现响应式页面、文件选择、拖放、设备选择和配对码输入。
- multipart 上传流式落到临时目录，再复用 `send_paths`；限制单文件大小、总大小和文件名/相对路径。
- SSE 推送发现、配对、接收确认、进度、取消、失败和完成。
- 浏览器接收时登记完成文件，生成一次性短时下载凭据；下载完成或过期后清理登记和临时文件。

完成证据：浏览器可以发送文件、接受文件、下载文件、取消传输，并能在刷新或断线后显示明确状态。

### 4. 重构 Windows UI

- 按 Fluent + AirDrop 视觉重做窗口层级、空状态、设备卡片、拖放/选择区、接收确认和进度区。
- 将 Web URL 和访问状态放入可见连接面板，隐藏不必要的内部端口/调试信息。
- 将 UI 事件模型与 Web 状态模型对齐，但保持 egui 端不依赖 Web 服务才能传输。

完成证据：窗口在常见尺寸下无大面积空白或溢出，中文可读，发送/接收/取消/错误状态有清晰反馈。

### 5. 性能、安全和发布验证

- 使用大文件验证 Web 上传只流式写临时文件，不把完整文件放入内存。
- 对比 Web 接入前后的 LAN 传输吞吐、内存峰值和 UI 更新频率。
- 验证局域网访问令牌、Origin、上传限制、路径穿越、一次性下载和临时文件清理。
- 更新 README、协议文档和 Windows/Web 构建说明。

完成证据：workspace 格式检查、测试、Release 构建通过，并保留真实浏览器和局域网验收记录。

## Verification outline

- Windows：启动窗口、中文字体、空状态、发现设备、选文件、发送、接收确认、进度、取消和错误状态逐项检查。
- Web：桌面浏览器和移动尺寸下检查静态页面、拖放/选择文件、设备列表、配对、进度、取消和完成状态。
- 核心：保留并扩展现有协议、路径安全、空文件/目录、取消和传输测试。
- 性能：确认 Web 控制层不复制大文件到内存；用大文件记录发送吞吐、UI 更新频率和内存峰值。
- 安全：验证 Web 监听范围、跨源策略、文件大小限制、路径处理、未授权访问和配对失败行为。

## Deferred

- TLS、账户系统、云中继、断点续传、历史记录数据库和多用户权限暂不纳入第一版，除非 Web 访问范围的决定使其中一项成为必要条件。

## 0.4 follow-up plan: background transfer and resumable transfer

用户已确认将以下内容加入后续实现计划：

### Android 后台继续传输（0.3.3 已落地基础实现）

- Native Core owner 已由 Android 前台 TransferService 持有；Activity 只负责 UI 订阅。
- 传输开始后创建低优先级常驻通知；服务在 Activity 进入后台后继续持有 Core、Socket 和可重放的应用私有发送缓存。
- Activity 进入后台、屏幕熄灭或旋转时，服务继续持有 Core、Socket、缓存源和任务状态。
- Activity 回到前台时只重新订阅 Snapshot/SSE，不重复创建传输核心。
- 服务异常退出时保存任务状态，明确显示“已中断”，不能把未完成文件标记为成功。
- 后台传输需要单独验证 Android 12/14 的前台服务类型、通知权限、Doze 和 Wi-Fi 休眠行为。

### 断点续传（0.3.3 已落地）

- 不修改现有首版消息的语义；已追加 ResumeRequest/ResumePlan/ResumeReject 消息和恢复状态单元测试。
- 每个文件使用大小、修改时间、前缀哈希和已提交分块 bitmap 作为恢复条件；条件变化时必须从零开始，不能盲目拼接。
- 接收端 checkpoint 模块使用原子 sidecar 保存传输 ID、文件大小和已提交偏移；完成后应删除 sidecar。
- 发送端在重新连接后先交换传输 ID、文件清单摘要和接收端已提交偏移，再从缺失分块继续发送。
- 用户拒绝、取消、配对失效、路径变化、文件变化和空间不足都要清理或明确保留可恢复状态。
- 接收端使用 `.landrop-resume-<transfer-id>.json` 与 `.landrop-partial-<transfer-id>/` 持久化清单、分块偏移和未提交数据；每个分块原子更新检查点，完成后清理。
- 发送端对磁盘/Android 缓存源在连接错误时指数退避重连，重新协商 manifest hash 和每个文件 offset，并从 offset seek；接收端只写入缺失分块，避免重复数据。
- Android 在提交 SAF 清单后先缓存到应用私有目录，后台前台服务保持 Rust Core；因此 Activity 旋转、切后台和 Wi-Fi 短暂断开不会丢失可重放源。
- 已用 Windows GNU 离线 loopback 测试覆盖：断开后自动重连、ResumePlan 返回 offset=3、跳过前三字节并最终 SHA/内容一致。Android APK 已离线编译与 lint，仍需用户在目标真机上验收 Doze/厂商后台策略。


