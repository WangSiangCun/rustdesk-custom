#!/usr/bin/env bash

set -euo pipefail

version=$1
arch=$2
case "$arch" in
  aarch64) mach_arch=arm64 ;;
  x86_64) mach_arch=x86_64 ;;
  *) echo "Unsupported macOS architecture: $arch" >&2; exit 1 ;;
esac

source_app=flutter/build/macos/Build/Products/Release/RustDesk.app
entitlements=flutter/macos/Runner/Release.entitlements
dmg="$PWD/PoolAIDesk-$version-macos-$arch.dmg"
work=$(mktemp -d)
mounted=false
cleanup() {
  if "$mounted"; then
    hdiutil detach "$work/mount" -quiet || return
  fi
  rm -rf -- "$work"
}
trap cleanup EXIT

mkdir "$work/stage" "$work/mount"
app="$work/stage/PoolAIDesk.app"
ditto "$source_app" "$app"
plist="$app/Contents/Info.plist"
mv "$app/Contents/MacOS/RustDesk" "$app/Contents/MacOS/PoolAIDesk"
plutil -replace CFBundleExecutable -string PoolAIDesk "$plist"
plutil -replace CFBundleName -string PoolAIDesk "$plist"
plutil -insert CFBundleDisplayName -string PoolAIDesk "$plist"
plutil -replace CFBundleIdentifier -string chat.poolai.desk "$plist"
plutil -replace CFBundleURLTypes.0.CFBundleURLName -string chat.poolai.desk "$plist"
plutil -replace CFBundleURLTypes.0.CFBundleURLSchemes.0 -string poolaidesk "$plist"
bash .github/scripts/sign-macos-app.sh "$app" - "$entitlements"
python3 .github/macos-signing/sign-release.py "$app"

ln -s /Applications "$work/stage/Applications"
hdiutil create -quiet -volname PoolAIDesk -srcfolder "$work/stage" -format UDZO "$dmg"
hdiutil verify "$dmg"
hdiutil attach -quiet -readonly -nobrowse -mountpoint "$work/mount" "$dmg"
mounted=true

app="$work/mount/PoolAIDesk.app"
plist="$app/Contents/Info.plist"
test "$(plutil -extract CFBundleName raw "$plist")" = PoolAIDesk
test "$(plutil -extract CFBundleDisplayName raw "$plist")" = PoolAIDesk
test "$(plutil -extract CFBundleExecutable raw "$plist")" = PoolAIDesk
test "$(plutil -extract CFBundleIdentifier raw "$plist")" = chat.poolai.desk
cmp flutter/macos/Runner/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
test "$(readlink "$work/mount/Applications")" = /Applications
test "$(lipo -archs "$app/Contents/MacOS/PoolAIDesk")" = "$mach_arch"
test "$(lipo -archs "$app/Contents/MacOS/service")" = "$mach_arch"
codesign --verify --deep --strict --verbose=2 "$app"
python3 .github/macos-signing/scripts/stable-signing.py verify --identifier chat.poolai.desk "$app"
test "$("$app/Contents/MacOS/PoolAIDesk" --version)" = "$version"
hdiutil detach "$work/mount" -quiet
mounted=false
printf 'Verified %s (%s, fixed self-signed identity; not notarized)\n' "$dmg" "$mach_arch"
