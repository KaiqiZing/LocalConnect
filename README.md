# LocalConnect — 跨平台局域网双向远程控制工具

基于 **Rust 后端** + **TypeScript 前端** + **Tauri v2** 构建的跨平台本地/局域网远程控制工具，原生支持 **Windows / macOS / Linux** 安装运行。

## 核心特性

1. **Rust 后端 + TypeScript 前端**
   - `crates/localconnect-core`: 高性能异步 Rust 核心引擎（二进制分帧协议、LAN 自动发现、同网段 Socket 调优、显示分辨率与刷新率协商、跨平台硬件加速策略、≤20% 资源硬性红线调度器、跨平台屏幕采集与输入注入）。
   - `crates/localconnect-cli`: 独立命令行工具与无头服务端/WebSocket 桥接进程。
   - `src-tauri`: Tauri v2 跨平台桌面宿主，直接产出 Windows (`.msi`/`.exe`)、macOS (`.dmg`/`.app`)、Linux (`.AppImage`/`.deb`/`.rpm`) 安装包。
   - `src`: 原生 TypeScript + Vite 高帧率远程控制界面。

2. **双向控制（客户端 ⇄ 服务端）**
   - 对称式 Peer 架构，任意一端建立连接后，可一键或按快捷键 `Ctrl+Alt+S` 瞬时切换：
     - **客户端控制服务端 (`client_controls_server`)**
     - **服务端控制客户端 (`server_controls_client`)**
     - **双向协作模式 (`dual_interactive`)**
   - 内置防回环输入保护（`InputInjector` 自动按控制方向切换锁状态），杜绝双向控制时的输入死循环。

3. **本地同一网络最优化 & 局域网直连**
   - **UDP 47820 零配置局域网自动发现**：自动广播主机名、系统、显示分辨率/最大刷新率、GPU 与显存信息，同网段设备自动置顶。
   - **同网段 TCP 低延迟调优**：自动检测子网掩码与同 L2 网段，启用 `TCP_NODELAY`、4 MiB 收发内核缓冲区、实时 EWMA RTT/抖动监测，以及背压丢弃旧帧策略（拒绝画面堆积延迟）。

4. **自适应分辨率 + macOS 2K/4K + 硬件最高刷新率**
   - 默认启用 **Adaptive 自适应模式**（通过 `ResizeObserver` + `devicePixelRatio` 动态匹配视口物理像素）。
   - **macOS 原生 2K (`2560×1440 HiDPI`) / 4K (`3840×2160 HiDPI`)** 与 ProMotion 120Hz+ 支持（CoreGraphics 显示模式枚举）。
   - 默认锁定被控端显示器的 **真实硬件最高刷新率**（Windows `EnumDisplaySettingsExW` / macOS `CGDisplayCopyAllDisplayModes` / Linux `xrandr`）。

5. **跨平台硬件加速 + 严格 ≤ 20% 硬件资源占用保护**
   - **Windows**: DXGI 枚举核显与独显，支持自由切换 `智能自动` / `核显优先 (Intel QuickSync / AMD iGPU)` / `独显优先 (NVIDIA NVENC / AMD AMF)` / `轻量软解`。
   - **macOS**: 自动识别 Apple Silicon M 系列芯片统一内存，优先使用 **VideoToolbox + Metal 媒体引擎** (`h264_videotoolbox` / `hevc_videotoolbox`)。
   - **Linux**: 支持 **VA-API**（Intel/AMD）与 **NVENC**（NVIDIA）。
   - **≤ 20% 硬件资源硬性红线 (`ResourceGuard`)**：
     - 显存硬上限 = 总显存 × 20%（例如 **10 GB 显卡显存硬上限严格 ≤ 2.0 GB**，实际通过 `surfaces<=4`、`rc-lookahead=0`、`bf=0` 控制在 ~100–200 MB）。
     - CPU 编码线程上限 = `floor(逻辑核心数 × 20%)`，GPU 编码负载 / 系统内存同样受 20% 红线闭环监控。
     - 当任意指标逼近 16% 预警线或触及 20% 时，自动执行逐级平滑降载（降码率 → 降帧率 → 微调缩放），负载回落至 12% 以下时自动恢复原画质与最高刷新率。

## 快速开始

### 1. 安装前端依赖并构建 UI
```bash
npm install
npm run build
```

### 2. 运行 Rust 核心测试（含双向控制端到端测试 & ≤20% 显存上限验证）
```bash
cargo test --workspace
```

### 3. 检测本机显示器、GPU 与 ≤20% 硬件预算
```bash
cargo run -p localconnect-cli -- inspect
```

### 4. 启动桌面客户端（开发模式 / 打包多端安装包）
```bash
# 开发模式运行桌面应用
npx tauri dev

# 打包当前操作系统的可安装程序（Windows .msi/.exe, macOS .dmg, Linux .AppImage/.deb）
npx tauri build
```

### 5. 无头服务端 / 浏览器桥接模式（适合 Linux 服务器或快速测试）
```bash
# 终端 1：启动 Rust 桥接服务
cargo run -p localconnect-cli -- bridge --ws-port 47830 --lan-port 47821 --pin 248610

# 终端 2：启动前端页面（浏览器打开 http://127.0.0.1:1420 自动连接 Rust 引擎）
npm run dev
```
