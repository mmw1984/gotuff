# goTuff

Real-time Hong Kong public transport — bus, minibus, MTR, light rail, tram and ferry arrivals in one fast app.

香港實時公共交通——巴士、小巴、港鐵、輕鐵、電車及渡輪到站時間，一個快靚正嘅 App 搞掂晒。

[English](#english) · [繁體中文](#繁體中文)

---

## English

### Features

- **Live arrivals** — KMB, Long Win, Citybus, green minibus, MTR, Light Rail, tram and ferry times
- **Full-screen Hong Kong map** with nearby stops and live departures
- **Instant route search** with a one-handed keypad
- **Pinned favourites** — routes and stops on your home screen
- **Route maps, stop lists, direction switching and transfers**
- **Offline route data** for weak connections
- **Privacy-first** — no account, no ads, no tracking

### Screenshots

| Home map | Nearby arrivals | Route stops | Search |
| --- | --- | --- | --- |
| ![Home](docs/screenshots/home.png) | ![Nearby](docs/screenshots/nearby.png) | ![Route](docs/screenshots/route.png) | ![Search](docs/screenshots/search.png) |

### Install

#### Android

1. Download `gotuff-arm64-v8a-release.apk` from the [latest release](https://github.com/mmw1984/gotuff/releases/latest).
2. Open the APK on your phone and allow installation from your browser/file manager when prompted.
3. ARM64 devices only (virtually all modern Android phones).

> Updating from the HK Transit (港行) build requires uninstalling the old app first if the signature differs, which clears local data.

#### iOS / iPadOS

goTuff has no native iOS release yet. Open the hosted web app in Safari and use **Share → Add to Home Screen** to install it as a web app.

#### Web app

Open [gotuff.mmw1984.com](https://gotuff.mmw1984.com) in any modern browser. Use the browser menu to install it as a PWA for an app-like experience.

### Build from source

See [docs/build.md](docs/build.md). The release APK is reproducible with Rust 1.100.0, the pinned Android NDK and `bash .github/scripts/build-android-apk.sh`.

### Release signing

Releases are signed with the persistent goTuff upload key. Verify with `apksigner verify --print-certs`.

### Data and attribution

- [DATA.GOV.HK](https://data.gov.hk/) KMB/Long Win, Citybus, green minibus, MTR and Light Rail real-time open data
- Offline route snapshots from Transport Department open data and [HK Bus Crawling](https://github.com/hkbus/hk-bus-crawling)
- MTR/Light Rail station coordinates from Wikidata (CC0) and OpenStreetMap contributors (ODbL)
- MapLibre GL JS with OpenFreeMap Liberty tiles
- Geist and Glow Sans TC fonts (SIL OFL 1.1)

---

## 繁體中文

### 功能

- **實時到站**——九巴、龍運、城巴、專線小巴、港鐵、輕鐵、電車及渡輪時間
- **全螢幕香港地圖**，顯示附近車站及實時班次
- **極速路線搜尋**，單手鍵盤設計
- **釘起收藏**——常用路線同車站一撳即到
- **路線地圖、站點清單、方向切換及轉乘建議**
- **離線路線資料**，接收差都睇到
- **私隱第一**——冇帳戶、冇廣告、冇追蹤

### 截圖

| 主頁地圖 | 附近班次 | 路線車站 | 搜尋 |
| --- | --- | --- | --- |
| ![主頁](docs/screenshots/home.png) | ![附近](docs/screenshots/nearby.png) | ![路線](docs/screenshots/route.png) | ![搜尋](docs/screenshots/search.png) |

### 安裝

#### Android

1. 喺[最新 release](https://github.com/mmw1984/gotuff/releases/latest) 下載 `gotuff-arm64-v8a-release.apk`。
2. 喺手機開 APK，按提示允許瀏覽器／檔案管理員安裝。
3. 只支援 ARM64 裝置（基本上所有近年 Android 手機都係）。

> 如果之前裝過港行舊版而簽名唔同，需要先解除安裝舊版，本地資料會清除。

#### iOS / iPadOS

goTuff 暫時未有原生 iOS 版本。用 Safari 開網頁版，撳 **分享 → 加入主畫面** 就可以當 App 用。

#### 網頁版

用任何現代瀏覽器開 [gotuff.mmw1984.com](https://gotuff.mmw1984.com)，再用瀏覽器選單安裝做 PWA。

### 自行編譯

睇 [docs/build.md](docs/build.md)。用 Rust 1.100.0、pinned Android NDK 同 `bash .github/scripts/build-android-apk.sh` 可以重現 release APK。

### Release 簽名

Release 用固定嘅 goTuff upload key 簽署，可以用 `apksigner verify --print-certs` 核對。

### 資料來源及署名

- [DATA.GOV.HK](https://data.gov.hk/) 九巴／龍運、城巴、專線小巴、港鐵及輕鐵實時開放資料
- 離線路線資料來自運輸署開放資料及 [HK Bus Crawling](https://github.com/hkbus/hk-bus-crawling)
- 港鐵／輕鐵車站座標來自 Wikidata（CC0）及 OpenStreetMap contributors（ODbL）
- MapLibre GL JS 及 OpenFreeMap Liberty 底圖
- Geist 及 Glow Sans TC 字型（SIL OFL 1.1）
