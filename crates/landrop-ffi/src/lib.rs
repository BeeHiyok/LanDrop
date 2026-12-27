//! A process-local registry gives UI callbacks and background SAF readers
//! independently owned handles. Destroy removes the key first; an in-flight JNI
//! call keeps its Arc until it returns. Never keep a JNIEnv, URI or Activity.
use anyhow::{ensure, Context, Result};
use jni::{
    objects::{JByteArray, JObject, JString},
    sys::{jboolean, jlong, jstring, JNI_TRUE},
    JNIEnv,
};
use landrop_core::{Core, Phase, CHUNK_SIZE};
use landrop_protocol::FileEntry;
use parking_lot::Mutex;
use serde_json::json;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc, LazyLock,
    },
};
use tokio::sync::mpsc::Sender;
use uuid::Uuid;

struct Source {
    id: Uuid,
    tx: Sender<Vec<u8>>,
}

struct Phone {
    core: Core,
    // One outgoing selection at a time. Incoming transfers remain independent.
    source: Mutex<Option<Source>>,
}

impl Phone {
    fn new(core: Core) -> Self {
        Self {
            core,
            source: Mutex::new(None),
        }
    }

    fn offer(&self, device: &str, pin: &str, manifest: &str) -> Result<Uuid> {
        ensure!(
            manifest.len() <= 32 * 1024 * 1024,
            "文件清单过大，请分批发送"
        );
        let entries: Vec<FileEntry> = serde_json::from_str(manifest).context("文件清单格式无效")?;
        let peer = self
            .core
            .resolve_device(device.parse().context("设备编号无效")?, pin)?;
        let mut current = self.source.lock();
        if let Some(src) = current.as_ref() {
            ensure!(src.tx.is_closed(), "上一批文件还未结束");
        }
        let (id, tx) = self.core.offer_documents(peer, entries)?;
        *current = Some(Source { id, tx });
        Ok(id)
    }

    fn offer_cached(&self, device: &str, pin: &str, root: &str) -> Result<Uuid> {
        let peer = self
            .core
            .resolve_device(device.parse().context("设备编号无效")?, pin)?;
        let root = PathBuf::from(root);
        ensure!(root.is_dir(), "缓存源目录不存在");
        // The cache root is an implementation detail. send_paths strips it
        // and preserves the relative folder/file names copied from SAF.
        Ok(self.core.send_paths(peer, vec![root]))
    }

    fn writer(&self, id: Uuid, commit: bool) -> Option<Sender<Vec<u8>>> {
        let mut current = self.source.lock();
        let source = current.as_ref()?;
        if source.id != id
            || self.core.transfer_phase(id) != Some(Phase::Transferring)
            || source.tx.is_closed()
        {
            return None;
        }
        if commit {
            current.take().map(|source| source.tx)
        } else {
            Some(source.tx.clone())
        }
    }

    fn cancel(&self, id: Uuid) -> bool {
        let result = self.core.cancel_transfer(id);
        let mut current = self.source.lock();
        if current.as_ref().is_some_and(|src| src.id == id) {
            current.take();
        }
        result
    }
}

static PHONES: LazyLock<Mutex<HashMap<jlong, Arc<Phone>>>> = LazyLock::new(Mutex::default);
static NEXT: AtomicI64 = AtomicI64::new(1);

fn register(phone: Phone) -> jlong {
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    PHONES.lock().insert(key, Arc::new(phone));
    key
}
fn get(handle: jlong) -> Option<Arc<Phone>> {
    PHONES.lock().get(&handle).cloned()
}
fn close(handle: jlong) {
    let phone = PHONES.lock().remove(&handle);
    if let Some(phone) = phone {
        for job in phone.core.snapshot().transfers {
            if !job.phase.finished() {
                phone.cancel(job.transfer_id);
            }
        }
    }
}

fn string(env: &mut JNIEnv, value: JString) -> Option<String> {
    env.get_string(&value).ok().map(Into::into)
}
fn output(env: &JNIEnv, text: String) -> jstring {
    env.new_string(text)
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}

