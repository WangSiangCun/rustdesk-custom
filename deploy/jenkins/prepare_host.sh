#!/usr/bin/env bash
set -euo pipefail
# Only this job uses the cache. Never install tools while signing credentials are bound.
if [[ "${1:-}" == bootstrap ]]; then
  [[ "$(uname -s)-$(uname -m)" == Linux-x86_64 ]] || { echo DESK_UNSUPPORTED_HOST >&2; exit 2; }
  : "${DESK_TOOLS:?missing private tool cache}"
  umask 077
  mkdir -p "$DESK_TOOLS"
  [[ -O "$DESK_TOOLS" && ! -L "$DESK_TOOLS" ]] || exit 2
  export HOME="${DESK_HOME:?missing job-local tool home}"
  mkdir -p "$HOME" "${PUB_CACHE:?missing job-local pub cache}"
  [[ -O "$HOME" && ! -L "$HOME" && -w "$HOME" && -w "$PUB_CACHE" ]] || exit 2
  echo DESK_CACHE_WRITABLE
  # Build Tools 36.0.0, pinned from the approved Google Linux x86_64 distribution.
  if [[ "$ANDROID_BUILD_TOOLS" == "$DESK_TOOLS/android-36.0.0" ]]; then
    [[ ! -L "$ANDROID_BUILD_TOOLS" ]] || exit 2
    if [[ ! -d "$ANDROID_BUILD_TOOLS" ]]; then
      stage=$(mktemp -d "$DESK_TOOLS/android.XXXXXXXX")
      trap 'rm -rf -- "${stage:?}"' EXIT
      curl -fsS --proto '=https' --proto-redir '=https' -L --retry 2 --connect-timeout 15 --max-time 180 \
        -o "$stage/sdk.zip" https://dl.google.com/android/repository/build-tools_r36_linux.zip
      echo "5d9ac77fb6ff43d9da518a337b4fcf8f9097113df531d99ccefe80ef7ce8250b  $stage/sdk.zip" | sha256sum -c -
      python3 -m zipfile -e "$stage/sdk.zip" "$stage"
      grep -Fxq 'Pkg.Revision=36.0.0' "$stage/android-16/source.properties"
      chmod 700 "$stage/android-16/"{aapt,apksigner,zipalign}
      mv -T "$stage/android-16" "$ANDROID_BUILD_TOOLS"
      rm -rf -- "${stage:?}"
      trap - EXIT
    fi
    [[ -O "$ANDROID_BUILD_TOOLS" ]] || exit 2
  fi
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
  check)
    scratch=$(mktemp -d)
    trap 'rm -rf -- "${scratch:?}"' EXIT
    python3 -m zipfile -c "$scratch/probe.zip" deploy/jenkins/prepare_host.sh
    "$ANDROID_BUILD_TOOLS/zipalign" -P 16 4 "$scratch/probe.zip" "$scratch/aligned.zip"
    "$ANDROID_BUILD_TOOLS/zipalign" -c -P 16 4 "$scratch/aligned.zip"
    "$ANDROID_BUILD_TOOLS/aapt" list "$scratch/aligned.zip" | grep -Fxq prepare_host.sh
    "$ANDROID_BUILD_TOOLS/apksigner" version
    echo DESK_ANDROID_TOOLS_OK ;;
  package)
    python3 deploy/jenkins/release.py dist "$DESK_VERSION" "$DESK_CODE" ipa
    unsigned="dist/PoolAIDesk-$DESK_VERSION-universal-unsigned.apk"
    "$ANDROID_BUILD_TOOLS/zipalign" -P 16 -f 4 "$unsigned" dist/aligned.apk
    "$ANDROID_BUILD_TOOLS/zipalign" -c -P 16 4 dist/aligned.apk ;;
  *) exit 2 ;;
esac
