# ove

ove 是一个桌面代码编辑器。在终端运行工具后，可以在同一个窗口查看 Git 变更、审阅 Diff 并继续编辑。

## 开始使用（Windows）

运行 `ove.exe`，点击标题栏的文件夹图标打开项目。也可以在 PowerShell 中运行 `.\ove.exe "C:\path\to\project"`。

Git 功能需要 Git for Windows，网页标签需要 Microsoft Edge WebView2 Runtime。

## 工作台

- **Files** 展示项目文件，点击打开编辑（默认软换行，支持 `Ctrl+Enter` 插入缩进新行），右键可新建、重命名、删除或刷新。
- **Diff** 自动更新 Git 变更，支持软换行逐行对比、暂存和提交。
- **Search**（`Ctrl+P`）用于查找项目文件和打开网址。代码、Diff 和网页共用一条标签栏，网页支持 `Ctrl` + 滚轮缩放与 `⋯` 菜单。
- **Terminal** 在项目目录启动 shell，可通过窗格 `⋯` 菜单或快捷键上下、左右分屏。

## 从源码构建（Windows）

在 Windows 上准备 Rust 1.92 或更高版本（`x86_64-pc-windows-msvc`）及包含 Windows SDK 的 Visual Studio C++ Build Tools，然后在仓库根目录运行。

```powershell
cargo build --locked --release --bin ove
.\target\release\ove.exe "C:\path\to\project"
```

[架构与界面设计](docs/design.md) · [贡献指南](CONTRIBUTING.md)

## 许可证

源码采用 [MIT 许可证](LICENSE)。字体和依赖的许可信息见 [第三方声明](THIRD_PARTY_NOTICES.md) 和 [许可证目录](licenses/)。
