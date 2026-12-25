# Android JNI boundary

`MainActivity` owns a Rust core handle returned by `nativeStart` and releases it through `nativeDestroy`. The native library is built from the shared `landrop-ffi` crate for `arm64-v8a`.