#[no_mangle]
pub extern "system" fn Java_com_landrop_android_Native_nativeStart(
    mut env: JNIEnv,
    _object: JObject,
    name: JString,
    storage: JString,
) -> jlong {
    let Some(name) = string(&mut env, name) else {
        return 0;
    };
    let Some(storage) = string(&mut env, storage) else {
        return 0;
    };
    let root = PathBuf::from(storage);
    if !root.is_absolute() {
        return 0;
    }
    let Ok(core) = Core::new_with_download_dir(name, &root, root.join("downloads")) else {
        return 0;
    };
    core.start();
    register(Phone::new(core))
}

#[no_mangle]
pub extern "system" fn Java_com_landrop_android_Native_nativeDestroy(
    _env: JNIEnv,
    _object: JObject,
    handle: jlong,
) {
    close(handle);
}

#[no_mangle]
pub extern "system" fn Java_com_landrop_android_Native_nativeSnapshot(
    env: JNIEnv,
    _object: JObject,
    handle: jlong,
) -> jstring {
    let Some(p) = get(handle) else {
        return std::ptr::null_mut();
    };
    let Ok(mut value) = serde_json::to_value(p.core.snapshot()) else {
        return std::ptr::null_mut();
    };
    let n = p.core.network_status();
    value["network"] = json!({
        "config":n.config,"selected":n.selected,"tcp_error":n.tcp_error,
        "udp_error":n.udp_error,"history":n.history,"epoch":n.generation,
        "qr_alive":p.core.link_available(),"udp":n.udp.map(|a|a.port()),
    });
    output(&env, value.to_string())
}

// This API is local JNI only. It is not a Web route and never handles a
// file request or returns a master Web token.
fn network(core: &Core, request: &str) -> Result<serde_json::Value> {
    ensure!(request.len() < 4096, "请求过长");
    let v: serde_json::Value = serde_json::from_str(request).context("请求无效")?;
    let arg = |key: &str| v[key].as_str().unwrap_or("");
    let result = match arg("op") {
        "refresh" => {
            core.refresh_discovery();
            json!({"ok":true})
        }
        "check" | "apply" => {
            let mut cfg = core.network_config();
            let port = |key: &str| -> Result<u16> {
                let text = arg(key);
                ensure!(
                    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()),
                    "端口仅支持 1–65535 的数字"
                );
                text.parse::<u16>()
                    .ok()
                    .filter(|p| *p > 0)
                    .context("端口必须为 1–65535")
            };
            cfg.tcp = if arg("tcp").is_empty() {
                0
            } else {
                port("tcp")?
            };
            cfg.udp = port("udp")?;
            cfg.mdns = v["mdns"].as_bool().unwrap_or(true);
            if arg("op") == "apply" {
                core.apply_network(cfg)?
            } else {
                core.check_network(&cfg)?
            }
            json!({"ok":true})
        }
        "retry" => {
            core.apply_network(core.network_config())?;
            core.refresh_discovery();
            json!({"ok":true})
        }
        "diag" => json!({"text":core.network_status().diagnostic(core.snapshot().devices.len())}),
        "local_qr" => {
            let ip = core
                .network_status()
                .selected
                .first()
                .context("未连接到局域网")?
                .ip;
            let link = core.issue_native_link(ip, None)?;
            json!({"link":link,"ttl":landrop_core::QR_TTL.as_secs()})
        }
        "revoke" => {
            core.revoke_native_link();
            json!({"ok":true})
        }
        "scan" => json!({"device":core.connect_qr(arg("link"))?}),
        "dial" => json!({"device":core.connect_ip(arg("address"),arg("pin"))?}),
        "reconnect" => {
            json!({"device":core.reconnect(arg("id").parse().context("设备编号不正确")?)?})
        }
        _ => anyhow::bail!("不支持此操作"),
    };
    Ok(result)
}

#[no_mangle]
pub extern "system" fn Java_com_landrop_android_Native_nativeNetwork(
    mut env: JNIEnv,
    _object: JObject,
    handle: jlong,
    request: JString,
) -> jstring {
    let result = (|| {
        let p = get(handle).context("服务未启动")?;
        let request = string(&mut env, request).context("请求无效")?;
        network(&p.core, &request)
    })()
    .unwrap_or_else(|e| json!({"error":e.to_string()}));
    output(&env, result.to_string())
}

