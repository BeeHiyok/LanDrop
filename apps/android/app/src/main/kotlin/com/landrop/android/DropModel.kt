package com.landrop.android

import android.app.Application
import android.net.Uri
import android.provider.DocumentsContract
import android.os.Environment
import android.net.ConnectivityManager
import android.net.Network
import android.net.wifi.WifiManager
import android.os.SystemClock
import android.os.Build
import android.util.Log
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.File
import java.io.FileNotFoundException
import java.nio.file.Files
import android.content.ActivityNotFoundException
import android.content.Intent
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider

internal enum class Tool { Settings, Connect, Scan, Display, Diagnostics }

// singleTask prevents a second Activity stack. This process-local counter
// also covers overlapping owners during recreation or explicit launches.
internal object RuntimeOwner {
    private var handle=0L
    private var refs=0
    @Synchronized fun acquire(app:Application):Long {
        if (handle==0L) {
            val product=Build.MODEL
            val maker=Build.MANUFACTURER
            val name=if (product.startsWith(maker,true)) product else "$maker $product"
            handle=Native.nativeStart(name,receiveRoot(app).absolutePath)
        }
        if (handle!=0L) refs++
        return handle
    }
    @Synchronized fun release(value:Long) {
        if (value!=0L && value==handle && --refs==0) {
            Native.nativeDestroy(value)
            handle=0L
        }
    }
}

internal enum class Page(val title: String) { Send("发送"), Transfers("传输"), Inbox("收件箱") }
internal data class SavedFile(val file: File, val directory: Boolean, val size: Long)

// Keep the selected URI grants, active producer and native instance together
// across Activity recreation. Nothing is retained in a destroyed Activity.
internal class DropModel(application: Application) : AndroidViewModel(application) {
    private val resolver = application.contentResolver
    private var root = receiveRoot(application)
    private val handle = RuntimeOwner.acquire(application)
    private val connectivity=application.getSystemService(ConnectivityManager::class.java)
    private val wifi=application.applicationContext.getSystemService(WifiManager::class.java)
    private var multicast:WifiManager.MulticastLock?=null
    private val observer=object:ConnectivityManager.NetworkCallback(){
        override fun onAvailable(network:Network){ viewModelScope.launch { refresh() } }
        override fun onLost(network:Network){ viewModelScope.launch { refresh() } }
    }
    var scanning by mutableStateOf(true)
        private set
    private var scanStart=SystemClock.elapsedRealtime()
    var tool by mutableStateOf<Tool?>(null)
        private set
    var networkBusy by mutableStateOf(false)
        private set
    var networkMessage by mutableStateOf("")
        private set
    var networkError by mutableStateOf(false)
        private set
    var details by mutableStateOf("")
        private set
    var link by mutableStateOf("")
        private set
    var linkUntil by mutableLongStateOf(0L)
        private set
    var pairing by mutableStateOf<Device?>(null)
        private set
    var pairMessage by mutableStateOf("")
        private set
    private var requestedPin:Device?=null
    private var producing: Job? = null
    private var listing: Job? = null
    private var dismissed = emptySet<String>()
    private var exportSource: File? = null
    private val cachedSources = mutableMapOf<String, File>()

    var page by mutableStateOf(Page.Send)
        private set
    var snapshot by mutableStateOf<Snapshot?>(null)
        private set
    var selection by mutableStateOf<Selection?>(null)
        private set
    var selectedId by mutableStateOf<String?>(null)
        private set
    var reading by mutableStateOf(false)
        private set
    var submitting by mutableStateOf(false)
        private set
    var sendingId by mutableStateOf<String?>(null)
        private set
    var incomingId by mutableStateOf<String?>(null)
        private set
    var folder by mutableStateOf(root)
        private set
    var saved by mutableStateOf<List<SavedFile>>(emptyList())
        private set
    var loading by mutableStateOf(false)
        private set
    var exportBusy by mutableStateOf(false)
        private set
    var error by mutableStateOf(if (handle == 0L) "传输核心启动失败，请重新打开应用" else "")
        private set
    var sharedStorage by mutableStateOf(hasSharedStorageAccess())
        private set

    val busy get() = reading || submitting || sendingId != null
    val selectedDevice get() = snapshot?.devices?.find { it.id == selectedId }
    val incoming get() = snapshot?.jobs?.find { it.id == incomingId && it.pending }
    val folderName get() = if (folder == root) "" else folder.relativeTo(root).path

