package com.landrop.android

import android.content.ContentResolver
import android.database.Cursor
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.provider.OpenableColumns
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import org.json.JSONObject
import java.io.IOException
import java.io.File
import java.util.UUID

private const val BLOCK = 1024 * 1024
private const val MAX_ITEMS = 32768
internal class SourceChanged : IOException()
internal class TransferEnded : IOException()

internal data class DocumentItem(val uri: Uri, val path: String, val bytes: Long, val directory: Boolean)

internal data class Selection(val entries: List<DocumentItem>) {
    val files = entries.count { !it.directory }
    val folders = entries.size - files
    val total = entries.fold(0L) { sum, item ->
        require(item.bytes <= Long.MAX_VALUE - sum) { "文件总大小超出支持范围" }
        sum + item.bytes
    }

    // Relative names and lengths only. Never expose content:// URIs or grants
    // to peers. The Rust core checks portable path rules and name conflicts.
    fun manifest(): String = buildString {
        append('[')
        entries.forEachIndexed { index, entry ->
            if (index != 0) append(',')
            append("{\"relative_path\":").append(JSONObject.quote(entry.path))
            append(",\"size\":").append(entry.bytes)
            append(",\"modified_unix\":0,\"is_dir\":").append(entry.directory).append('}')
        }
        append(']')
    }
}

private fun Cursor.document(uri: Uri, prefix: String, directory: Boolean): DocumentItem {
    val name = getString(getColumnIndexOrThrow(OpenableColumns.DISPLAY_NAME)).orEmpty()
    require(name.isNotBlank() && name != "." && name != ".." && '/' !in name && '\\' !in name) {
        "文档提供方返回了无效名称"
    }
    val relative = prefix + name
    require(relative.toByteArray().size <= 1024 && name.toByteArray().size <= 255) { "文件路径过长：$name" }
    val column = getColumnIndex(OpenableColumns.SIZE)
    val size = when {
        directory -> 0L
        column < 0 || isNull(column) -> -1L
        else -> getLong(column)
    }
    require(size >= 0) { "无法获取「$name」的大小，请先保存到本机再选择" }
    return DocumentItem(uri, relative, size, directory)
}

internal suspend fun ContentResolver.selectFiles(uris: List<Uri>): Selection {
    require(uris.size in 1..MAX_ITEMS) { "一次最多选择 $MAX_ITEMS 项" }
    val columns = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
    return Selection(uris.distinct().map { uri ->
        currentCoroutineContext().ensureActive()
        require(uri.scheme == ContentResolver.SCHEME_CONTENT) { "只能选择系统文件提供方中的文档" }
        query(uri, columns, null, null, null)?.use {
            if (it.moveToFirst()) it.document(uri, "", false) else null
        } ?: throw IOException("无法读取文件信息")
    })
}

