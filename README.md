# ove

ove 是一个用 Rust 和 GPUI 实现的桌面代码编辑器。它把项目文件、Git 差异、网页预览和分屏终端放在同一个窗口里。首版以 Windows 为交付目标，当前处于原型验证阶段。

## 在 Windows 上构建和运行

安装 Git for Windows 并将 `git` 加入 `PATH`，准备 Rust `1.92+`（`x86_64-pc-windows-msvc`）、Visual Studio C++ Build Tools 和 Windows SDK，以及 Microsoft Edge WebView2 Runtime。在项目根目录打开 PowerShell，运行以下命令。

```powershell
cargo build --locked --release --bin ove
.\target\release\ove.exe "C:\path\to\your\git-repo"
```

从左侧 `Files` 打开代码文件，在 `Diff` 中查看仓库改动，或在 `Search` 中输入 `localhost:3000` 并回车打开网页预览。右侧终端在项目目录中启动 shell。

环境配置、发布验收清单、完整复测步骤和实测记录见 [Windows 验证指南](docs/windows-verification.md)。贡献流程见 [CONTRIBUTING.md](CONTRIBUTING.md)，模块设计见 [docs/design.md](docs/design.md)。

## 许可证与第三方声明

- ove 源码使用 [MIT 许可证](LICENSE)。
- 内嵌字体 `EBGaramond-Regular.otf` 取自上游无修改版 [octaviopardo/EBGaramond12](https://github.com/octaviopardo/EBGaramond12)（`Version 1.002`，SIL OFL 1.1，全文见 [licenses/EB-Garamond-OFL-1.1.txt](licenses/EB-Garamond-OFL-1.1.txt)）。
- 字体校验和、Lucide 图标及 Windows 发行包所需的全部第三方依赖许可声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) 与 [licenses/](licenses/)。
