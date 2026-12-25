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
    get(handle)
        .and_then(|p| serde_json::to_string(&p.core.snapshot()).ok())
        .map_or(std::ptr::null_mut(), |data| output(&env, data))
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

#[cfg(test)]
mod tests;