    init {
        if (handle != 0L) TransferService.start(application)
        if(handle!=0L) runCatching { connectivity?.registerDefaultNetworkCallback(observer) }
        if (handle != 0L) viewModelScope.launch {
            while (true) {
                val outgoingAtRead = sendingId
                val next = withContext(Dispatchers.Default) {
                    Native.nativeSnapshot(handle)?.let(Snapshot::decode)
                }
                if (next == null) {
                    error = "无法读取传输状态，请重新打开应用"
                    break
                }
                reconcile(next, outgoingAtRead)
                delay(if (next.jobs.any { !it.finished }) 200L else 600L)
            }
        }
    }

    private fun reconcile(next: Snapshot, outgoingAtRead: String?) {
        val previous = snapshot
        snapshot = next
        if (previous?.net?.epoch != next.net.epoch) {
            scanStart=SystemClock.elapsedRealtime()
            if (previous!=null && tool==Tool.Display) link=""
        }
        scanning=SystemClock.elapsedRealtime()-scanStart<5000
        if (tool==Tool.Display && !next.net.qrAlive && link.isNotBlank() &&
            linkUntil-SystemClock.elapsedRealtime() < 88500L) link=""
        if (page == Page.Inbox && next.jobs.any { job ->
            job.incoming && job.phase == "completed" &&
                previous?.jobs?.none { it.id == job.id && it.phase == "completed" } != false
        }) listFiles(folder)

        val pending = next.jobs.filter { it.pending }.map { it.id }
        dismissed = dismissed.intersect(pending.toSet())
        if (incomingId !in pending) incomingId = pending.lastOrNull { it !in dismissed }

        val id = sendingId ?: return
        // An old snapshot can return after nativeOffer. Only a subsequent
        // snapshot can tell us a completed job has aged out of recent history.
        if (id != outgoingAtRead) return
        val job = next.jobs.find { it.id == id }
        if (job == null || job.finished) {
            producing?.cancel()
            producing = null
            TransferService.cancel(id)
            cachedSources.remove(id)?.deleteRecursively()
            sendingId = null
            if (job?.phase == "completed") selection = null
            val retry=requestedPin
            requestedPin=null
            if (job?.phase=="failed" && job.message.contains("配对失败") && retry!=null) {
                page=Page.Send
                pairing=retry
                pairMessage=job.message
            }
        } else if (job.phase == "transferring" && producing == null) {
            val batch = selection ?: return cancel(id)
            // Legacy stream uploads are pumped by the foreground service. New
            // sends use the repeatable private cache and do not enter here.
            TransferService.submit(getApplication(), handle, id, batch)
            producing = Job()
        }
    }

