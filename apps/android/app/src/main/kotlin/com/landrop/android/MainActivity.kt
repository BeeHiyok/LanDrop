package com.landrop.android

import android.os.Bundle
import android.text.format.Formatter
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.ViewModelProvider

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val model = ViewModelProvider(this)[DropModel::class.java]
        setContent { LanDrop(model) }
    }
}

private val Blue = Color(0xFF205EE6)
private val Ink = Color(0xFF14223C)
private val Muted = Color(0xFF52637A)
private val Green = Color(0xFF007761)
private val Rose = Color(0xFFAE303E)
private val Paper = Color(0xFFF2F5FA)
private val PanelShape = RoundedCornerShape(20.dp)

@Composable
private fun size(n: Long) = Formatter.formatShortFileSize(LocalContext.current, n)

@Composable
private fun Caption(text: String, color: Color = Muted) {
    Text(text, color = color, style = MaterialTheme.typography.bodyMedium)
}

@Composable
private fun Heading(text: String, modifier: Modifier = Modifier) {
    Text(text, modifier, color = Ink, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
}

@Composable
private fun Panel(content: @Composable ColumnScope.() -> Unit) {
    Surface(color = Color.White, shape = PanelShape, modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp), content = content)
    }
}

@Composable
private fun Brand() {
    Canvas(Modifier.size(36.dp).background(Blue, RoundedCornerShape(12.dp)).padding(8.dp)) {
        fun line(x1: Float, y1: Float, x2: Float, y2: Float) =
            drawLine(Color.White, Offset(size.width*x1, size.height*y1), Offset(size.width*x2, size.height*y2),
                2.4.dp.toPx(), StrokeCap.Round)
        line(.08f,.31f,.88f,.31f)
        line(.68f,.11f,.88f,.31f)
        line(.92f,.69f,.12f,.69f)
        line(.32f,.89f,.12f,.69f)
    }
}

@Composable
private fun LanDrop(m: DropModel) {
    val state = m.snapshot
    val jobs = state?.jobs.orEmpty()
    val active = jobs.count { !it.finished }
    val view = LocalView.current
    DisposableEffect(view, active > 0, m.exportBusy) {
        val previous = view.keepScreenOn
        if (active > 0 || m.exportBusy) view.keepScreenOn = true
        onDispose { view.keepScreenOn = previous }
    }
    BackHandler(enabled = m.page != Page.Send) {
        if (m.page == Page.Inbox && m.folderName.isNotEmpty()) m.up() else m.show(Page.Send)
    }
    MaterialTheme(colorScheme = lightColorScheme(primary = Blue, onPrimary = Color.White,
        secondaryContainer = Color(0xFFE5EEFF), onSecondaryContainer = Blue, outline = Color(0xFFADBBD3),
        onSurface = Ink, surface = Color.White, background = Paper, error = Rose)) {
        Surface(color = Paper, modifier = Modifier.fillMaxSize()) {
            Column(Modifier.safeDrawingPadding().padding(horizontal = 16.dp)
                .widthIn(max = 720.dp).fillMaxHeight(),
                verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Row(Modifier.padding(top = 12.dp).fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    Brand()
                    Column(Modifier.weight(1f)) {
                        Text("LanDrop", fontSize = 23.sp, fontWeight = FontWeight.Bold, color = Ink)
                        Text(state?.name ?: "本机", color = Muted, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    Column(horizontalAlignment = Alignment.End) {
                        Text("本机配对码", color = Muted, fontSize = 12.sp)
                        Text(state?.pin ?: "------", color = Blue, fontSize = 20.sp,
                            letterSpacing = 1.sp, fontWeight = FontWeight.Bold)
                    }
                }
                Row(Modifier.fillMaxWidth().background(Color(0xFFE3EAF5), RoundedCornerShape(16.dp)).padding(4.dp)) {
                    for (page in Page.entries) {
                        val picked = m.page == page
                        Surface(onClick = { m.show(page) }, shape = RoundedCornerShape(12.dp),
                            modifier = Modifier.weight(1f), color = if (picked) Color.White else Color.Transparent) {
                            Box(Modifier.heightIn(min = 44.dp), contentAlignment = Alignment.Center) {
                                Text(page.title + if (page == Page.Transfers && active > 0) " · $active" else "",
                                    color = if (picked) Blue else Muted, fontWeight = FontWeight.SemiBold)
                            }
                        }
                    }
                }
                if (m.error.isNotBlank()) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text(m.error, Modifier.weight(1f), color = Rose, fontSize = 14.sp, maxLines = 3,
                            overflow = TextOverflow.Ellipsis)
                        TextButton(onClick = m::clearError) { Text("关闭") }
                    }
                }
                if (!state?.warning.isNullOrBlank()) Caption(state.warning, Rose)
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    when (m.page) {
                        Page.Send -> SendPane(m)
                        Page.Transfers -> Transfers(m, jobs)
                        Page.Inbox -> Inbox(m)
                    }
                }
            }
        }
        m.incoming?.let { request -> key(request.id) { Incoming(m, request) } }
    }
}

