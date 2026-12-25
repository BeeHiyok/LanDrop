package com.landrop.android

import org.json.JSONArray
import org.json.JSONObject

internal object Native {
    init { System.loadLibrary("landrop_ffi") }
    external fun nativeStart(name: String, storage: String): Long
    external fun nativeDestroy(handle: Long)
    external fun nativeSnapshot(handle: Long): String?
    external fun nativeRespond(handle: Long, id: String, accept: Boolean): Boolean
    external fun nativeOffer(handle: Long, device: String, pin: String, manifest: String): String?
    external fun nativeWrite(handle: Long, id: String, data: ByteArray): Boolean
    external fun nativeCancel(handle: Long, id: String): Boolean
}

internal data class Device(val id: String, val name: String, val address: String, val paired: Boolean)

internal data class Transfer(
    val id: String, val peer: String, val phase: String, val incoming: Boolean,
    val files: Int, val directories: Int, val preview: List<String>, val current: String,
    val completed: Long, val total: Long, val speed: Long, val eta: Long, val message: String
) {
    val finished get() = when (phase) {
        "cancelled", "rejected", "completed", "failed" -> true
        else -> false
    }
    val pending get() = incoming && phase == "pending"
    val label get() = when (phase) {
        "preparing" -> "正在连接"
        "pending" -> "等待你确认"
        "waiting" -> "等待对方确认"
        "transferring" -> if (incoming) "接收中" else "发送中"
        "completed" -> if (incoming) "已接收" else "已发送"
        "cancelled" -> "已取消"
        "rejected" -> "已拒绝"
        "failed" -> "失败"
        else -> "未完成"
    }
}

internal data class Snapshot(
    val name: String, val pin: String, val port: Int, val warning: String,
    val devices: List<Device>, val jobs: List<Transfer>
) {
    companion object {
        private fun JSONArray.objects() = List(length()) { getJSONObject(it) }

        fun decode(json: String): Snapshot {
            val s = JSONObject(json)
            val devices = s.getJSONArray("devices").objects().map {
                Device(it.getString("id"), it.getString("name"), it.getString("address"), it.getBoolean("paired"))
            }
            val jobs = s.getJSONArray("transfers").objects().map {
                val preview = it.getJSONArray("preview")
                Transfer(
                    it.getString("transfer_id"), it.getString("peer"), it.getString("phase"),
                    it.getString("direction") == "receive", it.getInt("files"), it.getInt("directories"),
                    List(preview.length()) { i -> preview.getString(i) }, it.getString("current_file"),
                    it.getLong("completed"), it.getLong("total"), it.getLong("bytes_per_second"),
                    it.optLong("eta_seconds", -1), it.getString("message")
                )
            }
            return Snapshot(
                s.getString("name"), s.getString("pairing_code"), s.optInt("port", 0),
                if (s.isNull("warning")) "" else s.getString("warning"), devices, jobs
            )
        }
    }
}
