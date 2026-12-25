# Android build

Required tools are JDK 17, Android SDK 35, Android NDK 27.0.12077973, Gradle and cargo-ndk.

From `I:\LanDrop`:

```powershell
cargo ndk -t arm64-v8a build --release -p landrop-ffi
New-Item -ItemType Directory -Force apps\android\app\src\main\jniLibs\arm64-v8a
Copy-Item target\aarch64-linux-android\release\liblandrop_ffi.so apps\android\app\src\main\jniLibs\arm64-v8a\ -Force
Set-Location apps\android
.\gradlew assembleDebug
```

The UI uses Kotlin Compose and the `top.yukonga.miuix.kmp:miuix-ui-android:0.8.8` artifact. This artifact is a MiuiX-like Compose library available from Maven Central. Verify its API surface and replace the version if the target device requires Xiaomi's proprietary MIUIX components.