@Composable
private fun SendPane(m: DropModel) {
    val files = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments(), m::files)
    val folder = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree(), m::tree)
    val batch = m.selection
    val target = m.selectedDevice
    val devices = m.snapshot?.devices.orEmpty()
    var pairing by remember { mutableStateOf<Device?>(null) }
    var review by remember { mutableStateOf(false) }
    val pending = m.sendingId
    Column(Modifier.fillMaxSize(),verticalArrangement = Arrangement.spacedBy(10.dp)) {
        LazyColumn(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(12.dp),
            contentPadding = PaddingValues(bottom = 6.dp)) {
            item {
                Panel {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Heading("发送内容", Modifier.weight(1f))
                        if (batch != null) TextButton(onClick = m::clear, enabled = !m.busy) { Text("清空") }
                    }
                    if (batch != null) {
                        Text("${batch.files} 个文件 · ${batch.folders} 个目录 · ${size(batch.total)}", fontWeight = FontWeight.Medium)
                        for (doc in batch.entries.take(3)) {
                            Text(doc.path, fontSize = 14.sp, color = Muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        }
                        if (batch.entries.size > 3) TextButton(onClick = { review = true }) {
                            Text("查看全部 ${batch.entries.size} 项")
                        }
                    } else Caption("支持多选文件，也可以发送整个文件夹。")
                    if (m.reading) LinearProgressIndicator(Modifier.fillMaxWidth())
                    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        FilledTonalButton(onClick = { files.launch(arrayOf("*/*")) }, enabled = !m.busy, modifier = Modifier.weight(1f)) {
                            Text(if (batch == null) "选择文件" else "重选文件")
                        }
                        OutlinedButton(onClick = { folder.launch(null) }, enabled = !m.busy, modifier = Modifier.weight(1f)) {
                            Text("选文件夹")
                        }
                    }
                }
            }
            item {
                Panel {
                    Heading("接收设备")
                    if (devices.isEmpty()) {
                        Caption(if (m.snapshot?.port == 0) "正在启动传输服务…" else
                            "正在查找附近设备。请让电脑打开 LanDrop，并连接同一个局域网。")
                    }
                    for (device in devices) {
                        val selected = device.id == target?.id
                        Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp))
                            .background(if (selected) Color(0xFFEBF2FF) else Paper)
                            .clickable(enabled = !m.busy) { m.choose(device.id) }.padding(12.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Column(Modifier.weight(1f)) {
                                Text(device.name, color = if (selected) Blue else Ink, fontWeight = FontWeight.SemiBold,
                                    maxLines = 2, overflow = TextOverflow.Ellipsis)
                                Caption((if (device.paired) "已配对" else "首次需配对") + " · " + device.address.substringBefore(':'))
                            }
                            RadioButton(selected, onClick = null, enabled = !m.busy)
                        }
                    }
                }
            }
            item {
                Caption("每批都要对方同意才会传输。等待时请保持应用打开，仅在可信局域网使用。")
                m.snapshot?.takeIf { it.port != 0 }?.let { Caption("本机接收端口 · ${it.port}") }
            }
        }
        Button(
            enabled = pending != null || (!m.busy && target != null && batch != null),
            onClick = {
                if (pending != null) m.show(Page.Transfers)
                else if (target != null) {
                    if (target.paired) m.send(target.id, "") else pairing = target
                }
            },
            shape = RoundedCornerShape(17.dp), modifier = Modifier.fillMaxWidth().heightIn(min = 54.dp)
        ) {
            Text(when {
                pending != null -> "查看当前传输"
                m.reading -> "正在读取文件清单"
                m.submitting -> "正在发送清单"
                batch == null -> "请先选择文件"
                target == null -> "请选择接收设备"
                else -> "发送到 ${target.name}"
            }, fontSize = 16.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Spacer(Modifier.height(2.dp))
    }
    if (review && batch != null) AlertDialog(
        onDismissRequest = { review = false }, title = { Text("本批清单") },
        text = {
            LazyColumn(Modifier.heightIn(max = 420.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                items(batch.entries) { Text(it.path + if (it.directory) "/" else " · " + size(it.bytes)) }
            }
        }, confirmButton = { TextButton(onClick = { review = false }) { Text("完成") } })
    pairing?.let { device ->
        var pin by remember { mutableStateOf("") }
        AlertDialog(onDismissRequest = { pairing = null },
            title = { Text("首次配对") },
            text = {
                Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Caption("请输入「${device.name}」显示的六位配对码。配对后仍需对方确认。")
                    OutlinedTextField(value = pin, onValueChange = { pin = it.filter { c -> c in '0'..'9' }.take(6) },
                        singleLine = true, label = { Text("配对码") }, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number))
                    if (target?.id != device.id) Caption("设备已离线", Rose)
                }
            },
            confirmButton = { Button(enabled = pin.length == 6 && target?.id == device.id && !m.busy,
                onClick = { pairing = null; m.send(device.id, pin) }) { Text("配对并发送") } },
            dismissButton = { TextButton(onClick = { pairing = null }) { Text("取消") } })
    }
}

