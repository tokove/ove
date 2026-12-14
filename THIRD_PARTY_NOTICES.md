# Third-Party Notices

This file documents third-party fonts, icons, libraries, and runtime components used or linked by `ove` (including Windows Release binary distributions).

When redistributing a compiled `ove` binary (such as `ove.exe`), distribute this `THIRD_PARTY_NOTICES.md`, the root [`LICENSE`](LICENSE), and the [`licenses/`](licenses/) directory alongside the executable.

---

## 1. Embedded Font Software

### EB Garamond (Regular)
- **Bundled file**: `crates/ove-app/assets/EBGaramond-Regular.otf` (unmodified upstream original)
- **Upstream repository**: <https://github.com/octaviopardo/EBGaramond12>
- **Upstream path & commit**: `fonts/otf/EBGaramond-Regular.otf` at commit `106a4a6d377987459ae5e68673a4570f13b957fb`
- **Font version / family**: `EB Garamond` Regular, `Version 1.002`
- **File size**: `316,832` bytes
- **SHA-256**: `8d618a6bc6e1f4444e1990c39770a62ccbc29394e57afcc58acd530c16489275`
- **Copyright**:
  - Copyright 2017 The EB Garamond Project Authors (<https://github.com/octaviopardo/EBGaramond12>)
  - Copyright 2025 Deborah Khodanovich (RCS citation glyphs)
  - Original project by Georg Duffner (<https://github.com/georgd/EB-Garamond>)
- **License**: SIL Open Font License, Version 1.1 (OFL-1.1). Full verbatim license text is included in [`licenses/EB-Garamond-OFL-1.1.txt`](licenses/EB-Garamond-OFL-1.1.txt).

---

## 2. Bundled UI Icons

### Lucide Icons (embedded via `gpui-kit-assets 0.11.0`)
- **Upstream**: <https://lucide.dev> (bundled via <https://github.com/longbridge/gpui-kit>)
- **License**: ISC License (with portions derived from Feather Icons under the MIT License). Full verbatim license text is included in [`licenses/LICENSE-LUCIDE.txt`](licenses/LICENSE-LUCIDE.txt).

---

## 3. Core Rust Dependencies Linked into `ove`

The complete, pinned dependency graph is recorded in [`Cargo.lock`](Cargo.lock). Key direct and platform components include:

| Component | Version | License | Upstream |
|---|---|---|---|
| `gpui-kit` / `gpui-component` / `gpui-base` / `gpui-webview` | `0.11.0` | Apache-2.0 | <https://github.com/longbridge/gpui-kit> |
| `gpui-pre` (GPUI crate family) | `0.3.14` | Apache-2.0 | <https://github.com/zed-industries/zed> |
| `alacritty_terminal` | `0.26.0` | Apache-2.0 | <https://github.com/alacritty/alacritty> |
| `lb-wry` (Wry) | `0.53.3` | Apache-2.0 OR MIT | <https://github.com/tauri-apps/wry> |
| `webview2-com` / `webview2-com-sys` | `0.38.2` | MIT | <https://github.com/wravery/webview2-rs> |
| `trash` | `5.4.1` | [MIT](licenses/LICENSE-TRASH.txt) | <https://github.com/ArturKovacs/trash> |
| Additional Tree-sitter language grammars | Locked in `Cargo.lock` | [MIT](licenses/LICENSE-TREE-SITTER-GRAMMARS.txt) | crates.io |
| `similar` | `3.2.1` | Apache-2.0 | <https://github.com/mitsuhiko/similar> |
| `ignore` | `0.4.35` | Unlicense OR MIT | <https://github.com/BurntSushi/ripgrep> |
| `parking_lot` / `serde` / `anyhow` / `url` / `dirs` | Locked in `Cargo.lock` | MIT OR Apache-2.0 | crates.io |

Full Apache-2.0 license text is included in [`licenses/LICENSE-APACHE-2.0.txt`](licenses/LICENSE-APACHE-2.0.txt).

---

## 4. MPL-2.0 Transitive Dependencies (Source Availability Notice)

The following transitive dependencies in `Cargo.lock` are licensed under the **Mozilla Public License 2.0 (MPL-2.0)** and may be statically linked into compiled binaries (notably `dwrote` on Windows for DirectWrite text rendering):

| Crate | Version | Upstream Source |
|---|---|---|
| `dwrote` | `0.11.5` | <https://github.com/servo/dwrote-rs> |
| `option-ext` | `0.2.0` | <https://github.com/soc/option-ext> |
| `cssparser` / `cssparser-macros` | `0.29.6` / `0.6.1` | <https://github.com/servo/rust-cssparser> |
| `dtoa-short` | `0.3.5` | <https://github.com/upsuper/dtoa-short> |
| `selectors` | `0.24.0` | <https://github.com/servo/servo> |

In accordance with MPL-2.0 Section 3.2, `ove` does not modify these Covered Software files; their unmodified source code is publicly available from the upstream repositories listed above and on crates.io under the exact versions pinned in `Cargo.lock`. Full MPL-2.0 license text is included in [`licenses/LICENSE-MPL-2.0.txt`](licenses/LICENSE-MPL-2.0.txt).

---

## 5. Dual-Licensed Dependencies (License Election)

All remaining crates in `Cargo.lock` are licensed under permissive licenses (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `0BSD`, `CC0-1.0`, `Unlicense`, `BSL-1.0`, `NCSA`). For dual-licensed crates that include a copyleft option, `ove` elects the permissive license:

- `self_cell 1.3.0` (`Apache-2.0 OR GPL-2.0-only`): used under **Apache-2.0**.
- `r-efi 5.3.0` / `6.0.0` (`MIT OR Apache-2.0 OR LGPL-2.1-or-later`): used under **MIT** / **Apache-2.0**.

---

## 6. Windows System Runtime Dependency (Not Redistributed)

- **Microsoft Edge WebView2 Runtime**: Embedded web tabs on Windows dynamically load the system-installed Microsoft Edge WebView2 Runtime via `wry` / `webview2-com`. WebView2 Runtime is not bundled inside `ove.exe` and remains subject to Microsoft's WebView2 Runtime license terms.
