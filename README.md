# 港行 HK Transit

以 Dioxus 0.7、Rust 製作的香港公共交通即時資訊 App，優先支援 Android，並以同一套 Rust 程式碼支援 iOS。

## 功能

- 巴士路線搜尋（九巴、城巴）、路線方向及站點清單、站點即時 ETA 和收藏
- 專線小巴按港島、九龍、新界搜尋路線，查看方向、站點和 ETA
- 港鐵路線／車站搜尋、上下行列車時間及月台
- 輕鐵車站搜尋、月台及路線到站資料
- 收藏巴士、小巴、港鐵和輕鐵車站；使用 WebView `localStorage` 保存
- 以官方公開交通資料 API 為資料來源，沒有使用私人 API

## 資料來源

- [DATA.GOV.HK 九巴及龍運巴士到站資料](https://data.gov.hk/)
- [DATA.GOV.HK 城巴到站資料](https://data.gov.hk/)
- [DATA.GOV.HK 專線小巴資料](https://data.gov.hk/)
- [DATA.GOV.HK 港鐵及輕鐵實時資訊](https://data.gov.hk/)
- `data/` 內的官方港鐵／輕鐵路線和車站 CSV

## Android

先安裝 Rust Android target、Android SDK、NDK 及 Java 17，並安裝 Dioxus CLI：

```sh
cargo install dioxus-cli --locked
rustup target add aarch64-linux-android
export ANDROID_HOME="$HOME/Android/Sdk"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/27.2.12479018"
export JAVA_HOME="/path/to/jdk-17"
```

在 Android 裝置或模擬器開發：

```sh
dx serve --platform android
```

產生 release Android bundle／APK：

```sh
dx bundle --platform android --release
```

如需直接安裝的 APK：

```sh
dx bundle --platform android --release --package-types apk
```

生成的檔案會放在 `dist/`。App 使用公開網絡服務，Android package id 為 `com.mmw1984.hktransit`。

## iOS

需要 macOS、Xcode 及 iOS target/toolchain。安裝 Dioxus CLI 後，可使用 `dx serve --platform ios` 開發及 `dx bundle --platform ios --release` 打包；目前 Android 為主要驗證平台。

## 開發檢查

```sh
cargo fmt --check
cargo clippy --all-targets
cargo test
```
