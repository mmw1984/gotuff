# 港行 HK Transit

以 Dioxus 0.7、Rust 製作的香港公共交通即時資訊 App，優先支援 Android，並以同一套 Rust 程式碼支援 iOS。

## 功能

- 全螢幕香港地圖及巴士、地鐵、綠van、輕鐵模式切換
- 搜尋九巴、城巴及港島／九龍／新界專線小巴路線
- 路線地圖、站點清單、方向切換、即時 ETA 和轉乘路線
- 港鐵及輕鐵地圖車站、列車／月台到站時間
- 收藏巴士站、小巴站、港鐵及輕鐵車站；使用 WebView `localStorage` 保存
- 使用 DATA.GOV.HK 公開交通資料 API 和原創設計，沒有使用私人 API 或第三方品牌素材
- MapLibre GL JS 地圖及 OpenFreeMap Liberty 底圖，保留地圖署名

## 資料來源

- [DATA.GOV.HK 九巴及龍運巴士到站資料](https://data.gov.hk/)
- [DATA.GOV.HK 城巴到站資料](https://data.gov.hk/)
- [DATA.GOV.HK 專線小巴資料](https://data.gov.hk/)
- [DATA.GOV.HK 港鐵及輕鐵實時資訊](https://data.gov.hk/)
- `data/` 內的官方港鐵／輕鐵路線和車站 CSV
- 離線巴士及小巴路線資料來自 DATA.GOV.HK（香港特別行政區政府運輸署）、九巴／龍運及城巴的公開資料，城巴路線站序由 [HK Bus Crawling@2021](https://github.com/hkbus/hk-bus-crawling) 彙整。執行 `python3 .github/scripts/update-route-snapshot.py` 可更新隨程式附送的資料；到站時間仍由各營辦商即時提供。
- 港鐵及輕鐵車站座標來自 Wikidata（CC0）及 OpenStreetMap contributors（ODbL）
- OpenFreeMap 底圖使用 OpenStreetMap contributors 資料（ODbL）；MapLibre GL JS 以 MapLibre 開源授權發佈

## 字型

介面使用 Geist 及 Glow Sans TC Normal 字型，兩者均以 SIL Open Font License 1.1 發佈；授權文本見 `assets/fonts/`。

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
