# 贡献指南

提交问题时，请注明操作系统、Rust 版本（最低要求 `1.92`）、ove 版本或提交号，并附上最短复现步骤、预期行为和实际结果。提交 PR 时，说明变更目的、影响的使用入口和复测结果。

在项目根目录运行基础检查：

```sh
cargo check --locked --workspace
cargo test --locked --workspace
```

涉及启动、输入、终端或浏览器的变更，请按 [Windows 验证指南](docs/windows-verification.md) 构建或下载 Windows Release 版本并复测相关操作。性能数据请记录测试机器、仓库和具体操作。
