# ove

ove 是一个使用 Rust 与 GPUI 开发的个人桌面代码编辑器，将项目文件、Git 差异、内嵌网页标签和分屏终端整合在同一个窗口中，首版面向 Windows 交付。

## 主要功能

- **Files**：项目文件树与实时目录监听，支持切换项目目录、新建/重命名/删除文件与文件夹，以及二进制/大文件保护。
- **Diff**：实时展示 Git 变更统计与按 hunk 折叠的逐行差异，支持暂存/取消暂存、提交、分支切换及外部改盘自动同步或冲突对比。
- **Search & 网页标签**：统一搜索框（`Ctrl+P`）支持文件名模糊匹配（含 `file:line` 跳转）、项目全文检索与网址输入；代码、Diff、网页共用一条标签栏，网页标签基于 WebView2，提供地址栏、前进/后退、刷新/停止、缩放、DevTools 与新窗口标签化打开。
- **分屏终端**：集成终端支持上下/左右嵌套分屏与布局持久化、中文/CJK IME 输入、划词复制与粘贴、全屏 TUI 鼠标上报、字体缩放、滚动回看及退出后重启。

## 构建与运行（Windows）

准备 Git for Windows、Rust `1.92+`（`x86_64-pc-windows-msvc`）、Visual Studio C++ Build Tools / Windows SDK 及 Microsoft Edge WebView2 Runtime：

```powershell
cargo build --locked --release --bin ove
.\target\release\ove.exe "C:\path\to\your\project"
```

更多说明见 [架构与界面设计](docs/design.md) 与 [贡献指南](CONTRIBUTING.md)。

## 许可证

- 源码采用 [MIT 许可证](LICENSE)。
- 字体（`EBGaramond-Regular.otf`，SIL OFL 1.1）及第三方依赖声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) 与 [licenses/](licenses/)。
