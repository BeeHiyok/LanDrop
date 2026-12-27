package com.landrop.android

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.os.SystemClock
import android.provider.Settings
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLocale
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.text.SimpleDateFormat
import java.util.Date

@Composable
internal fun PairDialog(m:DropModel,device:Device) {
    var value by remember(device.id,m.pairMessage) { mutableStateOf(TextFieldValue("")) }
    var focused by remember { mutableStateOf(false) }
    val focus=remember { FocusRequester() }
    val keyboard=LocalSoftwareKeyboardController.current
    val valid=value.text.length==6 && m.selectedDevice?.id==device.id && !m.busy
    fun send() {
        if(valid){
            keyboard?.hide()
            m.pair(null)
            m.send(device.id,value.text)
        }
    }
    AlertDialog(
        onDismissRequest={m.pair(null)},
        title={ Text("连接到 "+device.name,fontSize=19.sp,fontWeight=FontWeight.Bold) },
        text={
            Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),verticalArrangement=Arrangement.spacedBy(16.dp)){
                Caption("请输入对方显示的六位配对码。配对后，仍需对方确认接收。")
                BasicTextField(
                    value=value,
                    onValueChange={next->
                        val digits=next.text.filter{it in '0'..'9'}.take(6)
                        val cursor=next.text.take(next.selection.start).count{it in '0'..'9'}.coerceAtMost(digits.length)
                        value=if(next.text==digits)next else TextFieldValue(digits,TextRange(cursor))
                    },
                    modifier=Modifier.fillMaxWidth().focusRequester(focus).onFocusChanged{focused=it.isFocused}
                        .semantics { contentDescription="六位配对码" },
                    singleLine=true, textStyle=TextStyle(fontSize=22.sp,color=Color.Transparent),
                    cursorBrush=SolidColor(Color.Transparent),
                    keyboardOptions=KeyboardOptions(keyboardType=KeyboardType.Number,imeAction=ImeAction.Done),
                    keyboardActions=KeyboardActions(onDone={send()}),
                    decorationBox={inner->
                        Box(Modifier.fillMaxWidth(),contentAlignment=Alignment.CenterStart){
                            Box(Modifier.fillMaxWidth()){inner()}
                            Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(6.dp)){
                                repeat(6){ i->
                                    val here=focused && i==value.selection.end.coerceAtMost(5)
                                    val digit=value.text.getOrNull(i)
                                    Box(Modifier.weight(1f).height(52.dp)
                                        .clip(RoundedCornerShape(11.dp)).background(if(here || digit!=null) Color.White else Paper)
                                        .border(if(here)2.dp else 1.dp,if(here)Blue else Color(0xFFDAE3F2),RoundedCornerShape(11.dp))
                                        .clickable{
                                            value=value.copy(selection=TextRange(i.coerceAtMost(value.text.length)))
                                            focus.requestFocus()
                                            keyboard?.show()
                                        },contentAlignment=Alignment.Center){
                                        if(digit!=null) Text(digit.toString(),fontSize=23.sp,fontWeight=FontWeight.SemiBold,color=Ink)
                                        if(here) Box(Modifier.offset(x=if(digit==null)0.dp else if(value.selection.end==6)11.dp else (-11).dp)
                                            .width(2.dp).height(24.dp).background(Blue))
                                    }
                                }
                            }
                        }
                    }
                )
                if(m.pairMessage.isNotBlank())Caption(m.pairMessage,Rose)
                if(m.selectedDevice?.id!=device.id)Caption("设备已离线，请重新连接。",Rose)
                LaunchedEffect(Unit){focus.requestFocus();keyboard?.show()}
            }
        },
        confirmButton={Button(enabled=valid,onClick={send()}){Text("配对并发送")}},
        dismissButton={TextButton(onClick={m.pair(null)}){Text("取消")}}
    )
}

