#!/usr/bin/env bash
set -euo pipefail
: "${ANDROID_BUILD_TOOLS:?Set the managed Android build-tools directory on the release agent}"
for tool in zipalign apksigner aapt; do
  test -x "$ANDROID_BUILD_TOOLS/$tool" || { echo "Missing Android tool: $tool" >&2; exit 1; }
done
for tool in java dart flutter python3; do command -v "$tool" >/dev/null || { echo "Missing: $tool" >&2; exit 1; }; done
python3 -c 'import tomllib, hashlib; assert hasattr(hashlib, "file_digest")'
case "${1:?missing mode}" in
  check) "$ANDROID_BUILD_TOOLS/apksigner" version ;;
  package)
    python3 deploy/jenkins/release.py dist "$DESK_VERSION" "$DESK_CODE" ipa
    unsigned="dist/PoolAIDesk-$DESK_VERSION-universal-unsigned.apk"
    "$ANDROID_BUILD_TOOLS/zipalign" -P 16 -f 4 "$unsigned" dist/aligned.apk
    "$ANDROID_BUILD_TOOLS/zipalign" -c -P 16 4 dist/aligned.apk ;;
  *) exit 2 ;;
esac