@Composable
private fun Incoming(m: DropModel, t: Transfer) {
    AlertDialog(onDismissRequest = { m.later(t.id) }, title = { Text("接收文件？") },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Heading("来自 ${t.peer}")
                Text("${t.files} 个文件 · ${t.directories} 个目录 · ${size(t.total)}")
                for (name in t.preview) Text(name, maxLines = 3, overflow = TextOverflow.Ellipsis)
                val more = t.files + t.directories - t.preview.size
                if (more > 0) Caption("另有 $more 项")
                Caption("同意后才开始传输，文件将保存到应用收件箱。")
            }
        },
        confirmButton = { Button(onClick = { m.decide(t.id, true) }) { Text("同意接收") } },
        dismissButton = {
            Row {
                TextButton(onClick = { m.later(t.id) }) { Text("稍后") }
                TextButton(onClick = { m.decide(t.id, false) }) { Text("拒绝", color = Rose) }
            }
        })
}

@Composable
private fun Transfers(m: DropModel, jobs: List<Transfer>) {
    val ordered = jobs.sortedBy { it.finished }
    val state = rememberLazyListState()
    // Stable list keys normally preserve the previous scroll anchor when
    // inserting a new first row. Reveal a NEW transfer (or restored activity)
    // instead, without fighting the user's scroll on every progress tick.
    LaunchedEffect(ordered.firstOrNull()?.id) {
        if (ordered.isNotEmpty()) state.scrollToItem(0)
    }
    LazyColumn(Modifier.fillMaxSize(), state = state, verticalArrangement = Arrangement.spacedBy(12.dp), contentPadding = PaddingValues(bottom = 16.dp)) {
        if (jobs.isEmpty()) item { Panel { Heading("暂无传输"); Caption("发送请求和本次运行的传输结果会显示在这里。") } }
        items(ordered, key = { it.id }) { t ->
            Panel {
                val tint = when (t.phase) {
                    "completed" -> Green
                    "failed" -> Rose
                    "cancelled", "rejected" -> Muted
                    else -> Blue
                }
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text((if (t.incoming) "来自 " else "发给 ") + t.peer, Modifier.weight(1f),
                        fontWeight = FontWeight.SemiBold, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    Text(t.label, color = tint, fontWeight = FontWeight.SemiBold, fontSize = 14.sp)
                }
                if (t.current.isNotEmpty()) Text(t.current, maxLines = 2, overflow = TextOverflow.Ellipsis, fontSize = 14.sp)
                if (t.phase == "transferring") {
                    LinearProgressIndicator(progress = { (t.completed.toDouble() / maxOf(1L,t.total)).toFloat().coerceIn(0f,1f) },
                        modifier = Modifier.fillMaxWidth())
                    val rate = if (t.speed > 0) size(t.speed) + "/s" else "计算速度中"
                    val eta = if (t.eta > 0) " · 还需约 ${t.eta} 秒" else ""
                    Caption("${size(t.completed)} / ${size(t.total)} · $rate$eta")
                } else if (t.files + t.directories > 0) {
                    Caption("${t.files} 个文件 · ${t.directories} 个目录 · ${size(t.total)}")
                }
                if (t.phase == "waiting") Caption("已发清单，尚未发送文件内容。请保持应用打开。")
                if (t.message.isNotBlank()) Caption(t.message, tint)
                when {
                    t.pending -> Button(onClick = { m.review(t.id) }) { Text("查看请求") }
                    !t.finished -> OutlinedButton(onClick = { m.cancel(t.id) }) { Text("取消传输") }
                    t.incoming && t.phase == "completed" -> TextButton(onClick = { m.show(Page.Inbox) }) { Text("查看收件箱") }
                }
            }
        }
    }
}

@Composable
private fun Inbox(m: DropModel) {
    val save = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream"), m::export)
    LazyColumn(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(10.dp),
        contentPadding = PaddingValues(bottom = 16.dp)) {
        item {
            Panel {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Heading(if (m.folderName.isEmpty()) "已接收的文件" else m.folderName, Modifier.weight(1f))
                    if (m.folderName.isNotEmpty()) TextButton(onClick = m::up) { Text("上一级") }
                    TextButton(onClick = { m.show(Page.Inbox) }) { Text("刷新") }
                }
                Caption("文件存放在应用内，卸载会清除。另存到系统目录会额外占用一份空间。")
                if (m.loading || m.exportBusy) LinearProgressIndicator(Modifier.fillMaxWidth())
                else if (m.saved.isEmpty()) Caption("此处还没有文件。")
            }
        }
        items(m.saved, key = { it.file.path }) { entry ->
            Panel {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Column(Modifier.weight(1f)) {
                        Text(entry.file.name, fontWeight = FontWeight.Medium, maxLines = 3, overflow = TextOverflow.Ellipsis)
                        Caption(if (entry.directory) "文件夹" else size(entry.size))
                    }
                    if (entry.directory) {
                        TextButton(onClick = { m.openFolder(entry) }) { Text("打开") }
                    } else {
                        OutlinedButton(enabled = !m.exportBusy, onClick = {
                            if (m.beginExport(entry)) save.launch(entry.file.name)
                        }) { Text("另存为") }
                    }
                }
            }
        }
    }
}
