package com.landrop.android

import android.app.Application
import android.net.Uri
import android.os.Build
import android.util.Log
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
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

internal enum class Page(val title: String) { Send("发送"), Transfers("传输"), Inbox("收件箱") }
internal data class SavedFile(val file: File, val directory: Boolean, val size: Long)

// Keep the selected URI grants, active producer and native instance together
// across Activity recreation. Nothing is retained in a destroyed Activity.
internal class DropModel(application: Application) : AndroidViewModel(application) {
    private val resolver = application.contentResolver
    private val root = application.filesDir.resolve("downloads")
    private val handle = Native.nativeStart(Build.MODEL, application.filesDir.absolutePath)
    private var producing: Job? = null
    private var listing: Job? = null
    private var dismissed = emptySet<String>()
    private var exportSource: File? = null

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

    val busy get() = reading || submitting || sendingId != null
    val selectedDevice get() = snapshot?.devices?.find { it.id == selectedId }
    val incoming get() = snapshot?.jobs?.find { it.id == incomingId && it.pending }
    val folderName get() = if (folder == root) "" else folder.relativeTo(root).path

    init {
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
            sendingId = null
            if (job?.phase == "completed") selection = null
        } else if (job.phase == "transferring" && producing == null) {
            val batch = selection ?: return cancel(id)
            producing = viewModelScope.launch {
                try {
                    withContext(Dispatchers.IO) { resolver.sendApproved(handle, id, batch) }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    // Never log a URI, a filename, a PIN or provider exception text.
                    Log.w("LanDrop", "Document transfer: ${e.javaClass.simpleName}")
                    if (Native.nativeCancel(handle, id)) {
                        error = when (e) {
                            is SourceChanged -> "源文件大小已变化，本批已停止。请重新选择文件。"
                            is SecurityException -> "所选文件的访问权限已失效，请重新选择。"
                            is FileNotFoundException -> "找不到源文件，可能已被移动或删除。请重新选择。"
                            is TransferEnded -> "传输已经中断，请查看任务状态。"
                            else -> "无法读取源文件，请检查文件或先保存到本机。"
                        }
                    }
                }
            }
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
        submitting = true
        error = ""
        viewModelScope.launch {
            try {
                val reply = withContext(Dispatchers.IO) {
                    Native.nativeOffer(handle, deviceId, pin, batch.manifest())?.let { JSONObject(it) }
                }
                if (reply == null || !reply.has("transfer_id")) {
                    error = reply?.optString("error") ?: "未能提交发送请求"
                } else {
                    sendingId = reply.getString("transfer_id")
                    show(Page.Transfers)
                }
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
        Native.nativeDestroy(handle)
        super.onCleared()
    }
}
