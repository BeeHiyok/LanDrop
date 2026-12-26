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
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.ViewModelProvider

class MainActivity : ComponentActivity() {
    private lateinit var model:DropModel
    override fun onStart(){super.onStart();model.foreground(true)}
    override fun onStop(){model.foreground(false);super.onStop()}
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        model = ViewModelProvider(this)[DropModel::class.java]
        setContent { LanDrop(model) }
    }
}

internal val Blue = Color(0xFF205EE6)
internal val Ink = Color(0xFF14223C)
internal val Muted = Color(0xFF52637A)
internal val Green = Color(0xFF007761)
internal val Rose = Color(0xFFAE303E)
internal val Paper = Color(0xFFF2F5FA)
private val PanelShape = RoundedCornerShape(20.dp)

@Composable
private fun size(n: Long) = Formatter.formatShortFileSize(LocalContext.current, n)

@Composable
internal fun Caption(text: String, color: Color = Muted) {
    Text(text, color = color, style = MaterialTheme.typography.bodyMedium)
}

@Composable
internal fun Heading(text: String, modifier: Modifier = Modifier) {
    Text(text, modifier, color = Ink, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
}

@Composable
internal fun Panel(content: @Composable ColumnScope.() -> Unit) {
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
    val receiveFolder = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree(), m::chooseReceiveLocation)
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
                    TextButton(onClick={m.panel(Tool.Settings)},contentPadding=PaddingValues(4.dp),modifier=Modifier.widthIn(min=48.dp)){
                        Text("设置",fontWeight=FontWeight.SemiBold)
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
                if (!state?.warning.isNullOrBlank()) Row(verticalAlignment=Alignment.CenterVertically){
                    Text(state.warning,Modifier.weight(1f),color=Rose,fontSize=13.sp,maxLines=2,overflow=TextOverflow.Ellipsis)
                    TextButton(onClick={m.panel(Tool.Diagnostics)}){Text("查看原因")}
                }
                if (!m.sharedStorage) Row(
                    Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text("授权后，接收文件会直接保存到公共 Downloads/LanDrop 目录。",
                        Modifier.weight(1f), color = Rose, fontSize = 13.sp,
                        maxLines = 2, overflow = TextOverflow.Ellipsis)
                    TextButton(onClick = m::requestSharedStorage) { Text("授权共享目录") }
                }
                if (m.sharedStorage && m.page == Page.Inbox) {
                    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                        Text("接收位置：${m.folderName.ifEmpty { "当前共享目录" }}", Modifier.weight(1f), color = Muted, fontSize = 13.sp)
                        TextButton(onClick = { receiveFolder.launch(null) }) { Text("更改位置") }
                    }
                }
                Box(Modifier.weight(1f).fillMaxWidth()) {
                    when (m.page) {
                        Page.Send -> SendPane(m)
                        Page.Transfers -> Transfers(m, jobs)
                        Page.Inbox -> Inbox(m)
                    }
                }
            }
        }
        m.tool?.let { tool->key(tool){NetworkTools(m,tool)} }
        if(m.tool==null) m.pairing?.let{device->PairDialog(m,device)}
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
                Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(10.dp)) {
                    Button(onClick={m.panel(Tool.Scan)},enabled=!m.busy && !m.networkBusy,
                        modifier=Modifier.weight(1f).heightIn(min=48.dp),shape=RoundedCornerShape(16.dp)){
                        Text("扫码连接",fontWeight=FontWeight.SemiBold)
                    }
                    OutlinedButton(onClick={m.panel(Tool.Connect)},enabled=!m.busy && !m.networkBusy,
                        modifier=Modifier.weight(1f).heightIn(min=48.dp),shape=RoundedCornerShape(16.dp)){
                        Text("手动连接",fontWeight=FontWeight.SemiBold)
                    }
                }
            }
            item {
                Panel {
                    Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically){
                        Heading("附近设备",Modifier.weight(1f))
                        TextButton(onClick={m.refresh()}){Text("刷新")}
                    }
                    if (devices.isEmpty()) NoDevices(m)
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
                                Caption("在线 · "+(if (device.paired) "已配对" else "首次需配对") + " · " + device.address.substringBefore(':'),if(selected)Blue else Green)
                            }
                            RadioButton(selected, onClick = null, enabled = !m.busy)
                        }
                    }
                }
            }
            item {
                m.snapshot?.takeIf { it.port != 0 }?.let { Caption("本机接收端口 · ${it.port}") }
                Caption("对方同意后才会传输。请保持应用打开，仅在可信局域网使用。")
            }
            val offline=m.snapshot?.net?.history.orEmpty().filter{h->devices.none{it.id==h.id}}
            if(offline.isNotEmpty())item{HistoryPanel(m,offline)}
        }
        Button(
            enabled = pending != null || (!m.busy && target != null && batch != null),
            onClick = {
                if (pending != null) m.show(Page.Transfers)
                else if (target != null) {
                    if (target.paired) m.send(target.id, "") else m.pair(target)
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
                Caption(if (m.sharedStorage) "文件直接保存到公共 Downloads/LanDrop/downloads；应用内仍保留收件箱索引。"
                    else "当前未授权共享目录，文件暂存于应用目录；授权后重启即可直接保存到公共 Downloads/LanDrop。")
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
                        TextButton(onClick = { m.open(entry) }) { Text("直接打开") }
                        OutlinedButton(enabled = !m.exportBusy, onClick = {
                            if (m.beginExport(entry)) save.launch(entry.file.name)
                        }) { Text("另存为") }
                    }
                }
            }
        }
    }
}
