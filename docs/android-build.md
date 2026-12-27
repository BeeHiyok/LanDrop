# Android build

Required tools are JDK 17, Android SDK 35, Android NDK 27.0.12077973, Gradle and cargo-ndk.

From the project root:

```powershell
cargo ndk -t arm64-v8a build --release -p landrop-ffi
New-Item -ItemType Directory -Force apps\android\app\src\main\jniLibs\arm64-v8a
Copy-Item target\aarch64-linux-android\release\liblandrop_ffi.so apps\android\app\src\main\jniLibs\arm64-v8a\ -Force
Set-Location apps\android
.\gradlew assembleDebug
```

For an emulator-only regression build, replace `arm64-v8a` with `x86_64` in
both the `cargo ndk` target and the JNI library directory, then build with
`-PlanDropAbi=x86_64`.

Before packaging, verify that the selected ABI contains
`liblandrop_ffi.so`. The Gradle build fails when the native library is absent.

The acceptance run should cover both directions on the same private Wi-Fi.
Keep the receive request pending and confirm that no final or temporary file
appears before approval. After approval, compare SHA-256 values for a large
file and verify empty files and empty directories. Repeat once with rejection
and once with cancellation.

The UI uses Kotlin Compose and the `top.yukonga.miuix.kmp:miuix-ui-android:0.8.8` artifact. This artifact is a MiuiX-like Compose library available from Maven Central. Verify its API surface and replace the version if the target device requires Xiaomi's proprietary MIUIX components.

