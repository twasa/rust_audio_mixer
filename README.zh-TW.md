> 🌐 [English](README.md) | **繁體中文**

# Rust Audio Mixer

以純 Rust 打造的極致輕量原生 Windows 系統匣音效控制器與輸出裝置切換工具（`Win32` + `Direct2D` / `DirectWrite` / `DirectComposition` + `WASAPI`），靈感來自 EarTrumpet。

## 核心特色

- **零外部 Runtime 依賴**：單一原生執行檔（`< 2 MB`），極低常駐記憶體（目標 `< 15–20 MB`）。
- **Windows 11 Fluent 質感（向下相容 Windows 10）**：原生 Mica / Acrylic 背景材質、圓角視窗、Per-Monitor V2 高 DPI 縮放，並自動跟隨系統深淺色主題。
- **多裝置與個別 App 即時音量控制**：
  - 左鍵點擊系統匣圖示彈出貼齊工作列的 Flyout，預設顯示目前預設輸出裝置與旗下應用程式（含 Win32 程式、UWP / Store App 原生圖示與系統音效 System Sounds）。
  - 點擊頂部展開箭頭可顯示所有作用中的輸出裝置，清單過長時支援滾輪捲動。
  - 點擊任一裝置標題列即可同步切換 Windows 預設輸出裝置（`Console`、`Multimedia`、`Communications` 三大角色）。
- **系統匣右鍵選單**：支援切換 **開機自動啟動**（`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`）、快速開啟 **Windows 音效設定**（`ms-settings:sound`）與安全 **結束程式**。

## 模組架構

本專案遵循 **Clean Architecture**，所有外部依賴嚴格指向內層 `src/domain/`：

- `src/domain/` — 純 Rust 領域模型（`DeviceId`、`SessionId`、`Volume`、`AudioSnapshot`）、命令/事件協議（`AudioCommand`、`AudioEvent`）與 Flyout 狀態機（`FlyoutState`），零 Win32 依賴。
- `src/audio/` — 獨立 MTA COM Worker 執行緒，負責 WASAPI 裝置與 Session 列舉、即時回呼監聽與 `IPolicyConfig` 預設裝置切換。
- `src/platform/` — 系統匣圖示與右鍵選單、開機自啟登錄檔管理、Win32/UWP 圖示解析與 DWM 主題材質設定。
- `src/ui/` — 無邊框 Win32 Flyout 視窗、Direct2D / DirectWrite / DirectComposition 繪製管線、Fluent 調色盤與宣告式版面/點擊判定（Hit-Testing）。
- `src/app/` — Composition Root，串接 STA UI 訊息迴圈、系統匣與 MTA 音訊背景執行緒。

## 自行建置

### 環境需求
- Windows 10（1903+）或 Windows 11
- [Rust 工具鏈](https://rustup.rs/)（`x86_64-pc-windows-msvc`）

### 常用指令

```powershell
# 程式碼格式檢查
cargo fmt --all -- --check

# Clippy 靜態檢查
cargo clippy --all-targets -- -D warnings

# 執行單元測試
cargo test

# 建置 Release 執行檔
cargo build --release
```

## 授權條款

本專案採用 [MIT 授權條款](LICENSE)。
