#!/usr/bin/env bash
set -euo pipefail

apk=${1:?Usage: sign-android-apk.sh APK}
apksigner="${ANDROID_HOME:?Set ANDROID_HOME to the Android SDK directory}/build-tools/${ANDROID_BUILD_TOOLS:-37.0.0}/apksigner"

# Only the keystore and one password are required. The alias defaults to the
# upload-key alias, and the key password defaults to the keystore password so
# both GitHub Actions and Devin sessions only need two matching secrets.
required=(ANDROID_KEYSTORE_BASE64 ANDROID_KEYSTORE_PASSWORD)
configurable=(ANDROID_KEYSTORE_BASE64 ANDROID_KEYSTORE_PASSWORD ANDROID_KEY_ALIAS ANDROID_KEY_PASSWORD)
present=()
missing=()
for name in "${configurable[@]}"; do
  if [[ -n ${!name:-} ]]; then
    present+=("$name")
  fi
done
for name in "${required[@]}"; do
  if [[ -z ${!name:-} ]]; then
    missing+=("$name")
  fi
done
if (( ${#present[@]} == 0 )); then
  echo "::warning::Release signing secrets unavailable; retaining workspace debug signature. This APK may not update an existing installation."
  exit 0
elif (( ${#missing[@]} )); then
  echo "::error::Incomplete release signing configuration; missing: ${missing[*]}" >&2
  exit 1
fi

umask 077
signing_dir=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/hktransit-signing.XXXXXX")
trap 'rm -rf -- "$signing_dir"' EXIT
printf '%s' "$ANDROID_KEYSTORE_BASE64" | base64 --decode > "$signing_dir/release.jks"
unset ANDROID_KEYSTORE_BASE64
key_alias=${ANDROID_KEY_ALIAS:-hktransit-upload}
export HK_ANDROID_KEY_PASSWORD_EFFECTIVE=${ANDROID_KEY_PASSWORD:-$ANDROID_KEYSTORE_PASSWORD}
"$apksigner" sign --ks "$signing_dir/release.jks" --ks-key-alias "$key_alias" \
  --ks-pass env:ANDROID_KEYSTORE_PASSWORD --key-pass env:HK_ANDROID_KEY_PASSWORD_EFFECTIVE \
  --out "$signing_dir/release.apk" "$apk"
"$apksigner" verify --verbose --print-certs "$signing_dir/release.apk"
mv -- "$signing_dir/release.apk" "$apk"
