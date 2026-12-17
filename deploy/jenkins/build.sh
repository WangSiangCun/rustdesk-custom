#!/usr/bin/env bash
set -euo pipefail
export POOLAI_CUSTOMER_BUILD=1
platform=$1
version=$2
code=$3
test "$(git rev-parse HEAD)" = "$RELEASE_SHA"
mkdir -p dist
export VERSION="$version"
if [[ $platform == macos ]]; then
  bash .github/patches/apply_flutter_3.44_source_patches.sh
fi
if [[ $platform == ios ]]; then python3 .github/scripts/poolai-ios.py --prepare; fi
(cd flutter && flutter pub get --enforce-lockfile)
flutter_rust_bridge_codegen --rust-input ./src/flutter_ffi.rs --dart-output ./flutter/lib/generated_bridge.dart --c-output ./flutter/macos/Runner/bridge_generated.h
cp flutter/macos/Runner/bridge_generated.h flutter/ios/Runner/bridge_generated.h
case "$platform" in
 windows)
  python3 build.py --portable --flutter --skip-portable-pack --hwcodec --vram
  cp -R flutter/build/windows/x64/runner/Release rustdesk
  test -s rustdesk/rustdesk.exe
  cp -R "${POOLAI_WIN_EXTRAS:?pinned x64 runtime dependencies required}/." rustdesk/
  sed -i '/dpiAware/d' res/manifest.xml
  (cd libs/portable && python3 generate.py -f ../../rustdesk/ -o . -e ../../rustdesk/rustdesk.exe)
  cp target/release/rustdesk-portable-packer.exe "dist/PoolAIDesk-$version-windows-x86_64.exe" ;;
 macos)
  test "$(uname -m)" = arm64
  export MACOSX_DEPLOYMENT_TARGET=12.3
  sed -i '' -E 's/MACOSX_DEPLOYMENT_TARGET = [0-9.]+;/MACOSX_DEPLOYMENT_TARGET = 12.3;/' flutter/macos/Runner.xcodeproj/project.pbxproj
  python3 build.py --flutter --hwcodec --unix-file-copy-paste --screencapturekit
  bash .github/scripts/package-poolai-macos.sh "$version" aarch64
  cp "PoolAIDesk-$version-macos-aarch64.dmg" dist/ ;;
 ios)
  cargo build --locked --features flutter,hwcodec --release --target aarch64-apple-ios --lib
  (cd flutter && flutter build ipa --release --no-codesign)
  archive=flutter/build/ios/archive/Runner.xcarchive
  python3 .github/scripts/poolai-ios.py --verify "$archive/Products/Applications/Runner.app"
  ditto -c -k --keepParent "$archive" dist/PoolAIDesk-ios-unsigned.xcarchive.zip
  python3 deploy/jenkins/release.py dist "$version" "$code" ipa ;;
 android)
  for row in 'arm64-v8a aarch64-linux-android arm64' 'armeabi-v7a armv7-linux-androideabi arm' 'x86_64 x86_64-linux-android x64'; do
    read -r abi target arch <<< "$row"
    ./flutter/build_android_deps.sh "$abi"
    bash "flutter/ndk_$arch.sh"
    lib=flutter/android/app/src/main/jniLibs/$abi
    mkdir -p "$lib"
    cp "target/$target/release/liblibrustdesk.so" "$lib/librustdesk.so"
    cp "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/${target/armv7-linux-androideabi/arm-linux-androideabi}/libc++_shared.so" "$lib/"
  done
app=flutter/android/app
sed -i 's/applicationId "com.carriez.flutter_hbb"/applicationId "online.poolai.desk"/; /signingConfig signingConfigs.release/d' "$app/build.gradle"
sed -i 's/android:label="RustDesk/android:label="PoolAIDesk/g' "$app/src/main/AndroidManifest.xml"
sed -i 's/RustDesk/PoolAIDesk/g' "$app/src/main/res/values/strings.xml"
sed -i 's/"RustDesk"/"PoolAIDesk"/g; s/"RustDesk Service/"PoolAIDesk Service/g' "$app/src/main/kotlin/com/carriez/flutter_hbb/MainService.kt"
sed -i 's/"RustDesk is Open"/"PoolAIDesk is Open"/' "$app/src/main/kotlin/com/carriez/flutter_hbb/BootReceiver.kt"
  (cd flutter && flutter build apk --release --target-platform android-arm64,android-arm,android-x64)
  apk=flutter/build/app/outputs/apk/release/app-release-unsigned.apk
  if [[ ! -s "$apk" ]]; then apk=flutter/build/app/outputs/flutter-apk/app-release.apk; fi
  "$ANDROID_BUILD_TOOLS/aapt" dump badging "$apk" > dist/badging.txt
  grep -F "package: name='online.poolai.desk' versionCode='$code' versionName='$version'" dist/badging.txt
  "$ANDROID_BUILD_TOOLS/zipalign" -P 16 -f 4 "$apk" dist/aligned.apk ;;
 *) exit 2 ;;
esac
printf '%s\n' "$RELEASE_SHA" > "dist/$platform.revision"