    fun foreground(visible:Boolean) {
        sharedStorage = hasSharedStorageAccess()
        if(visible) {
            if (multicast==null) runCatching {
                multicast=wifi?.createMulticastLock("LanDrop-discovery")?.also { it.setReferenceCounted(false);it.acquire() }
            }
            refresh()
        } else {
            runCatching { multicast?.let { if(it.isHeld) it.release() } }
            multicast=null
        }
    }
    fun refresh(){
        scanStart=SystemClock.elapsedRealtime()
        scanning=true
        if(handle!=0L) Native.nativeNetwork(handle,"{\"op\":\"refresh\"}")
    }
    fun requestSharedStorage() {
        if (!sharedStorage && !openSharedStorageSettings(getApplication<Application>())) {
            error = "无法打开授权页面，请在系统设置中手动允许 LanDrop 访问所有文件。"
        }
    }
    fun chooseReceiveLocation(uri: Uri?) {
        if (uri == null) return
        if (!hasSharedStorageAccess()) { error = "请先授权全盘文件访问"; return }
        try {
            val documentId = DocumentsContract.getTreeDocumentId(uri)
            require(documentId.startsWith("primary:")) { "请选择本机主存储目录" }
            val relative = documentId.removePrefix("primary:")
            val selected = Environment.getExternalStorageDirectory().resolve(relative)
            require(selected.isDirectory) { "选择的目录不存在" }
            require(Native.nativeSetDownloadDir(handle, selected.absolutePath)) { "无法设置接收目录" }
            root = selected
            folder = selected
            listFiles(selected)
            error = ""
        } catch (e: Exception) {
            error = e.message ?: "无法设置接收目录"
        }
    }
    fun pair(device:Device?) {
        pairing=device
        pairMessage=""
    }
    fun panel(next:Tool?) {
        if(tool==Tool.Display && next!=Tool.Display){
            Native.nativeNetwork(handle,"{\"op\":\"revoke\"}")
            link=""
        }
        tool=next
        networkMessage=""
        networkError=false
        if(next==Tool.Display) network("local_qr")
        if(next==Tool.Diagnostics) network("diag")
    }
    fun networkFail(why:String) { networkMessage=why;networkError=true }
    fun network(op:String,vararg args:Pair<String,Any>){
        if(networkBusy)return
        val request=JSONObject().put("op",op)
        for((k,v) in args)request.put(k,v)
        networkMessage=""
        networkError=false
        networkBusy=true
        viewModelScope.launch {
            try {
                val j=withContext(Dispatchers.IO){
                    Native.nativeNetwork(handle,request.toString())?.let{JSONObject(it)}
                }
                when {
                    j==null -> networkFail("无法获取网络服务状态")
                    j.has("error") -> {
                        val message=j.optString("error")
                        networkFail(message)
                        if(tool==null) error=message
                    }
                    j.has("device") -> {
                        val dev=j.getJSONObject("device")
                        selectedId=dev.getString("id")
                        page=Page.Send
                        error=""
                        panel(null)
                        notify((if(dev.getBoolean("paired")) "已配对 · " else "已连接 · ")+dev.getString("name"))
                    }
                    op=="diag" -> details=j.getString("text")
                    op=="local_qr" -> {
                        if(tool==Tool.Display){
                            link=j.getString("link")
                            linkUntil=SystemClock.elapsedRealtime()+j.getLong("ttl")*1000
                        } else Native.nativeNetwork(handle,"{\"op\":\"revoke\"}")
                    }
                    op=="check" -> networkMessage="端口检测通过。保存时将重新绑定并验证。"
                    op=="apply" -> { networkMessage="网络设置已保存并生效。";refresh() }
                    op=="retry" -> {
                        refresh()
                        details=withContext(Dispatchers.IO){
                            Native.nativeNetwork(handle,"{\"op\":\"diag\"}")?.let{JSONObject(it).optString("text")}
                        }.orEmpty()
                        networkMessage="已重新检测网络服务"
                    }
                }
            } catch (e:CancellationException) {
                throw e
            } catch (_:Exception) {
                networkFail("网络操作未完成，请检查目标设备")
            } finally{ networkBusy=false }
        }
    }
    fun scanImage(uri:Uri?) {
        if(uri==null || networkBusy)return
        networkBusy=true
        networkMessage=""
        viewModelScope.launch {
            val code=try {withContext(Dispatchers.IO) { decodeImage(resolver,uri) }}
                catch (e:CancellationException){throw e}
                catch (_:Exception){null}
                finally {networkBusy=false}
            if(tool!=Tool.Scan)return@launch
            if(code==null) networkFail("没有识别出二维码。请使用清晰、完整的二维码图片。")
            else network("scan","link" to code)
        }
    }
    fun show(next: Page) {
        page = next
        if (next == Page.Inbox) listFiles(folder)
    }
    fun clearError() { error = "" }
    fun choose(id: String) { if (!busy) selectedId = id }
    fun clear() { if (!busy) selection = null }

    private fun read(block: suspend () -> Selection) {
        if (busy) return
        reading = true
        error = ""
        viewModelScope.launch {
            try {
                selection = withContext(Dispatchers.IO) { block() }
            } catch (e: CancellationException) {
                throw e
            } catch (e: IllegalArgumentException) {
                error = e.message ?: "无法读取文件清单"
            } catch (_: SecurityException) {
                error = "所选文档的读取权限已失效，请重新选择文件或文件夹。"
            } catch (_: FileNotFoundException) {
                error = "源文件已移动或删除，请重新选择。"
            } catch (_: Exception) {
                error = "无法读取所选项目，请检查文件权限或选择本机文件。"
            } finally { reading = false }
        }
    }
    fun files(uris: List<Uri>) { if (uris.isNotEmpty()) read { resolver.selectFiles(uris) } }
    fun tree(uri: Uri?) { if (uri != null) read { resolver.selectFolder(uri) } }

    fun send(deviceId: String, pin: String) {
        val batch = selection ?: return
        if (busy) return
        if (selectedDevice?.id != deviceId) { error = "设备已离线，请重新选择"; return }
        requestedPin=selectedDevice
        submitting = true
        error = ""
        viewModelScope.launch {
            var cached: File? = null
            try {
                cached = withContext(Dispatchers.IO) {
                    resolver.cacheSelection(getApplication<Application>().cacheDir, batch)
                }
                val reply = withContext(Dispatchers.IO) {
                    Native.nativeOfferCached(handle, deviceId, pin, cached!!.absolutePath)
                        ?.let { JSONObject(it) }
                }
                if (reply == null || !reply.has("transfer_id")) {
                    cached!!.deleteRecursively()
                    cached = null
                    error = reply?.optString("error") ?: "未能提交发送请求"
                } else {
                    sendingId = reply.getString("transfer_id")
                    cachedSources[sendingId!!] = cached!!
                    // The Rust core owns a repeatable disk source now; no SAF
                    // producer is tied to the Activity lifecycle.
                    producing = Job()
                    show(Page.Transfers)
                }
            } catch (e: CancellationException) {
                cached?.deleteRecursively()
                throw e
            } catch (e: Exception) {
                cached?.deleteRecursively()
                error = e.message ?: "无法准备发送缓存"
            } finally { submitting = false }
        }
    }

