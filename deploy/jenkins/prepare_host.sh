#!/usr/bin/env bash
set -euo pipefail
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