@Composable
internal fun NoDevices(m:DropModel){
    val net=m.snapshot?.net
    val ctx=LocalContext.current
    when {
        net==null->Caption("正在启动传输服务…")
        net.udpError.isNotEmpty()->{
            Heading("自动发现暂时不可用")
            Caption("仍可通过扫码或输入地址连接。")
            TextButton(onClick={m.panel(Tool.Diagnostics)}){Text("查看原因")}
        }
        net.ip.isBlank()->{
            Heading("当前未连接到局域网")
            Caption("请连接 Wi-Fi 或其他可用局域网后重试。")
            TextButton(onClick={runCatching {ctx.startActivity(Intent(Settings.ACTION_WIFI_SETTINGS))}}){Text("打开网络设置")}
        }
        m.scanning->Caption("正在查找附近设备…")
        else->{
            Heading("没有发现附近设备")
            Caption("请确认两台设备在同一局域网，且电脑端 LanDrop 已启动。后台会继续查找。")
            TextButton(onClick={m.refresh()}){Text("重新查找")}
        }
    }
}

@Composable
internal fun HistoryPanel(m:DropModel,offline:List<History>){
    val locale=LocalLocale.current.platformLocale
    Panel{
        Heading("历史设备")
        for(h in offline){
            Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically){
                Column(Modifier.weight(1f)){
                    Text(h.name,color=Ink,fontWeight=FontWeight.SemiBold)
                    val time=SimpleDateFormat("MM-dd HH:mm",locale).format(Date(h.last))
                    Caption("当前离线 · 上次连接 $time")
                }
                TextButton(enabled=!m.networkBusy && !m.busy,
                    onClick={m.network("reconnect","id" to h.id)}){Text("重新连接")}
            }
        }
    }
}