internal suspend fun ContentResolver.selectFolder(tree: Uri): Selection {
    require(tree.scheme == ContentResolver.SCHEME_CONTENT && DocumentsContract.isTreeUri(tree)) {
        "请选择可读取的目录"
    }
    val columns = arrayOf(Document.COLUMN_DOCUMENT_ID, Document.COLUMN_MIME_TYPE,
        OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
    val rootId = DocumentsContract.getTreeDocumentId(tree)
    val rootUri = DocumentsContract.buildDocumentUriUsingTree(tree, rootId)
    val root = query(rootUri, columns, null, null, null)?.use {
        if (!it.moveToFirst() || it.getString(it.getColumnIndexOrThrow(Document.COLUMN_MIME_TYPE)) != Document.MIME_TYPE_DIR)
            null else it.document(rootUri, "", true)
    } ?: throw IOException("无法读取目录信息")

    // Breadth first: hold at most one provider cursor, keep empty directories,
    // and reject cyclic provider trees rather than following them recursively.
    val all = mutableListOf(root)
    val queue = ArrayDeque<Pair<String, String>>()
    queue.add(rootId to root.path)
    val seen = hashSetOf(rootId)
    while (queue.isNotEmpty()) {
        currentCoroutineContext().ensureActive()
        val (parentId, parentPath) = queue.removeFirst()
        val children = DocumentsContract.buildChildDocumentsUriUsingTree(tree, parentId)
        query(children, columns, null, null, null)?.use { cursor ->
            val idColumn = cursor.getColumnIndexOrThrow(Document.COLUMN_DOCUMENT_ID)
            val typeColumn = cursor.getColumnIndexOrThrow(Document.COLUMN_MIME_TYPE)
            while (cursor.moveToNext()) {
                currentCoroutineContext().ensureActive()
                require(all.size < MAX_ITEMS) { "文件和目录合计超过 $MAX_ITEMS 项，请分批发送" }
                val id = cursor.getString(idColumn)
                val isDir = cursor.getString(typeColumn) == Document.MIME_TYPE_DIR
                val uri = DocumentsContract.buildDocumentUriUsingTree(tree, id)
                val item = cursor.document(uri, "$parentPath/", isDir)
                require(item.path.count { it == '/' } < 64) { "目录层级过深" }
                if (isDir) {
                    require(seen.add(id)) { "文档提供方返回了重复的目录" }
                    queue.add(id to item.path)
                }
                all.add(item)
            }
        } ?: throw IOException("无法读取子目录")
    }
    return Selection(all)
}

// This is the only outgoing code that opens document contents. Run from IO
// after an accepted snapshot for the same ID. No full-size private copy.
internal suspend fun ContentResolver.sendApproved(handle: Long, id: String, selection: Selection) {
    val block = ByteArray(BLOCK)
    for (entry in selection.entries) {
        currentCoroutineContext().ensureActive()
        if (entry.directory) continue
        val stream = openInputStream(entry.uri) ?: throw IOException("无法打开源文件")
        stream.use { input ->
            var left = entry.bytes
            while (left > 0) {
                val target = minOf(left, BLOCK.toLong()).toInt()
                var offset = 0
                while (offset < target) {
                    currentCoroutineContext().ensureActive()
                    val n = input.read(block, offset, target - offset)
                    if (n <= 0) throw SourceChanged()
                    offset += n
                }
                currentCoroutineContext().ensureActive()
                val bytes = if (target == BLOCK) block else block.copyOf(target)
                if (!Native.nativeWrite(handle, id, bytes)) throw TransferEnded()
                left -= target
            }
            if (input.read() != -1) throw SourceChanged()
        }
    }
    currentCoroutineContext().ensureActive()
    if (!Native.nativeWrite(handle, id, ByteArray(0))) throw TransferEnded()
}

/** Materialize SAF documents once so the Rust sender can reopen/seek them
 * after a Wi-Fi reconnect. The cache is private app storage and is never
 * exposed as a received file; the transfer manifest still contains only the
 * user-selected relative names. */
internal suspend fun ContentResolver.cacheSelection(cacheRoot: File, selection: Selection): File {
    val root = File(cacheRoot, "landrop-out-${UUID.randomUUID()}")
    require(root.mkdirs()) { "无法创建发送缓存" }
    try {
        for (entry in selection.entries) {
            currentCoroutineContext().ensureActive()
            val destination = File(root, entry.path)
            if (entry.directory) {
                require(destination.mkdirs() || destination.isDirectory) { "无法创建发送目录" }
                continue
            }
            destination.parentFile?.let { require(it.mkdirs() || it.isDirectory) }
            val input = openInputStream(entry.uri) ?: throw IOException("无法打开源文件")
            input.use { source ->
                destination.outputStream().use { target ->
                    val buffer = ByteArray(BLOCK)
                    var total = 0L
                    while (total < entry.bytes) {
                        currentCoroutineContext().ensureActive()
                        val wanted = minOf(buffer.size.toLong(), entry.bytes - total).toInt()
                        var read = 0
                        while (read < wanted) {
                            val n = source.read(buffer, read, wanted - read)
                            if (n <= 0) throw SourceChanged()
                            read += n
                        }
                        target.write(buffer, 0, read)
                        total += read
                    }
                    if (source.read() != -1) throw SourceChanged()
                }
            }
        }
        return root
    } catch (error: Throwable) {
        root.deleteRecursively()
        throw error
    }
}
