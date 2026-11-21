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
mkdir -p "$project/app/src/test/kotlin"
cp -R "$android_root/src/test/kotlin/." "$project/app/src/test/kotlin/"
if ! grep -q 'testImplementation("junit:junit:4.13.2")' "$project/app/build.gradle.kts"; then
  printf '\ndependencies {\n    testImplementation("junit:junit:4.13.2")\n    testImplementation("org.json:json:20240303")\n}\n' >> "$project/app/build.gradle.kts"
fi
python3 - "$project" <<'PY'
from pathlib import Path
import re
import sys

root = Path(sys.argv[1])
build = root / 'build.gradle.kts'
text = build.read_text()
text = re.sub(r'com.android.tools.build:gradle:[^"\s]+', 'com.android.tools.build:gradle:9.1.1', text)
text = re.sub(r'^.*classpath\("org.jetbrains.kotlin:kotlin-gradle-plugin:.*\n', '', text, flags=re.M)
build.write_text(text)
app = root / 'app/build.gradle.kts'
text = app.read_text()
text = re.sub(r'^.*id\("org.jetbrains.kotlin.android"\).*\n', '', text, flags=re.M)
text = re.sub(r'    kotlinOptions \{.*?\n    \}\n', '', text, flags=re.S)
text = re.sub(r'compileSdk = 37\b', 'compileSdk { version = release(37) { minorApiLevel = 0 } }', text)
if 'buildToolsVersion = "37.0.0"' not in text:
    text = text.replace('android {', 'android {\n    buildToolsVersion = "37.0.0"', 1)
app.write_text(text)
properties = root / 'gradle.properties'
text = properties.read_text()
text = re.sub(r'^android.defaults.buildfeatures.buildconfig=.*\n?', '', text, flags=re.M)
text = re.sub(r'^android.suppressUnsupportedCompileSdk=.*\n?', '', text, flags=re.M)
text = re.sub(r'^android.nonFinalResIds=false\n?', '', text, flags=re.M)
properties.write_text(text)
wrapper = root / 'gradle/wrapper/gradle-wrapper.properties'
wrapper.write_text(re.sub(r'gradle-[\d.]+-bin.zip', 'gradle-9.3.1-bin.zip', wrapper.read_text()))
PY