fn respond(core: &Core, id: &str, accept: bool) -> bool {
    let Ok(id) = id.parse() else { return false };
    core.accept_transfer(id, accept)
}

#[no_mangle]
pub extern "system" fn Java_com_landrop_android_Native_nativeRespond(
    mut env: JNIEnv,
    _object: JObject,
    handle: jlong,
    id: JString,
    accept: jboolean,
) -> jboolean {
    let Some(p) = get(handle) else { return 0 };
    let Some(key) = string(&mut env, id) else {
        return 0;
    };
    respond(&p.core, &key, accept == JNI_TRUE) as jboolean
}

#[no_mangle]
pub extern "system" fn Java_com_landrop_android_Native_nativeOffer(
    mut env: JNIEnv,
    _object: JObject,
    handle: jlong,
    device: JString,
    pin: JString,
    manifest: JString,
) -> jstring {
    let result = (|| -> Result<Uuid> {
        let p = get(handle).context("传输核心已关闭")?;
        let device = string(&mut env, device).context("设备信息无效")?;
        let pin = string(&mut env, pin).context("配对码无效")?;
        let manifest = string(&mut env, manifest).context("文件清单不可用")?;
        p.offer(&device, &pin, &manifest)
    })();
    let reply = match result {
        Ok(id) => json!({"transfer_id":id}),
        Err(e) => json!({"error":e.to_string()}),
    };
    output(&env, reply.to_string())
}

#[no_mangle]
pub extern "system" fn Java_com_landrop_android_Native_nativeOfferCached(
    mut env: JNIEnv,
    _object: JObject,
    handle: jlong,
    device: JString,
    pin: JString,
    root: JString,
) -> jstring {
    let result = (|| -> Result<Uuid> {
        let p = get(handle).context("传输核心已关闭")?;
        let device = string(&mut env, device).context("设备信息无效")?;
        let pin = string(&mut env, pin).context("配对码无效")?;
        let root = string(&mut env, root).context("缓存目录无效")?;
        p.offer_cached(&device, &pin, &root)
    })();
    let reply = match result {
        Ok(id) => json!({"transfer_id":id}),
        Err(e) => json!({"error":e.to_string()}),
    };
    output(&env, reply.to_string())
}

/// Called on Dispatchers.IO only. Backpressure is bounded to four 1 MiB
/// blocks. No registry/source mutex is held across the blocking send.
#[no_mangle]
pub extern "system" fn Java_com_landrop_android_Native_nativeWrite(
    mut env: JNIEnv,
    _object: JObject,
    handle: jlong,
    id: JString,
    block: JByteArray,
) -> jboolean {
    let Some(p) = get(handle) else { return 0 };
    let Some(id) = string(&mut env, id).and_then(|s| s.parse().ok()) else {
        return 0;
    };
    let Ok(len) = env.get_array_length(&block) else {
        return 0;
    };
    if len < 0 || len as usize > CHUNK_SIZE {
        return 0;
    }
    let Some(tx) = p.writer(id, len == 0) else {
        return 0;
    };
    let Ok(bytes) = env.convert_byte_array(&block) else {
        return 0;
    };
    tx.blocking_send(bytes).is_ok() as jboolean
}

#[no_mangle]
pub extern "system" fn Java_com_landrop_android_Native_nativeCancel(
    mut env: JNIEnv,
    _object: JObject,
    handle: jlong,
    id: JString,
) -> jboolean {
    let Some(p) = get(handle) else { return 0 };
    let Some(id) = string(&mut env, id).and_then(|s| s.parse().ok()) else {
        return 0;
    };
    p.cancel(id) as jboolean
}

#[no_mangle]
pub extern "system" fn Java_com_landrop_android_Native_nativeSetDownloadDir(
    mut env: JNIEnv,
    _object: JObject,
    handle: jlong,
    path: JString,
) -> jboolean {
    let Some(phone) = get(handle) else { return 0 };
    let Some(path) = string(&mut env, path) else {
        return 0;
    };
    phone.core.set_download_dir(PathBuf::from(path)).is_ok() as jboolean
}

#[cfg(test)]
mod tests;
