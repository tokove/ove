# 贡献指南

提交问题时，请注明操作系统、Rust 版本（最低要求 `1.92`）、提交号，并附上最短复现步骤、预期行为和实际结果。提交 PR 时，请按“一件事一个提交”保持 commit 清晰，并说明变更目的与复测结果。

在项目根目录运行基础检查：

```sh
cargo fmt --all -- --check
cargo check --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

涉及启动、输入、终端或浏览器的改动，请在 Windows 上使用 Release 构建（`cargo build --locked --release --bin ove`）复测对应入口。
