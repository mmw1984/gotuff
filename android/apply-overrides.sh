#!/usr/bin/env bash
set -euo pipefail
project=${1:?Usage: apply-overrides.sh GENERATED_GRADLE_PROJECT}
android_root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
[[ -f "$project/app/build.gradle.kts" && -f "$project/gradlew" ]] || {
  echo "Not a generated Android Gradle project: $project" >&2
  exit 1
}
cp -R "$android_root/src/main/kotlin/." "$project/app/src/main/kotlin/"
cp "$android_root/hk-native.pro" "$project/app/hk-native.pro"
cp -R "$android_root/src/main/res/." "$project/app/src/main/res/"
mkdir -p "$project/app/src/test/kotlin"
cp -R "$android_root/src/test/kotlin/." "$project/app/src/test/kotlin/"
if ! grep -q 'testImplementation("junit:junit:4.13.2")' "$project/app/build.gradle.kts"; then
  printf '\ndependencies {\n    testImplementation("junit:junit:4.13.2")\n    testImplementation("org.json:json:20240303")\n}\n' >> "$project/app/build.gradle.kts"
fi
python3 - "$project" <<'PY'
from pathlib import Path
import os
import re
import sys

local_debug = os.environ.get('HK_ANDROID_DEBUG') == '1'

root = Path(sys.argv[1])
build = root / 'build.gradle.kts'
text = build.read_text()
text = re.sub(r'com.android.tools.build:gradle:[^"\s]+', 'com.android.tools.build:gradle:9.1.1', text)
text = re.sub(r'^.*classpath\("org.jetbrains.kotlin:kotlin-gradle-plugin:.*\n', '', text, flags=re.M)
# repo.maven.apache.org rate-limits shared CI/Devin egress (HTTP 429); use
# Google's Maven Central mirror for generated dependency resolution.
text = text.replace('mavenCentral()', 'maven("https://maven-central.storage-download.googleapis.com/maven2/")')
build.write_text(text)
app = root / 'app/build.gradle.kts'
text = app.read_text()
text = re.sub(r'^.*id\("org.jetbrains.kotlin.android"\).*\n', '', text, flags=re.M)
if local_debug and 'getByName("release") {\n            isDebuggable' not in text:
    text = text.replace(
        'getByName("release") {',
        'getByName("release") {\n            isDebuggable = true',
        1,
    )
text = re.sub(r'    kotlinOptions \{.*?\n    \}\n', '', text, flags=re.S)
text = re.sub(r'compileSdk\s*=\s*\d+', 'compileSdk { version = release(37) { minorApiLevel = 0 } }', text)
text = re.sub(r'targetSdk\s*=\s*\d+', 'targetSdk = 37', text)
if 'buildToolsVersion = "37.0.0"' not in text:
    text = text.replace('android {', 'android {\n    buildToolsVersion = "37.0.0"', 1)
# pmtiles/fonts.pak must stay uncompressed in the APK so
# HkNativeBridge.readAssetRange can openFd() + lseek real byte ranges
# instead of decompressing the whole archive on every read.
if 'noCompress' not in text:
    text = text.replace(
        'android {',
        'android {\n    androidResources {\n        noCompress += listOf("pmtiles", "pak")\n    }',
        1,
    )
app.write_text(text)
properties = root / 'gradle.properties'
text = properties.read_text()
text = re.sub(r'^android.defaults.buildfeatures.buildconfig=.*\n?', '', text, flags=re.M)
text = re.sub(r'^android.suppressUnsupportedCompileSdk=.*\n?', '', text, flags=re.M)
text = re.sub(r'^android.nonFinalResIds=false\n?', '', text, flags=re.M)
properties.write_text(text)
wrapper = root / 'gradle/wrapper/gradle-wrapper.properties'
wrapper.write_text(re.sub(r'gradle-[\d.]+-bin.zip', 'gradle-9.3.1-bin.zip', wrapper.read_text()))
for res_dir in root.glob('app/**/src/main/res/values'):
    (res_dir / 'strings.xml').write_text(
        '<resources>\n    <string name="app_name">港行 KongGo</string>\n</resources>\n'
    )
activity = root / 'app/src/main/kotlin/dev/dioxus/main/MainActivity.kt'
if local_debug and activity.exists():
    text = activity.read_text()
    if 'setWebContentsDebuggingEnabled' not in text:
        text = text.replace(
            '    override fun onCreate(savedInstanceState: Bundle?) {\n',
            '    override fun onCreate(savedInstanceState: Bundle?) {\n'
            '        android.webkit.WebView.setWebContentsDebuggingEnabled(true)\n',
            1,
        )
        activity.write_text(text)
PY