@Composable
internal fun NetworkTools(m:DropModel,tool:Tool) {
    val state=m.snapshot?:return
    val ctx=LocalContext.current
    val export=rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("text/plain")){dest->
        if(dest!=null){
            val message=if(runCatching{
                    checkNotNull(ctx.contentResolver.openOutputStream(dest,"wt")).bufferedWriter().use{it.write(m.details)}
                }.isSuccess) "诊断日志已导出" else "保存失败，请检查目标目录。"
            Toast.makeText(ctx,message,Toast.LENGTH_SHORT).show()
        }
    }
    val title=when(tool){
        Tool.Settings->"网络与端口"
        Tool.Connect->"手动连接"
        Tool.Scan->"扫码连接"
        Tool.Display->"本机二维码"
        Tool.Diagnostics->"网络诊断"
    }
    Dialog(onDismissRequest={m.panel(null)},properties=DialogProperties(usePlatformDefaultWidth=false)) {
        Box(Modifier.fillMaxWidth().padding(horizontal=14.dp,vertical=12.dp).imePadding(),contentAlignment=Alignment.Center){
            Surface(shape=RoundedCornerShape(24.dp),color=Color.White, modifier=Modifier.widthIn(max=520.dp).fillMaxWidth()) {
                Column(Modifier.padding(horizontal=18.dp,vertical=12.dp)){
                    Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically){
                        Text(title,fontSize=21.sp,fontWeight=FontWeight.Bold,modifier=Modifier.weight(1f))
                        TextButton(onClick={m.panel(null)}){Text("关闭")}
                    }
                    Column(Modifier.fillMaxWidth().weight(1f,fill=false).verticalScroll(rememberScrollState())
                        .padding(bottom=8.dp),verticalArrangement=Arrangement.spacedBy(12.dp)){
                        if(tool!=Tool.Scan) {
                            val status=if(state.net.ip.isEmpty())"未连接到局域网" else
                                "${state.net.adapter}  ·  ${state.net.ip}  ·  TCP ${state.port.takeIf{it>0}?:"未监听"}"
                            Caption(status)
                        }
                        when(tool){
                            Tool.Settings->SettingsForm(m,state)
                            Tool.Connect->ConnectForm(m)
                            Tool.Scan->ScanForm(m)
                            Tool.Display->DisplayForm(m)
                            Tool.Diagnostics->{
                                Caption("默认不记录配对码、二维码凭据或文件正文。")
                                Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(5.dp)){
                                    TextButton(onClick={m.network("retry")},enabled=!m.networkBusy){Text("重新检测")}
                                    TextButton(onClick={
                                        ctx.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText("LanDrop",m.details))
                                        Toast.makeText(ctx,"已复制诊断信息",Toast.LENGTH_SHORT).show()
                                    }){Text("复制")}
                                    TextButton(onClick={export.launch("LanDrop-diagnostics.txt")}){Text("导出日志")}
                                }
                                Text(m.details,Modifier.fillMaxWidth().background(Paper,RoundedCornerShape(14.dp)).padding(12.dp),
                                    color=Ink,fontSize=13.sp,lineHeight=21.sp)
                                OutlinedButton(onClick={m.panel(Tool.Settings)},modifier=Modifier.fillMaxWidth()){Text("网络与端口")}
                            }
                        }
                    }
                    if(m.networkBusy) LinearProgressIndicator(Modifier.fillMaxWidth())
                    if(m.networkMessage.isNotBlank()) Caption(m.networkMessage,if(m.networkError)Rose else Green)
                }
            }
        }
    }
}
@Composable
private fun SettingsForm(m:DropModel,state:Snapshot){
    val n=state.net
    var tcp by remember { mutableStateOf(n.tcp) }
    var udp by remember { mutableStateOf(n.udp) }
    var custom by remember { mutableStateOf(n.tcp.isNotEmpty()) }
    var mdns by remember { mutableStateOf(n.mdns) }
    val editable=!m.networkBusy && state.jobs.none{!it.finished} && !m.busy
    fun apply(op:String){
        if(custom && tcp.isEmpty()){m.networkFail("请填写自定义 TCP 端口");return}
        m.network(op,"tcp" to if(custom) tcp else "","udp" to udp,"mdns" to mdns)
    }
    Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.spacedBy(8.dp)){
        OutlinedButton(modifier=Modifier.weight(1f),onClick={m.panel(Tool.Display)},enabled=!m.networkBusy){Text("本机二维码")}
        OutlinedButton(modifier=Modifier.weight(1f),onClick={m.panel(Tool.Diagnostics)},enabled=!m.networkBusy){Text("网络诊断")}
    }
    if(n.tcpError.isNotBlank())Caption(n.tcpError,Rose)
    if(n.udpError.isNotBlank())Caption(n.udpError,Rose)
    Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically){
        Column(Modifier.weight(1f)){
            Heading("自定义接收端口")
            Caption(if(custom)"保存后，下次启动沿用此端口" else "TCP 自动分配 · 当前 ${state.port}")
        }
        Switch(checked=custom,onCheckedChange={
            custom=it
            if (it && tcp.isEmpty())tcp=state.port.takeIf{it>0}?.toString().orEmpty()
        })
    }
    if(custom) NumberField("TCP 文件传输端口",tcp){tcp=it}
    NumberField("UDP 发现端口",udp){udp=it}
    Caption("端口 1–65535，推荐 1024 以上。两端 UDP 应相同，默认 39001。")
    Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically){
        Heading("mDNS 辅助发现",Modifier.weight(1f))
        Switch(checked=mdns,onCheckedChange={mdns=it})
    }
    Row(Modifier.fillMaxWidth(),horizontalArrangement=Arrangement.SpaceBetween){
        TextButton(onClick={ custom=false;tcp="";udp="39001";mdns=true }){Text("恢复默认")}
        TextButton(onClick={apply("check")},enabled=!m.networkBusy){Text("检测端口")}
    }
    if(!editable)Caption("等待或传输结束后可应用新设置。")
    Button(onClick={apply("apply")},enabled=editable,modifier=Modifier.fillMaxWidth()){Text("保存并应用")}
    Caption("LanDrop 0.3.6 · 仅在可信局域网使用")
}
@Composable
private fun NumberField(label:String,value:String,onChange:(String)->Unit){
    OutlinedTextField(value=value,onValueChange={if(it.length<=5 && it.all{c->c in '0'..'9'})onChange(it)},
        keyboardOptions=KeyboardOptions(keyboardType=KeyboardType.Number),label={Text(label)},singleLine=true,
        modifier=Modifier.fillMaxWidth())
}
@Composable
private fun ConnectForm(m:DropModel){
    var address by remember { mutableStateOf("") }
    var port by remember { mutableStateOf("") }
    var code by remember { mutableStateOf("") }
    Caption("输入对方显示的 IPv4 地址和 TCP 文件传输端口，而非 Web 端口。")
    OutlinedTextField(value=address,onValueChange={address=it.filter{ch->ch in '0'..'9'||ch=='.'}.take(15)},
        label={Text("对方 IP 地址")},placeholder={Text("例如 192.168.1.23")},singleLine=true,
        keyboardOptions=KeyboardOptions(keyboardType=KeyboardType.Decimal),modifier=Modifier.fillMaxWidth())
    NumberField("TCP 端口",port){port=it}
    OutlinedTextField(value=code,onValueChange={code=it.filter{c->c in '0'..'9'}.take(6)},
        label={Text("六位配对码（选填）")},singleLine=true,keyboardOptions=KeyboardOptions(keyboardType=KeyboardType.Number),
        modifier=Modifier.fillMaxWidth())
    Caption("留空时在首次发送前配对。连接后，接收端仍需单独同意每批文件。")
    Button(onClick={ m.network("dial","address" to "$address:$port","pin" to code);code="" },
        enabled=!m.networkBusy && address.isNotBlank() && port.isNotBlank() && (code.isEmpty()||code.length==6),
        modifier=Modifier.fillMaxWidth()){ Text("连接设备") }
}
@Composable
private fun ScanForm(m:DropModel){
    val ctx=LocalContext.current
    var camera by remember { mutableStateOf(false) }
    val permission=rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()){ok->
        camera=ok
        if(!ok)m.networkFail("未授予相机权限。可从相册选择二维码，或改用手动连接。")
    }
    val gallery=rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument(),m::scanImage)
    Caption("打开电脑的「连接设置」，扫描屏幕上的二维码。图片和相机画面只在本机识别。")
    if(camera){
        AndroidView(factory={context->CameraPreview(context){text->
            camera=false
            if(text==null)m.networkFail("无法打开相机。请检查授权或从相册选择。")
            else m.network("scan","link" to text)
        }},modifier=Modifier.fillMaxWidth().aspectRatio(1f).clip(RoundedCornerShape(18.dp)))
        Caption("请将完整的连接二维码放在画面中央。")
    }else{
        Box(Modifier.fillMaxWidth().height(145.dp).background(Paper,RoundedCornerShape(16.dp)),contentAlignment=Alignment.Center){
            Button(onClick={
                if(ctx.checkSelfPermission(Manifest.permission.CAMERA)==PackageManager.PERMISSION_GRANTED)camera=true
                else permission.launch(Manifest.permission.CAMERA)
            },enabled=!m.networkBusy){Text("使用相机扫码")}
        }
    }
    OutlinedButton(onClick={camera=false;gallery.launch(arrayOf("image/*"))},
        enabled=!m.networkBusy,modifier=Modifier.fillMaxWidth()){Text("从相册识别")}
    TextButton(onClick={m.panel(Tool.Connect)},enabled=!m.networkBusy,modifier=Modifier.fillMaxWidth()){Text("改用手动连接")}
}
@Composable
private fun DisplayForm(m:DropModel){
    var seconds by remember{ mutableIntStateOf(0) }
    LaunchedEffect(m.linkUntil){
        while(true) {
            seconds=((m.linkUntil-SystemClock.elapsedRealtime()+999L)/1000L).toInt().coerceAtLeast(0)
            if(seconds==0)break
            delay(500)
        }
    }
    val code=m.link
    if(code.isNotEmpty() && seconds>0){
        val bitmap by produceState<android.graphics.Bitmap?>(null,code){ value=withContext(Dispatchers.Default){encodeImage(code)} }
        bitmap?.let{Image(it.asImageBitmap(),contentDescription="一次性配对二维码",modifier=Modifier.fillMaxWidth().aspectRatio(1f))}
        Caption("剩余 $seconds 秒 · 仅可使用一次",Blue)
    } else if(!m.networkBusy) Caption("二维码不可用或已失效，请刷新。",Rose)
    Caption("请用另一台设备上的 LanDrop 扫码。配对不等于接收文件。")
    OutlinedButton(onClick={m.network("local_qr")},enabled=!m.networkBusy,modifier=Modifier.fillMaxWidth()){Text("刷新二维码")}
}