    private fun notify(text: String) {
        Toast.makeText(getApplication<Application>(), text, Toast.LENGTH_SHORT).show()
    }

    fun review(id: String) {
        if (snapshot?.jobs?.any { it.id == id && it.pending } == true) incomingId = id
    }
    fun later(id: String) {
        if (id != incomingId) return
        dismissed = dismissed + id
        incomingId = null
        show(Page.Transfers)
    }
    fun decide(id: String, accept: Boolean) {
        if (id != incomingId) return
        if (!Native.nativeRespond(handle, id, accept)) notify("此请求已结束")
        later(id)
    }
    fun cancel(id: String) {
        if (!Native.nativeCancel(handle, id)) notify("此任务已结束")
        TransferService.cancel(id)
        if (sendingId == id) producing?.cancel()
    }

    private fun listFiles(dir: File) {
        listing?.cancel()
        loading = true
        listing = viewModelScope.launch {
            try {
                val entries = withContext(Dispatchers.IO) {
                    check(dir.canonicalFile.toPath().startsWith(root.canonicalFile.toPath()))
                    checkNotNull(dir.listFiles()).asSequence()
                        .filterNot { Files.isSymbolicLink(it.toPath()) ||
                            (dir == root && it.isDirectory && it.name.startsWith(".landrop-in-")) }
                        .map { SavedFile(it, it.isDirectory, it.length()) }
                        .sortedWith(compareByDescending<SavedFile> { it.directory }.thenBy { it.file.name })
                        .toList()
                }
                folder = dir
                saved = entries
                loading = false
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                loading = false
                error = "收件箱目录不可用"
            }
        }
    }
    fun openFolder(entry: SavedFile) { if (entry.directory && entry in saved) listFiles(entry.file) }
    fun up() { if (folder != root) folder.parentFile?.let(::listFiles) }

    fun open(entry: SavedFile) {
        if (entry.directory || entry !in saved || !entry.file.isFile) return
        val extension = entry.file.extension.lowercase()
        val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension)
            ?: "application/octet-stream"
        try {
            val uri = FileProvider.getUriForFile(
                getApplication(),
                "${getApplication<Application>().packageName}.fileprovider",
                entry.file,
            )
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, mime)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            getApplication<Application>().startActivity(
                Intent.createChooser(intent, "打开 ${entry.file.name}").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        } catch (_: ActivityNotFoundException) {
            error = "没有找到可以打开此文件的应用。"
        } catch (_: Exception) {
            error = "无法打开此文件，请先确认文件仍在共享目录中。"
        }
    }

    fun beginExport(entry: SavedFile): Boolean {
        if (exportBusy || entry.directory || entry !in saved) return false
        exportSource = entry.file
        exportBusy = true
        return true
    }
    fun export(destination: Uri?) {
        val file = exportSource
        exportSource = null
        if (file == null || destination == null) { exportBusy = false; return }
        viewModelScope.launch {
            try {
                withContext(Dispatchers.IO) {
                    check(destination.scheme == "content" && file.isFile)
                    check(file.canonicalFile.toPath().startsWith(root.canonicalFile.toPath()))
                    val bytes = file.length()
                    file.inputStream().use { input ->
                        checkNotNull(resolver.openOutputStream(destination, "wt")).use { output ->
                            val buffer = ByteArray(256 * 1024)
                            var copied = 0L
                            while (true) {
                                currentCoroutineContext().ensureActive()
                                val n = input.read(buffer)
                                if (n == -1) break
                                output.write(buffer, 0, n)
                                copied += n
                            }
                            check(copied == bytes)
                        }
                    }
                }
                notify("已另存一份，原文件仍在收件箱")
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                error = "另存失败，请检查目标目录和空间。原文件仍在收件箱。"
            } finally { exportBusy = false }
        }
    }
    override fun onCleared() {
        foreground(false)
        runCatching { connectivity?.unregisterNetworkCallback(observer) }
        sendingId?.let {
            producing?.cancel()
            TransferService.cancel(it)
            Native.nativeCancel(handle, it)
        }
        cachedSources.values.forEach { it.deleteRecursively() }
        cachedSources.clear()
        RuntimeOwner.release(handle)
        super.onCleared()
    }
}
