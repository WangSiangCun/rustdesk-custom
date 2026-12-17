#!/usr/bin/env bash
set -euo pipefail
# Only this job uses the cache. Never install tools while signing credentials are bound.
if [[ "${1:-}" == bootstrap ]]; then
  [[ "$(uname -s)-$(uname -m)" == Linux-x86_64 ]] || { echo DESK_UNSUPPORTED_HOST >&2; exit 2; }
  : "${DESK_TOOLS:?missing private tool cache}"
  umask 077
  mkdir -p "$DESK_TOOLS"
  [[ -O "$DESK_TOOLS" && ! -L "$DESK_TOOLS" ]] || exit 2
  sdk="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}}"
  if [[ "${ANDROID_BUILD_TOOLS:-}" == "$sdk/build-tools/36.0.0" && ! -x "$sdk/build-tools/36.0.0/apksigner" ]]; then
    manager="$sdk/cmdline-tools/latest/bin/sdkmanager"
    if [[ ! -x "$manager" ]]; then manager=$(command -v sdkmanager || true); fi
    if [[ -x "$manager" && -s "$sdk/licenses/android-sdk-license" ]]; then
      "$manager" --sdk_root="$sdk" --install 'build-tools;36.0.0' </dev/null
    else
      echo 'DESK_ANDROID_SETUP: configure approved SDK with build-tools 36.0.0, or sdkmanager and accepted licenses' >&2
    fi
  fi
  export HOME="${DESK_HOME:?missing job-local tool home}"
  mkdir -p "$HOME" "${PUB_CACHE:?missing job-local pub cache}"
  [[ -O "$HOME" && ! -L "$HOME" && -w "$HOME" && -w "$PUB_CACHE" ]] || exit 2
  echo DESK_CACHE_WRITABLE
  if [[ ! -x "$DESK_TOOLS/flutter/bin/flutter" ]]; then
    for tool in curl tar xz sha256sum; do command -v "$tool" >/dev/null || { echo "DESK_MISSING: $tool" >&2; exit 2; }; done
    [[ "$(df -Pk "$DESK_TOOLS" | awk 'END{print $4}')" -ge 6291456 ]] || { echo DESK_LOW_DISK >&2; exit 2; }
    tmp=$(mktemp -d "$DESK_TOOLS/setup.XXXXXXXX")
    trap 'rm -rf -- "${tmp:?}"' EXIT
    curl -fsS --proto '=https' --retry 2 --connect-timeout 15 --max-time 420 -o "$tmp/sdk.tar.xz" 'https://storage.googleapis.com/flutter_infra_release/releases/stable/linux/flutter_linux_3.24.5-stable.tar.xz'
    echo "a7c82f551a9eae018e078f6bb186171e5a77920d35a3d75a61d9a593d0a9e4ae  $tmp/sdk.tar.xz" | sha256sum -c -
    tar -xf "$tmp/sdk.tar.xz" -C "$tmp" --no-same-owner
    test -x "$tmp/flutter/bin/dart"
    mv -T "$tmp/flutter" "$DESK_TOOLS/flutter"
  fi
  "$DESK_TOOLS/flutter/bin/flutter" --version --machine | python3 -c 'import json,sys; v=json.load(sys.stdin); assert v["frameworkVersion"]=="3.24.5"; print("DESK_FLUTTER_OK",v["frameworkVersion"],v["dartSdkVersion"])'
  exit 0
fi
missing=()
for tool in java dart flutter python3; do
  command -v "$tool" >/dev/null || missing+=("$tool")
done
if [[ -z "${ANDROID_BUILD_TOOLS:-}" ]]; then
  missing+=(ANDROID_BUILD_TOOLS)
else
  for tool in zipalign apksigner aapt; do
    [[ -x "$ANDROID_BUILD_TOOLS/$tool" ]] || missing+=("$tool")
  done
fi
if command -v python3 >/dev/null && ! python3 -c 'import tomllib, hashlib; assert hasattr(hashlib, "file_digest")' 2>/dev/null; then
  missing+=(python3.11+)
fi
if (( ${#missing[@]} )); then
  echo "DESK_MISSING_TOOLS: ${missing[*]}" >&2
  exit 2
fi
case "${1:?missing mode}" in
  check) "$ANDROID_BUILD_TOOLS/apksigner" version ;;
  package)
    python3 deploy/jenkins/release.py dist "$DESK_VERSION" "$DESK_CODE" ipa
    unsigned="dist/PoolAIDesk-$DESK_VERSION-universal-unsigned.apk"
    "$ANDROID_BUILD_TOOLS/zipalign" -P 16 -f 4 "$unsigned" dist/aligned.apk
    "$ANDROID_BUILD_TOOLS/zipalign" -c -P 16 4 dist/aligned.apk ;;
  *) exit 2 ;;
esac
