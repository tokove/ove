use std::borrow::Cow;
use std::sync::Arc;

use gpui_kit::assets::{Assets, IconName, icon_assets};
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::*;

/// Unmodified upstream EB Garamond Regular OpenType font (`Version 1.002`)
/// sourced from `https://github.com/octaviopardo/EBGaramond12`
/// (`fonts/otf/EBGaramond-Regular.otf`, commit `106a4a6d377987459ae5e68673a4570f13b957fb`),
/// licensed under SIL OFL 1.1 (`licenses/EB-Garamond-OFL-1.1.txt`).
const EB_GARAMOND_OTF: &[u8] = include_bytes!("../assets/EBGaramond-Regular.otf");

/// Embedded custom SVG assets (warm-paper file/folder/tab icons and 10×10 Windows window controls).
const CUSTOM_SVGS: &[(&str, &[u8])] = &[
    // Folders
    (
        "ove-icons/folder.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 4.1C1.5 3.2 2.2 2.5 3.1 2.5H6.0C6.5 2.5 6.9 2.7 7.2 3.1L8.1 4.2H12.9C13.8 4.2 14.5 4.9 14.5 5.8V12.2C14.5 13.1 13.8 13.8 12.9 13.8H3.1C2.2 13.8 1.5 13.1 1.5 12.2Z" fill="#8C8578" fill-opacity="0.14" stroke="#8C8578" stroke-width="1.15"/></svg>"##,
    ),
    (
        "ove-icons/folder-open.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 12.2V4.1C1.5 3.2 2.2 2.5 3.1 2.5H6.0C6.5 2.5 6.9 2.7 7.2 3.1L8.1 4.2H12.2C13.0 4.2 13.6 4.8 13.6 5.6V6.8" fill="none" stroke="#8C8578" stroke-width="1.15"/><path d="M1.7 12.6L3.1 7.7C3.3 7.1 3.8 6.8 4.4 6.8H13.8C14.5 6.8 14.9 7.4 14.7 8.1L13.4 12.7C13.2 13.3 12.7 13.8 12.0 13.8H2.8C2.0 13.8 1.5 13.2 1.7 12.6Z" fill="#8C8578" fill-opacity="0.16" stroke="#8C8578" stroke-width="1.15"/></svg>"##,
    ),
    (
        "ove-icons/fsrc.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 4.1C1.5 3.2 2.2 2.5 3.1 2.5H6.0C6.5 2.5 6.9 2.7 7.2 3.1L8.1 4.2H12.9C13.8 4.2 14.5 4.9 14.5 5.8V12.2C14.5 13.1 13.8 13.8 12.9 13.8H3.1C2.2 13.8 1.5 13.1 1.5 12.2Z" fill="#8C8578" fill-opacity="0.14" stroke="#8C8578" stroke-width="1.15"/><path d="M6.5 7.4L4.8 9.0L6.5 10.6M9.5 7.4L11.2 9.0L9.5 10.6" fill="none" stroke="#4E9A51" stroke-width="1.2"/></svg>"##,
    ),
    (
        "ove-icons/fsrc-open.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 12.2V4.1C1.5 3.2 2.2 2.5 3.1 2.5H6.0C6.5 2.5 6.9 2.7 7.2 3.1L8.1 4.2H12.2C13.0 4.2 13.6 4.8 13.6 5.6V6.8" fill="none" stroke="#8C8578" stroke-width="1.15"/><path d="M1.7 12.6L3.1 7.7C3.3 7.1 3.8 6.8 4.4 6.8H13.8C14.5 6.8 14.9 7.4 14.7 8.1L13.4 12.7C13.2 13.3 12.7 13.8 12.0 13.8H2.8C2.0 13.8 1.5 13.2 1.7 12.6Z" fill="#8C8578" fill-opacity="0.16" stroke="#8C8578" stroke-width="1.15"/><path d="M6.8 8.9L5.3 10.3L6.8 11.7M9.6 8.9L11.1 10.3L9.6 11.7" fill="none" stroke="#4E9A51" stroke-width="1.15"/></svg>"##,
    ),
    (
        "ove-icons/ghf.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 4.1C1.5 3.2 2.2 2.5 3.1 2.5H6.0C6.5 2.5 6.9 2.7 7.2 3.1L8.1 4.2H12.9C13.8 4.2 14.5 4.9 14.5 5.8V12.2C14.5 13.1 13.8 13.8 12.9 13.8H3.1C2.2 13.8 1.5 13.1 1.5 12.2Z" fill="#8C8578" fill-opacity="0.14" stroke="#8C8578" stroke-width="1.15"/><path d="M8 6.5C6.6 6.5 5.5 7.6 5.5 9.0C5.5 10.1 6.2 11.0 7.2 11.3C7.3 11.3 7.4 11.2 7.4 11.1V10.5C6.7 10.7 6.5 10.2 6.5 10.2C6.4 9.9 6.2 9.8 6.2 9.8C6.0 9.7 6.2 9.7 6.2 9.7C6.5 9.7 6.6 10.0 6.6 10.0C6.9 10.4 7.3 10.3 7.4 10.2C7.4 10.0 7.5 9.9 7.6 9.8C7.0 9.7 6.4 9.5 6.4 8.5C6.4 8.2 6.5 8.0 6.7 7.8C6.7 7.7 6.6 7.4 6.7 7.1C6.7 7.1 6.9 7.0 7.4 7.4C7.8 7.3 8.2 7.3 8.6 7.4C9.1 7.0 9.3 7.1 9.3 7.1C9.4 7.4 9.3 7.7 9.3 7.8C9.5 8.0 9.6 8.2 9.6 8.5C9.6 9.5 9.0 9.7 8.4 9.8C8.5 9.9 8.6 10.1 8.6 10.4V11.1C8.6 11.2 8.7 11.3 8.8 11.3C9.8 11.0 10.5 10.1 10.5 9.0C10.5 7.6 9.4 6.5 8 6.5Z" fill="#2D2A24"/></svg>"##,
    ),
    (
        "ove-icons/fvsc.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 4.1C1.5 3.2 2.2 2.5 3.1 2.5H6.0C6.5 2.5 6.9 2.7 7.2 3.1L8.1 4.2H12.9C13.8 4.2 14.5 4.9 14.5 5.8V12.2C14.5 13.1 13.8 13.8 12.9 13.8H3.1C2.2 13.8 1.5 13.1 1.5 12.2Z" fill="#8C8578" fill-opacity="0.14" stroke="#8C8578" stroke-width="1.15"/><path d="M9.60 6.30 L7.14 8.56 L5.77 7.53 L5.20 7.86 L6.55 9.10 L5.20 10.34 L5.77 10.68 L7.14 9.64 L9.60 11.90 L10.80 11.32 L10.80 6.88Z M9.56 7.79 L9.56 10.41 L7.81 9.10Z" fill="#007ACC" fill-rule="evenodd"/></svg>"##,
    ),
    // Languages & frameworks
    (
        "ove-icons/rs.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M13.88 7.54 L15.29 7.68 L15.29 8.32 L13.88 8.46 L13.61 9.83 L14.86 10.50 L14.62 11.08 L13.26 10.67 L12.48 11.84 L13.38 12.93 L12.93 13.38 L11.84 12.48 L10.67 13.26 L11.08 14.62 L10.50 14.86 L9.83 13.61 L8.46 13.88 L8.32 15.29 L7.68 15.29 L7.54 13.88 L6.17 13.61 L5.50 14.86 L4.92 14.62 L5.33 13.26 L4.16 12.48 L3.07 13.38 L2.62 12.93 L3.52 11.84 L2.74 10.67 L1.38 11.08 L1.14 10.50 L2.39 9.83 L2.12 8.46 L0.71 8.32 L0.71 7.68 L2.12 7.54 L2.39 6.17 L1.14 5.50 L1.38 4.92 L2.74 5.33 L3.52 4.16 L2.62 3.07 L3.07 2.62 L4.16 3.52 L5.33 2.74 L4.92 1.38 L5.50 1.14 L6.17 2.39 L7.54 2.12 L7.68 0.71 L8.32 0.71 L8.46 2.12 L9.83 2.39 L10.50 1.14 L11.08 1.38 L10.67 2.74 L11.84 3.52 L12.93 2.62 L13.38 3.07 L12.48 4.16 L13.26 5.33 L14.62 4.92 L14.86 5.50 L13.61 6.17Z" fill="#2D2A24"/><circle cx="8" cy="8" r="4.9" fill="#FAF9F5"/><path d="M5.4 5.2H8.5C9.7 5.2 10.4 5.8 10.4 6.8C10.4 7.7 9.8 8.3 8.8 8.4L10.3 10.5H11.1V11.2H9.3L7.8 8.6H6.5V10.5H7.4V11.2H4.7V10.5H5.4V5.9H4.7V5.2ZM6.5 5.9V7.8H8.3C9.0 7.8 9.3 7.4 9.3 6.85C9.3 6.3 9.0 5.9 8.3 5.9Z" fill="#2D2A24"/></svg>"##,
    ),
    (
        "ove-icons/ts.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><rect x="1.2" y="1.2" width="13.6" height="13.6" rx="2.4" fill="#3178C6"/><path d="M4.83 8.82 L6.50 8.82 L6.50 13.32 L7.64 13.32 L7.64 8.82 L9.31 8.82 L9.31 7.87 L4.83 7.87 Z" fill="#FFFFFF"/><path d="M12.79 9.44 L13.89 9.44 C13.88 8.47 13.08 7.80 11.87 7.80 C10.67 7.80 9.80 8.46 9.80 9.45 C9.80 10.25 10.37 10.71 11.29 10.93 L11.88 11.08 C12.47 11.23 12.80 11.40 12.81 11.76 C12.80 12.16 12.42 12.43 11.84 12.43 C11.24 12.43 10.81 12.16 10.77 11.61 L9.66 11.61 C9.69 12.79 10.53 13.40 11.85 13.40 C13.18 13.40 13.97 12.76 13.97 11.77 C13.97 10.86 13.28 10.38 12.33 10.17 L11.84 10.05 C11.37 9.94 10.97 9.76 10.98 9.37 C10.98 9.02 11.29 8.76 11.86 8.76 C12.41 8.76 12.75 9.01 12.79 9.44 Z" fill="#FFFFFF"/></svg>"##,
    ),
    (
        "ove-icons/js.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><rect x="1.2" y="1.2" width="13.6" height="13.6" rx="2.4" fill="#F7DF1E"/><path d="M7.29 7.87 L7.29 11.67 C7.29 12.20 7.06 12.47 6.63 12.47 C6.23 12.47 5.97 12.22 5.96 11.79 L4.82 11.79 C4.81 12.88 5.59 13.40 6.57 13.40 C7.68 13.40 8.43 12.73 8.43 11.67 L8.43 7.87 Z" fill="#323330"/><path d="M12.21 9.44 L13.31 9.44 C13.29 8.47 12.50 7.80 11.28 7.80 C10.09 7.80 9.21 8.46 9.22 9.45 C9.22 10.25 9.78 10.71 10.70 10.93 L11.30 11.08 C11.89 11.23 12.22 11.40 12.22 11.76 C12.22 12.16 11.84 12.43 11.26 12.43 C10.66 12.43 10.23 12.16 10.19 11.61 L9.07 11.61 C9.10 12.79 9.95 13.40 11.27 13.40 C12.60 13.40 13.38 12.76 13.38 11.77 C13.38 10.86 12.70 10.38 11.75 10.17 L11.26 10.05 C10.79 9.94 10.39 9.76 10.40 9.37 C10.40 9.02 10.71 8.76 11.27 8.76 C11.83 8.76 12.16 9.01 12.21 9.44 Z" fill="#323330"/></svg>"##,
    ),
    (
        "ove-icons/tsx.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="8" cy="8" rx="6.6" ry="2.5" fill="none" stroke="#3178C6" stroke-width="1.15"/><ellipse cx="8" cy="8" rx="6.6" ry="2.5" fill="none" stroke="#3178C6" stroke-width="1.15" transform="rotate(60 8 8)"/><ellipse cx="8" cy="8" rx="6.6" ry="2.5" fill="none" stroke="#3178C6" stroke-width="1.15" transform="rotate(120 8 8)"/><circle cx="8" cy="8" r="1.45" fill="#3178C6"/></svg>"##,
    ),
    (
        "ove-icons/jsx.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="8" cy="8" rx="6.6" ry="2.5" fill="none" stroke="#149ECA" stroke-width="1.15"/><ellipse cx="8" cy="8" rx="6.6" ry="2.5" fill="none" stroke="#149ECA" stroke-width="1.15" transform="rotate(60 8 8)"/><ellipse cx="8" cy="8" rx="6.6" ry="2.5" fill="none" stroke="#149ECA" stroke-width="1.15" transform="rotate(120 8 8)"/><circle cx="8" cy="8" r="1.45" fill="#149ECA"/></svg>"##,
    ),
    (
        "ove-icons/py.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M7.9 1.2C4.9 1.2 5.0 2.5 5.0 2.5V4.0H8.0V4.6H3.8C3.8 4.6 1.6 4.4 1.6 7.6C1.6 10.7 3.4 10.6 3.4 10.6H4.6V9.1C4.6 9.1 4.5 7.3 6.4 7.3H9.4C9.4 7.3 11.0 7.3 11.0 5.7V3.0C11.0 3.0 11.3 1.2 7.9 1.2Z" fill="#3776AB"/><circle cx="6.4" cy="2.8" r="0.65" fill="#FFFFFF"/><path d="M8.1 14.8C11.1 14.8 11.0 13.5 11.0 13.5V12.0H8.0V11.4H12.2C12.2 11.4 14.4 11.6 14.4 8.4C14.4 5.3 12.6 5.4 12.6 5.4H11.4V6.9C11.4 6.9 11.5 8.7 9.6 8.7H6.6C6.6 8.7 5.0 8.7 5.0 10.3V13.0C5.0 13.0 4.7 14.8 8.1 14.8Z" fill="#F2C938"/><circle cx="9.6" cy="13.1" r="0.65" fill="#FFFFFF"/></svg>"##,
    ),
    (
        "ove-icons/go.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M0.9 6.0H3.1M0.5 8.0H2.6M1.2 10.0H2.9" stroke="#00ADD8" stroke-width="1.15"/><path d="M7.77 6.89 L9.34 6.89 C9.40 5.61 8.40 4.70 6.92 4.70 C5.20 4.70 3.64 5.91 3.30 8.01 C2.96 10.04 4.00 11.30 5.84 11.30 C7.50 11.30 8.85 10.27 9.13 8.55 L9.27 7.70 L6.50 7.70 L6.32 8.83 L7.59 8.83 C7.46 9.51 6.88 9.94 6.04 9.94 C5.08 9.94 4.68 9.23 4.89 7.99 C5.09 6.76 5.85 6.06 6.79 6.06 C7.41 6.06 7.72 6.37 7.77 6.89 Z" fill="#00ADD8"/><path d="M15.90 8.10 C16.26 5.93 15.09 4.70 13.32 4.70 C11.63 4.70 10.14 5.84 9.80 7.92 C9.44 10.08 10.62 11.30 12.40 11.30 C14.07 11.30 15.55 10.18 15.90 8.10 Z M14.35 7.92 C14.13 9.21 13.42 9.94 12.45 9.94 C11.58 9.94 11.14 9.32 11.35 8.10 C11.56 6.81 12.28 6.06 13.26 6.06 C14.14 6.06 14.54 6.71 14.35 7.92 Z" fill="#00ADD8"/></svg>"##,
    ),
    (
        "ove-icons/c.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.0L14.2 4.5V11.5L8 15.0L1.8 11.5V4.5Z" fill="#5C6BC0"/><path d="M10.88 7.01 C10.69 5.48 9.54 4.60 8.01 4.60 C6.26 4.60 4.92 5.83 4.92 8.00 C4.92 10.16 6.23 11.40 8.01 11.40 C9.70 11.40 10.73 10.27 10.88 9.05 L9.46 9.05 C9.33 9.75 8.77 10.16 8.03 10.16 C7.02 10.16 6.34 9.42 6.34 8.00 C6.34 6.62 7.01 5.84 8.04 5.84 C8.80 5.84 9.36 6.28 9.46 7.01 Z" fill="#FFFFFF"/></svg>"##,
    ),
    (
        "ove-icons/cpp.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" stroke-linecap="round" stroke-linejoin="round"><path fill="#00599c" d="M118.766 95.82c.89-1.543 1.441-3.28 1.441-4.843V36.78c0-1.558-.55-3.297-1.441-4.84l-55.32 31.94Zm0 0"/><path fill="#004482" d="m68.36 126.586 46.933-27.094c1.352-.781 2.582-2.129 3.473-3.672l-55.32-31.94L8.12 95.82c.89 1.543 2.121 2.89 3.473 3.672l46.933 27.094c2.703 1.562 7.13 1.562 9.832 0Zm0 0"/><path fill="#659ad2" d="M118.766 31.941c-.891-1.546-2.121-2.894-3.473-3.671L68.359 1.172c-2.703-1.563-7.129-1.563-9.832 0L11.594 28.27C8.89 29.828 6.68 33.66 6.68 36.78v54.196c0 1.562.55 3.3 1.441 4.843L63.445 63.88Zm0 0"/><path fill="#fff" d="M63.445 26.035c-20.867 0-37.843 16.977-37.843 37.844s16.976 37.844 37.843 37.844c13.465 0 26.024-7.247 32.77-18.91L79.84 73.335c-3.38 5.84-9.66 9.465-16.395 9.465-10.433 0-18.922-8.488-18.922-18.922 0-10.434 8.49-18.922 18.922-18.922 6.73 0 13.017 3.629 16.39 9.465l16.38-9.477c-6.75-11.664-19.305-18.91-32.77-18.91zM92.88 57.57v4.207h-4.207v4.203h4.207v4.207h4.203V65.98h4.203v-4.203h-4.203V57.57H92.88zm15.766 0v4.207h-4.204v4.203h4.204v4.207h4.207V65.98h4.203v-4.203h-4.203V57.57h-4.207z"/></svg>"##,
    ),
    (
        "ove-icons/cs.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M8 1.0L14.2 4.5V11.5L8 15.0L1.8 11.5V4.5Z" fill="#68217A"/><path d="M8.53 7.12 C8.37 5.78 7.34 5.00 5.99 5.00 C4.45 5.00 3.27 6.09 3.27 8.00 C3.27 9.90 4.43 11.00 5.99 11.00 C7.49 11.00 8.39 10.00 8.53 8.93 L7.28 8.92 C7.16 9.55 6.67 9.91 6.01 9.91 C5.13 9.91 4.52 9.25 4.52 8.00 C4.52 6.79 5.12 6.09 6.02 6.09 C6.70 6.09 7.18 6.48 7.28 7.12 Z" fill="#FFFFFF"/><path d="M10.0 6.1L9.4 9.9M11.8 6.1L11.2 9.9M8.9 7.2H12.4M8.7 8.8H12.2" stroke="#FFFFFF" stroke-width="1.05"/></svg>"##,
    ),
    (
        "ove-icons/java.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M3.0 7.3H10.8V10.5C10.8 12.1 9.5 13.2 7.9 13.2H5.9C4.3 13.2 3.0 12.1 3.0 10.5Z" fill="#5382A1"/><path d="M10.8 8.2H11.9C12.9 8.2 13.6 8.9 13.6 9.8C13.6 10.7 12.9 11.4 11.9 11.4H10.8" fill="none" stroke="#5382A1" stroke-width="1.2"/><path d="M2.2 14.5H11.8" stroke="#5382A1" stroke-width="1.2"/><path d="M5.6 5.6C4.9 4.6 6.5 3.8 5.7 2.2M8.2 5.6C7.5 4.6 9.1 3.8 8.3 2.2" fill="none" stroke="#EA2D2E" stroke-width="1.2"/></svg>"##,
    ),
    (
        "ove-icons/kt.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M2.0 2.0H8.0L2.0 8.0Z" fill="#7F52FF"/><path d="M2.0 14.0L14.0 2.0H8.0L2.0 8.0Z" fill="#E44857"/><path d="M2.0 14.0H14.0L8.0 8.0Z" fill="#B125EA"/></svg>"##,
    ),
    (
        "ove-icons/swift.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M10.8 2.2C13.1 4.0 14.1 6.9 13.2 9.1C13.9 10.1 14.0 11.1 13.6 11.7C13.0 11.0 12.2 10.7 11.4 11.1C9.5 12.2 6.6 12.0 4.0 10.4C2.8 9.6 1.9 8.5 1.3 7.4C3.0 8.9 5.1 9.9 7.2 10.5C5.5 9.1 4.0 7.2 3.2 5.4C4.6 7.0 6.3 8.3 7.9 9.2C6.7 7.6 5.7 5.8 5.0 3.8C6.9 5.9 9.2 7.7 11.5 8.9C12.2 7.1 11.9 4.6 10.8 2.2Z" fill="#F05138"/></svg>"##,
    ),
    (
        "ove-icons/rb.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M4.1 2.2H11.9L14.6 6.0L8.0 14.0L1.4 6.0Z" fill="#CC342D"/><path d="M1.4 6.0H14.6M4.1 2.2L5.8 6.0L8.0 2.2L10.2 6.0L11.9 2.2M5.8 6.0L8.0 14.0L10.2 6.0" fill="none" stroke="#FFFFFF" stroke-opacity="0.45" stroke-width="0.8"/></svg>"##,
    ),
    (
        "ove-icons/php.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="8" cy="8" rx="7.1" ry="4.6" fill="#777BB4"/><path d="M3.05 10.65 L3.97 10.65 L4.22 9.11 L4.25 9.11 C4.31 9.37 4.53 9.62 4.96 9.62 C5.60 9.62 6.20 9.12 6.36 8.14 C6.52 7.13 6.06 6.67 5.46 6.67 C5.01 6.67 4.71 6.93 4.56 7.20 L4.53 7.20 L4.61 6.71 L3.71 6.71 Z M4.37 8.14 C4.44 7.67 4.68 7.38 5.02 7.38 C5.36 7.38 5.49 7.68 5.42 8.14 C5.34 8.60 5.10 8.90 4.77 8.90 C4.43 8.90 4.29 8.61 4.37 8.14 Z" fill="#FFFFFF"/><path d="M7.71 7.94 C7.77 7.61 8.00 7.42 8.29 7.42 C8.58 7.42 8.71 7.61 8.66 7.93 L8.39 9.57 L9.30 9.57 L9.61 7.75 C9.72 7.10 9.39 6.67 8.79 6.67 C8.36 6.67 8.02 6.88 7.84 7.23 L7.80 7.23 L8.05 5.75 L7.16 5.75 L6.53 9.57 L7.44 9.57 Z" fill="#FFFFFF"/><path d="M9.61 10.65 L10.52 10.65 L10.78 9.11 L10.80 9.11 C10.87 9.37 11.09 9.62 11.52 9.62 C12.15 9.62 12.75 9.12 12.91 8.14 C13.08 7.13 12.62 6.67 12.02 6.67 C11.56 6.67 11.27 6.93 11.12 7.20 L11.09 7.20 L11.17 6.71 L10.27 6.71 Z M10.92 8.14 C11.00 7.67 11.24 7.38 11.58 7.38 C11.92 7.38 12.05 7.68 11.98 8.14 C11.89 8.60 11.66 8.90 11.33 8.90 C10.99 8.90 10.85 8.61 10.92 8.14 Z" fill="#FFFFFF"/></svg>"##,
    ),
    (
        "ove-icons/lua.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><circle cx="7.2" cy="8.8" r="5.5" fill="#2C2D72"/><circle cx="9.4" cy="6.6" r="1.65" fill="#FFFFFF"/><circle cx="13.4" cy="2.6" r="1.5" fill="#2C2D72"/></svg>"##,
    ),
    (
        "ove-icons/dart.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M4.2 3.8L1.4 6.6L3.6 11.8L5.8 14.0H12.0V11.6L4.2 3.8Z" fill="#0175C2"/><path d="M4.2 3.8L6.6 1.4L11.8 3.6L14.0 5.8V12.0H11.6L4.2 3.8Z" fill="#13B9FD"/><path d="M4.2 3.8L11.6 11.6" stroke="#FFFFFF" stroke-opacity="0.7" stroke-width="0.9"/></svg>"##,
    ),
    (
        "ove-icons/zig.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 4.0H4.6L3.4 5.5H2.8V10.5H3.8L2.6 12.0H1.5Z" fill="#F7A41D"/><path d="M14.5 4.0H13.4L12.2 5.5H13.2V10.5H11.4L12.6 12.0H14.5Z" fill="#F7A41D"/><path d="M5.4 4.0H12.4L6.8 10.5H11.4L10.2 12.0H3.6L9.2 5.5H4.2Z" fill="#F7A41D"/></svg>"##,
    ),
    (
        "ove-icons/html.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M2.1 1.5H13.9L12.8 13.1L8.0 14.6L3.2 13.1Z" fill="#E34F26"/><path d="M8.0 1.5H13.9L12.8 13.1L8.0 14.6Z" fill="#F16529"/><path d="M7.97 11.40 C9.53 11.40 10.57 10.42 10.57 9.04 C10.57 7.76 9.68 6.85 8.48 6.85 C7.84 6.85 7.32 7.12 7.09 7.49 L7.05 7.49 L7.21 5.91 L10.18 5.91 L10.18 4.60 L5.87 4.60 L5.58 8.22 L7.01 8.48 C7.19 8.18 7.57 8.00 7.96 8.00 C8.58 8.00 9.02 8.44 9.01 9.08 C9.02 9.72 8.58 10.16 7.97 10.16 C7.45 10.16 7.02 9.83 7.00 9.34 L5.43 9.34 C5.45 10.54 6.50 11.40 7.97 11.40 Z" fill="#FFFFFF"/></svg>"##,
    ),
    (
        "ove-icons/css.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M2.1 1.5H13.9L12.8 13.1L8.0 14.6L3.2 13.1Z" fill="#1572B6"/><path d="M8.0 1.5H13.9L12.8 13.1L8.0 14.6Z" fill="#33A9DC"/><path d="M7.98 11.40 C9.53 11.40 10.63 10.58 10.63 9.43 C10.63 8.61 10.10 8.03 9.07 7.91 L9.07 7.86 C9.84 7.75 10.38 7.24 10.38 6.49 C10.38 5.41 9.41 4.60 7.99 4.60 C6.56 4.60 5.52 5.43 5.51 6.60 L7.04 6.60 C7.05 6.15 7.46 5.85 7.99 5.85 C8.50 5.85 8.84 6.15 8.84 6.60 C8.84 7.06 8.43 7.37 7.85 7.37 L7.20 7.37 L7.20 8.51 L7.85 8.51 C8.52 8.51 8.95 8.84 8.95 9.31 C8.95 9.77 8.55 10.10 7.98 10.10 C7.42 10.10 7.00 9.80 6.98 9.36 L5.37 9.36 C5.39 10.56 6.46 11.40 7.98 11.40 Z" fill="#FFFFFF"/></svg>"##,
    ),
    (
        "ove-icons/scss.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.6" fill="#CC6699"/><path d="M9.40 6.61 L11.02 6.61 C11.23 5.28 10.33 4.40 8.70 4.40 C7.10 4.40 5.81 5.27 5.59 6.58 C5.42 7.64 6.07 8.24 7.23 8.52 L7.93 8.69 C8.67 8.86 8.99 9.08 8.93 9.47 C8.86 9.90 8.41 10.20 7.72 10.20 C6.97 10.20 6.53 9.85 6.61 9.17 L4.99 9.17 C4.73 10.81 5.75 11.60 7.51 11.60 C9.26 11.60 10.42 10.81 10.64 9.48 C10.83 8.36 10.18 7.67 8.85 7.37 L8.27 7.23 C7.66 7.09 7.28 6.87 7.37 6.46 C7.44 6.07 7.81 5.80 8.47 5.80 C9.13 5.80 9.43 6.10 9.40 6.61 Z" fill="#FFFFFF"/></svg>"##,
    ),
    (
        "ove-icons/vue.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M1.2 2.4H4.1L8.0 9.1L11.9 2.4H14.8L8.0 13.9Z" fill="#41B883"/><path d="M4.1 2.4H6.4L8.0 5.2L9.6 2.4H11.9L8.0 9.1Z" fill="#35495E"/></svg>"##,
    ),
    (
        "ove-icons/svelte.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M12.2 3.1C11.1 1.5 8.8 1.1 7.2 2.1L4.5 3.8C3.4 4.5 2.9 5.8 3.2 7.0C3.3 7.4 3.5 7.7 3.7 8.0C3.4 8.5 3.2 9.1 3.3 9.7C3.4 10.4 3.7 11.0 4.2 11.5C5.3 13.1 7.6 13.5 9.2 12.5L11.9 10.8C13.0 10.1 13.5 8.8 13.2 7.6C13.1 7.2 12.9 6.9 12.7 6.6C13.0 6.1 13.2 5.5 13.1 4.9C13.0 4.2 12.7 3.6 12.2 3.1Z" fill="#FF3E00"/><path d="M10.4 5.0C9.8 4.2 8.7 4.0 7.9 4.5L5.8 5.9C5.0 6.4 5.1 7.5 6.0 7.9L9.6 9.1C10.5 9.5 10.6 10.6 9.8 11.1L7.7 12.4C6.9 12.9 5.8 12.7 5.2 11.9" fill="none" stroke="#FFFFFF" stroke-width="1.25"/></svg>"##,
    ),
    // Shell, scripts & infrastructure
    (
        "ove-icons/ps1.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M3.4 2.4H14.2C14.6 2.4 14.9 2.8 14.8 3.2L13.0 12.8C12.9 13.3 12.5 13.6 12.0 13.6H1.8C1.4 13.6 1.1 13.2 1.2 12.8L3.0 3.2C3.1 2.7 3.0 2.4 3.4 2.4Z" fill="#2671BE"/><path d="M4.8 5.5L7.9 8.0L4.1 10.6M7.9 10.9H11.0" fill="none" stroke="#FFFFFF" stroke-width="1.4"/></svg>"##,
    ),
    (
        "ove-icons/sh.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><rect x="1.4" y="2.4" width="13.2" height="11.2" rx="2.0" fill="#4EAA25"/><path d="M4.3 6.0L6.8 8.0L4.3 10.0M7.9 10.4H11.4" fill="none" stroke="#FFFFFF" stroke-width="1.35"/></svg>"##,
    ),
    (
        "ove-icons/cmd.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><rect x="1.4" y="2.4" width="13.2" height="11.2" rx="1.6" fill="#3B3A36"/><path d="M4.2 6.2L6.6 8.2L4.2 10.2M7.6 10.4H11.2" fill="none" stroke="#FFFFFF" stroke-width="1.3"/></svg>"##,
    ),
    (
        "ove-icons/docker.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" stroke-linecap="round" stroke-linejoin="round"><path fill="#2496ED" d="M21.81 10.25c-.06-.04-.56-.43-1.64-.43-.28 0-.56.03-.84.08-.21-1.4-1.38-2.11-1.43-2.14l-.29-.17-.18.27c-.24.36-.43.77-.51 1.19-.2.8-.08 1.56.33 2.21-.49.28-1.29.35-1.46.35H2.62c-.34 0-.62.28-.62.63 0 1.15.18 2.3.58 3.38.45 1.19 1.13 2.07 2 2.61.98.6 2.59.94 4.42.94.79 0 1.61-.07 2.42-.22 1.12-.2 2.2-.59 3.19-1.16A8.3 8.3 0 0 0 16.78 16c1.05-1.17 1.67-2.5 2.12-3.65h.19c1.14 0 1.85-.46 2.24-.85.26-.24.45-.53.59-.87l.08-.24zm-17.96.99h1.76c.08 0 .16-.07.16-.16V9.5c0-.08-.07-.16-.16-.16H3.85c-.09 0-.16.07-.16.16v1.58c.01.09.07.16.16.16m2.43 0h1.76c.08 0 .16-.07.16-.16V9.5c0-.08-.07-.16-.16-.16H6.28c-.09 0-.16.07-.16.16v1.58c.01.09.07.16.16.16m2.47 0h1.75c.1 0 .17-.07.17-.16V9.5c0-.08-.06-.16-.17-.16H8.75c-.08 0-.15.07-.15.16v1.58c0 .09.06.16.15.16m2.44 0h1.77c.08 0 .15-.07.15-.16V9.5c0-.08-.06-.16-.15-.16h-1.77c-.08 0-.15.07-.15.16v1.58c0 .09.07.16.15.16M6.28 9h1.76c.08 0 .16-.09.16-.18V7.25c0-.09-.07-.16-.16-.16H6.28c-.09 0-.16.06-.16.16v1.57c.01.09.07.18.16.18m2.47 0h1.75c.1 0 .17-.09.17-.18V7.25c0-.09-.06-.16-.17-.16H8.75c-.08 0-.15.06-.15.16v1.57c0 .09.06.18.15.18m2.44 0h1.77c.08 0 .15-.09.15-.18V7.25c0-.09-.07-.16-.15-.16h-1.77c-.08 0-.15.06-.15.16v1.57c0 .09.07.18.15.18m0-2.28h1.77c.08 0 .15-.07.15-.16V5c0-.1-.07-.17-.15-.17h-1.77c-.08 0-.15.06-.15.17v1.56c0 .08.07.16.15.16m2.46 4.52h1.76c.09 0 .16-.07.16-.16V9.5c0-.08-.07-.16-.16-.16h-1.76c-.08 0-.15.07-.15.16v1.58c0 .09.07.16.15.16"/></svg>"##,
    ),
    (
        "ove-icons/sql.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M2.7 3.7V12.3C2.7 13.4 5.1 14.2 8.0 14.2C10.9 14.2 13.3 13.4 13.3 12.3V3.7Z" fill="#D9932E"/><ellipse cx="8" cy="3.7" rx="5.3" ry="1.9" fill="#E8AC46"/><path d="M2.7 6.9C2.7 8.0 5.1 8.8 8.0 8.8C10.9 8.8 13.3 8.0 13.3 6.9M2.7 9.8C2.7 10.9 5.1 11.7 8.0 11.7C10.9 11.7 13.3 10.9 13.3 9.8" fill="none" stroke="#FFFFFF" stroke-opacity="0.7" stroke-width="0.95"/></svg>"##,
    ),
    // Config, data, docs & assets
    (
        "ove-icons/json.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M5.8 2.2C4.2 2.2 3.8 3.0 3.8 4.2V5.8C3.8 6.9 3.3 7.6 2.2 8.0C3.3 8.4 3.8 9.1 3.8 10.2V11.8C3.8 13.0 4.2 13.8 5.8 13.8" fill="none" stroke="#C99A22" stroke-width="1.4"/><path d="M10.2 2.2C11.8 2.2 12.2 3.0 12.2 4.2V5.8C12.2 6.9 12.7 7.6 13.8 8.0C12.7 8.4 12.2 9.1 12.2 10.2V11.8C12.2 13.0 11.8 13.8 10.2 13.8" fill="none" stroke="#C99A22" stroke-width="1.4"/><circle cx="6.7" cy="8.0" r="0.85" fill="#C99A22"/><circle cx="9.3" cy="8.0" r="0.85" fill="#C99A22"/></svg>"##,
    ),
    (
        "ove-icons/yaml.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M2.6 2.0H10.0L13.4 5.4V14.0H2.6Z" fill="none" stroke="#8C8578" stroke-width="1.2"/><path d="M10.0 2.0V5.4H13.4" fill="none" stroke="#8C8578" stroke-width="1.1"/><path d="M4.8 7.5H7.2M8.6 7.5H11.2M6.0 9.7H8.2M9.6 9.7H11.2M6.0 11.9H9.2" stroke="#CB171E" stroke-width="1.2"/></svg>"##,
    ),
    (
        "ove-icons/toml.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M4.6 2.2H2.4V13.8H4.6M11.4 2.2H13.6V13.8H11.4" fill="none" stroke="#7A7468" stroke-width="1.3"/><path d="M5.37 6.12 L7.33 6.12 L7.33 11.40 L8.67 11.40 L8.67 6.12 L10.63 6.12 L10.63 5.00 L5.37 5.00 Z" fill="#9C4121"/></svg>"##,
    ),
    (
        "ove-icons/xml.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M4.9 4.4L1.7 8.0L4.9 11.6M11.1 4.4L14.3 8.0L11.1 11.6" fill="none" stroke="#E37933" stroke-width="1.35"/><path d="M9.4 3.3L6.6 12.7" stroke="#E37933" stroke-width="1.3"/></svg>"##,
    ),
    (
        "ove-icons/md.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><rect x="1.3" y="3.2" width="13.4" height="9.6" rx="1.8" fill="none" stroke="#4B6E8A" stroke-width="1.25"/><path d="M3.6 10.4V5.6L5.5 7.9L7.4 5.6V10.4M10.9 5.6V10.0M9.3 8.6L10.9 10.2L12.5 8.6" fill="none" stroke="#4B6E8A" stroke-width="1.2"/></svg>"##,
    ),
    (
        "ove-icons/git.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M8.0 1.2L14.8 8.0L8.0 14.8L1.2 8.0Z" fill="#F05032"/><path d="M6.4 5.1V10.9M6.4 6.8L9.8 8.9" fill="none" stroke="#FFFFFF" stroke-width="1.2"/><circle cx="6.4" cy="4.9" r="1.05" fill="#FFFFFF"/><circle cx="6.4" cy="11.1" r="1.05" fill="#FFFFFF"/><circle cx="9.9" cy="9.0" r="1.05" fill="#FFFFFF"/></svg>"##,
    ),
    (
        "ove-icons/env.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><circle cx="5.2" cy="8.0" r="3.1" fill="none" stroke="#C99A22" stroke-width="1.3"/><circle cx="4.6" cy="8.0" r="0.75" fill="#C99A22"/><path d="M8.4 8.0H14.2M11.6 8.0V10.5M13.8 8.0V9.9" fill="none" stroke="#C99A22" stroke-width="1.35"/></svg>"##,
    ),
    (
        "ove-icons/lock.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M5.2 7.0V5.2C5.2 3.6 6.4 2.4 8.0 2.4C9.6 2.4 10.8 3.6 10.8 5.2V7.0" fill="none" stroke="#8C8578" stroke-width="1.3"/><rect x="3.0" y="6.8" width="10.0" height="7.2" rx="1.6" fill="#8C8578"/><circle cx="8.0" cy="10.0" r="1.0" fill="#FFFFFF"/><path d="M8.0 10.6V12.0" stroke="#FFFFFF" stroke-width="1.15"/></svg>"##,
    ),
    (
        "ove-icons/img.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><rect x="1.5" y="2.4" width="13.0" height="11.2" rx="1.8" fill="none" stroke="#9B6BB3" stroke-width="1.25"/><circle cx="5.4" cy="5.8" r="1.15" fill="#9B6BB3"/><path d="M2.2 12.2L6.0 8.4L8.6 10.8L10.8 8.8L13.8 12.0" fill="none" stroke="#9B6BB3" stroke-width="1.2"/></svg>"##,
    ),
    (
        "ove-icons/svg.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><rect x="1.6" y="1.6" width="12.8" height="12.8" rx="2.2" fill="none" stroke="#E89E28" stroke-width="1.2"/><path d="M4.2 11.4C4.2 6.8 6.4 4.8 8.0 4.8C9.6 4.8 11.8 6.8 11.8 11.4" fill="none" stroke="#E89E28" stroke-width="1.25"/><path d="M4.5 4.8H11.5" stroke="#E89E28" stroke-opacity="0.55" stroke-width="0.95"/><circle cx="4.5" cy="4.8" r="1.0" fill="#E89E28"/><circle cx="11.5" cy="4.8" r="1.0" fill="#E89E28"/><rect x="7.0" y="3.8" width="2.0" height="2.0" rx="0.3" fill="#FAF9F5" stroke="#E89E28" stroke-width="1.05"/></svg>"##,
    ),
    (
        "ove-icons/file.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M3.0 1.8H9.8L13.0 5.0V14.2H3.0Z" fill="none" stroke="#8C8578" stroke-width="1.2"/><path d="M9.8 1.8V5.0H13.0" fill="none" stroke="#8C8578" stroke-width="1.1"/><path d="M5.2 7.6H10.8M5.2 9.8H10.8M5.2 12.0H8.4" stroke="#8C8578" stroke-width="1.15"/></svg>"##,
    ),
    (
        "ove-icons/license.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M2.8 1.8H13.2V14.2H2.8Z" fill="none" stroke="#C99A22" stroke-width="1.2"/><circle cx="8.0" cy="6.6" r="2.2" fill="none" stroke="#C99A22" stroke-width="1.2"/><path d="M6.7 8.7L6.1 12.5L8.0 11.3L9.9 12.5L9.3 8.7" fill="none" stroke="#C99A22" stroke-width="1.15"/></svg>"##,
    ),
    // Web & Diff tabs
    (
        "ove-icons/globe.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.0" fill="none" stroke="#5A7A94" stroke-width="1.2"/><ellipse cx="8" cy="8" rx="2.7" ry="6.0" fill="none" stroke="#5A7A94" stroke-width="1.05"/><path d="M2.2 8.0H13.8" stroke="#5A7A94" stroke-width="1.05"/></svg>"##,
    ),
    (
        "ove-icons/diffi.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" stroke-linecap="round" stroke-linejoin="round"><path d="M8.0 2.8V9.2M4.8 6.0H11.2M4.8 12.6H11.2" fill="none" stroke="#B47A22" stroke-width="1.35"/></svg>"##,
    ),
    // Windows 10×10 window controls
    (
        "ove-icons/wc-min.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1"><path d="M0 5.5h10"/></svg>"##,
    ),
    (
        "ove-icons/wc-max.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1"><rect x="0.5" y="0.5" width="9" height="9" rx="1.2"/></svg>"##,
    ),
    (
        "ove-icons/wc-close.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1"><path d="M0.5 0.5l9 9M9.5 0.5l-9 9"/></svg>"##,
    ),
];

icon_assets!(
    OveExtraIcons,
    [
        ArrowLeft,
        ArrowRight,
        Bug,
        Check,
        ChevronDown,
        ChevronRight,
        ChevronUp,
        CircleX,
        Code,
        Columns2,
        Copy,
        Diff,
        Ellipsis,
        ExternalLink,
        FilePlus,
        FileText,
        Folder,
        FolderOpen,
        FolderPlus,
        GitBranch,
        GitPullRequest,
        Globe,
        Info,
        Menu,
        PanelLeft,
        Pencil,
        Play,
        Plus,
        RefreshCw,
        RotateCw,
        Rows2,
        Search,
        Square,
        Terminal,
        TriangleAlert,
        X,
        ZoomIn,
        ZoomOut,
    ]
);

fn custom_svg_bytes(path: &str) -> Option<&'static [u8]> {
    CUSTOM_SVGS
        .iter()
        .find(|(k, _)| *k == path)
        .map(|(_, bytes)| *bytes)
}

/// Asset source combining `ove`'s embedded multi-color SVGs, Lucide UI chrome icons,
/// and GPUI Kit's internal component icons.
pub struct OveAssets;

impl AssetSource for OveAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = custom_svg_bytes(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(data) = OveExtraIcons.load(path)? {
            return Ok(Some(data));
        }
        Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items: Vec<SharedString> = CUSTOM_SVGS
            .iter()
            .filter(|(k, _)| k.starts_with(path))
            .map(|(k, _)| SharedString::from(*k))
            .collect();
        items.extend(OveExtraIcons.list(path)?);
        items.extend(Assets.list(path)?);
        Ok(items)
    }
}

/// Warm-paper editorial color palette for `ove`.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct OvePalette {
    pub bg: Hsla,            // --bg: #FAF9F5
    pub panel: Hsla,         // --panel: #F3F1EA
    pub hover: Hsla,         // --hover: #EAE6DC
    pub sel: Hsla,           // --sel: #E6E1D5
    pub border: Hsla,        // --border: #E4DFD4
    pub border2: Hsla,       // --border2: #D9D3C6
    pub guide: Hsla,         // --guide: #E5E0D5
    pub text: Hsla,          // --text: #2D2A24
    pub wordmark: Hsla,      // #1F1D1A
    pub muted: Hsla,         // --muted: #857F72
    pub dim: Hsla,           // --dim: #ACA698
    pub accent: Hsla,        // --accent: #D97757
    pub accent2: Hsla,       // --accent2: #C2603F
    pub accent_soft: Hsla,   // --accentSoft: rgba(217,119,87,.13)
    pub accent_border: Hsla, // rgba(217,119,87,.38)
    pub accent_ring: Hsla,   // rgba(217,119,87,.55)
    pub green: Hsla,         // --green: #557F3E
    pub amber: Hsla,         // --amber: #B47A22
    pub red: Hsla,           // --red: #B9493A
    pub blue: Hsla,          // --blue: #4A6E8F
    pub violet: Hsla,        // --violet: #8A5D99
    pub untracked: Hsla,     // #4E8A6E
    pub close_red: Hsla,     // #C42B1C
    pub ok_dot: Hsla,        // #7FA36A

    // Diff view tokens
    pub diff_add_bg: Hsla,     // #EAF1E1
    pub diff_add_gutter: Hsla, // #DFEAD3
    pub diff_del_bg: Hsla,     // #F8E6E1
    pub diff_del_gutter: Hsla, // #F2D8D1
    pub diff_hunk_bg: Hsla,    // #F1EEE6

    // Terminal tokens
    pub term_text: Hsla,          // #4A463F
    pub term_cursor_solid: Hsla,  // #2D2A24
    pub term_cursor_hollow: Hsla, // #B8B2A6
}

impl OvePalette {
    pub fn warm_paper() -> Self {
        Self {
            bg: rgb(0xFAF9F5).into(),
            panel: rgb(0xF3F1EA).into(),
            hover: rgb(0xEAE6DC).into(),
            sel: rgb(0xE6E1D5).into(),
            border: rgb(0xE4DFD4).into(),
            border2: rgb(0xD9D3C6).into(),
            guide: rgb(0xE5E0D5).into(),
            text: rgb(0x2D2A24).into(),
            wordmark: rgb(0x1F1D1A).into(),
            muted: rgb(0x615C51).into(),
            dim: rgb(0x706A5E).into(),
            accent: rgb(0xD97757).into(),
            accent2: rgb(0xAF4F30).into(),
            accent_soft: rgba(0xD9775721).into(),
            accent_border: rgba(0xD9775761).into(),
            accent_ring: rgba(0xD977578C).into(),
            green: rgb(0x456F2E).into(),
            amber: rgb(0x8E5B10).into(),
            red: rgb(0xB9493A).into(),
            blue: rgb(0x4A6E8F).into(),
            violet: rgb(0x7B508A).into(),
            untracked: rgb(0x3D755A).into(),
            close_red: rgb(0xC42B1C).into(),
            ok_dot: rgb(0x7FA36A).into(),

            diff_add_bg: rgb(0xEAF1E1).into(),
            diff_add_gutter: rgb(0xDFEAD3).into(),
            diff_del_bg: rgb(0xF8E6E1).into(),
            diff_del_gutter: rgb(0xF2D8D1).into(),
            diff_hunk_bg: rgb(0xF1EEE6).into(),

            term_text: rgb(0x4A463F).into(),
            term_cursor_solid: rgb(0x2D2A24).into(),
            term_cursor_hollow: rgb(0xB8B2A6).into(),
        }
    }
}

/// Registers the embedded unmodified upstream EB Garamond OpenType font (SIL OFL 1.1).
pub fn register_ove_fonts(cx: &mut App) {
    if let Err(err) = cx
        .text_system()
        .add_fonts(vec![Cow::Borrowed(EB_GARAMOND_OTF)])
    {
        log::warn!("failed to register embedded EB Garamond font: {err:#}");
    }
}

/// Renders a crisp monochrome Lucide UI icon.
pub fn ove_icon(name: IconName, size_px: f32, color: Hsla) -> Svg {
    svg()
        .path(name.path())
        .flex_none()
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color)
}

/// Renders a monochrome custom SVG from `OveAssets` (used for exact 10×10 Windows controls).
pub fn ove_custom_svg(asset_path: &'static str, size_px: f32, color: Hsla) -> Svg {
    svg()
        .path(asset_path)
        .flex_none()
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color)
}

/// Logical display size (in GPUI logical pixels) for multi-color file, folder, and tab icons.
pub const COLOR_ICON_SIZE_PX: f32 = 16.0;

pub(crate) fn color_icon_device_px(logical_px: f32, scale_factor: f32) -> i32 {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    (logical_px * scale).round().clamp(1.0, 512.0) as i32
}

fn render_color_svg_bytes(
    svg_renderer: &SvgRenderer,
    bytes: &[u8],
    device_px: i32,
) -> std::result::Result<Arc<RenderImage>, ImageCacheError> {
    let parsed = svg_renderer.parse_svg(bytes)?;
    let target = DevicePixels(device_px.max(1));
    svg_renderer
        .render_parsed(&parsed, SvgSize::ExactSize(size(target, target)))
        .map_err(Into::into)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct DpiColorSvgSource {
    asset_path: &'static str,
    device_px: i32,
}

#[derive(Clone)]
enum DpiColorSvgAsset {}

impl Asset for DpiColorSvgAsset {
    type Source = DpiColorSvgSource;
    type Output = std::result::Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        let svg_renderer = cx.svg_renderer();
        let asset_source = cx.asset_source().clone();
        async move {
            let bytes = custom_svg_bytes(source.asset_path)
                .map(Cow::Borrowed)
                .or_else(|| asset_source.load(source.asset_path).ok().flatten())
                .ok_or_else(|| {
                    ImageCacheError::Asset(
                        format!("Embedded resource not found: {}", source.asset_path).into(),
                    )
                })?;
            render_color_svg_bytes(&svg_renderer, &bytes, source.device_px)
        }
    }
}

/// Renders an embedded multi-color 16×16 SVG file, folder, or tab icon,
/// rasterized directly at the active window's DPI scale factor for crisp 1:1 display.
pub fn ove_color_icon(asset_path: &'static str) -> Img {
    scaled_color_icon(asset_path, 1.0)
}

pub fn scaled_color_icon(asset_path: &'static str, scale: f32) -> Img {
    let logical_px = COLOR_ICON_SIZE_PX * scale;
    img(move |window: &mut Window, cx: &mut App| {
        let device_px = color_icon_device_px(logical_px, window.scale_factor());
        window.use_asset::<AssetLogger<DpiColorSvgAsset>>(
            &DpiColorSvgSource {
                asset_path,
                device_px,
            },
            cx,
        )
    })
    .flex_none()
    .size(px(logical_px))
}

/// Maps a file or folder name to its embedded SVG icon asset path.
pub fn file_icon_asset(name: &str, ext: Option<&str>, is_dir: bool, collapsed: bool) -> &'static str {
    let lower_name = name.to_ascii_lowercase();
    if is_dir {
        return match lower_name.as_str() {
            ".github" => "ove-icons/ghf.svg",
            ".vscode" => "ove-icons/fvsc.svg",
            "src" => {
                if collapsed {
                    "ove-icons/fsrc.svg"
                } else {
                    "ove-icons/fsrc-open.svg"
                }
            }
            _ => {
                if collapsed {
                    "ove-icons/folder.svg"
                } else {
                    "ove-icons/folder-open.svg"
                }
            }
        };
    }

    if matches!(
        lower_name.as_str(),
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitkeep" | ".gitconfig"
    ) {
        return "ove-icons/git.svg";
    }
    if lower_name == ".env" || lower_name.starts_with(".env.") {
        return "ove-icons/env.svg";
    }
    if lower_name == "dockerfile"
        || lower_name.starts_with("dockerfile.")
        || lower_name.ends_with(".dockerfile")
        || lower_name == ".dockerignore"
        || lower_name == "docker-compose.yml"
        || lower_name == "docker-compose.yaml"
        || lower_name == "compose.yml"
        || lower_name == "compose.yaml"
        || (lower_name.starts_with("docker-compose.")
            && (lower_name.ends_with(".yml") || lower_name.ends_with(".yaml")))
    {
        return "ove-icons/docker.svg";
    }
    if lower_name == "license"
        || lower_name.starts_with("license.")
        || lower_name.starts_with("license-")
        || lower_name == "licence"
        || lower_name.starts_with("licence.")
        || lower_name.starts_with("licence-")
        || lower_name == "copying"
        || lower_name.starts_with("copying.")
    {
        return "ove-icons/license.svg";
    }
    if lower_name.ends_with(".lock")
        || matches!(
            lower_name.as_str(),
            "package-lock.json" | "pnpm-lock.yaml" | "npm-shrinkwrap.json"
        )
    {
        return "ove-icons/lock.svg";
    }
    if matches!(lower_name.as_str(), "rakefile" | "gemfile") {
        return "ove-icons/rb.svg";
    }

    let resolved_ext = ext.map(str::to_ascii_lowercase).or_else(|| {
        std::path::Path::new(&lower_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(ToString::to_string)
    });

    match resolved_ext.as_deref() {
        Some("rs") => "ove-icons/rs.svg",
        Some("ts" | "mts" | "cts") => "ove-icons/ts.svg",
        Some("js" | "mjs" | "cjs") => "ove-icons/js.svg",
        Some("tsx") => "ove-icons/tsx.svg",
        Some("jsx") => "ove-icons/jsx.svg",
        Some("py" | "pyi" | "pyw") => "ove-icons/py.svg",
        Some("go") => "ove-icons/go.svg",
        Some("java") => "ove-icons/java.svg",
        Some("kt" | "kts") => "ove-icons/kt.svg",
        Some("c" | "h") => "ove-icons/c.svg",
        Some("cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx") => "ove-icons/cpp.svg",
        Some("cs") => "ove-icons/cs.svg",
        Some("swift") => "ove-icons/swift.svg",
        Some("rb" | "gemspec") => "ove-icons/rb.svg",
        Some("php") => "ove-icons/php.svg",
        Some("lua") => "ove-icons/lua.svg",
        Some("dart") => "ove-icons/dart.svg",
        Some("zig" | "zon") => "ove-icons/zig.svg",
        Some("html" | "htm") => "ove-icons/html.svg",
        Some("css") => "ove-icons/css.svg",
        Some("scss" | "sass") => "ove-icons/scss.svg",
        Some("vue") => "ove-icons/vue.svg",
        Some("svelte") => "ove-icons/svelte.svg",
        Some("sql") => "ove-icons/sql.svg",
        Some("sh" | "bash" | "zsh") => "ove-icons/sh.svg",
        Some("ps1" | "psm1" | "psd1") => "ove-icons/ps1.svg",
        Some("cmd" | "bat") => "ove-icons/cmd.svg",
        Some("json" | "jsonc" | "json5") => "ove-icons/json.svg",
        Some("yml" | "yaml") => "ove-icons/yaml.svg",
        Some("toml") => "ove-icons/toml.svg",
        Some(
            "xml" | "csproj" | "fsproj" | "vbproj" | "props" | "targets" | "plist" | "xsd" | "xsl",
        ) => "ove-icons/xml.svg",
        Some("md" | "markdown" | "mdx") => "ove-icons/md.svg",
        Some("env") => "ove-icons/env.svg",
        Some("svg") => "ove-icons/svg.svg",
        Some("png" | "jpg" | "jpeg" | "ico" | "webp" | "gif" | "bmp" | "avif" | "tif" | "tiff") => {
            "ove-icons/img.svg"
        }
        _ => "ove-icons/file.svg",
    }
}

/// Warm-paper syntax highlight theme for GPUI Kit's `Editor`.
const OVE_HIGHLIGHT_THEME_JSON: &str = r##"{
  "name": "ove Warm Paper",
  "appearance": "light",
  "style": {
    "editor.foreground": "#2D2A24",
    "editor.background": "#FAF9F5",
    "editor.gutter.background": "#FAF9F5",
    "editor.active_line.background": "#F2EFE6",
    "editor.line_number": "#756F62",
    "editor.active_line_number": "#2D2A24",
    "editor.invisible": "#C2BBB0",
    "conflict": "#B9493A",
    "created": "#456F2E",
    "deleted": "#B9493A",
    "hidden": "#706A5E",
    "hint": "#7B508A",
    "modified": "#8E5B10",
    "predictive": "#706A5E",
    "warning": "#8E5B10",
    "syntax": {
      "attribute": { "color": "#7B508A" },
      "boolean": { "color": "#A54E33" },
      "comment": { "color": "#716B5E", "font_style": "italic" },
      "comment.doc": { "color": "#716B5E", "font_style": "italic" },
      "constant": { "color": "#945420" },
      "constructor": { "color": "#825C12" },
      "embedded": { "color": "#2D2A24" },
      "emphasis": { "font_style": "italic" },
      "emphasis.strong": { "font_weight": 700 },
      "enum": { "color": "#825C12" },
      "function": { "color": "#375E7C" },
      "hint": { "color": "#615C51" },
      "keyword": { "color": "#A54E33" },
      "label": { "color": "#7B508A" },
      "link_text": { "color": "#375E7C" },
      "link_uri": { "color": "#3D6182" },
      "number": { "color": "#945420" },
      "operator": { "color": "#615B4E" },
      "predictive": { "color": "#706A5E" },
      "preproc": { "color": "#7B508A" },
      "primary": { "color": "#2D2A24" },
      "property": { "color": "#5C564B" },
      "punctuation": { "color": "#615B4E" },
      "punctuation.bracket": { "color": "#615B4E" },
      "punctuation.delimiter": { "color": "#615B4E" },
      "punctuation.list_marker": { "color": "#A54E33" },
      "punctuation.special": { "color": "#7B508A" },
      "string": { "color": "#456F2E" },
      "string.escape": { "color": "#945420" },
      "string.regex": { "color": "#456F2E" },
      "string.special": { "color": "#456F2E" },
      "string.special.symbol": { "color": "#7B508A" },
      "tag": { "color": "#A54E33" },
      "tag.doctype": { "color": "#615C51" },
      "text.code.span": { "color": "#375E7C" },
      "text.literal": { "color": "#456F2E" },
      "title": { "color": "#1F1D1A", "font_weight": 600 },
      "type": { "color": "#825C12" },
      "variable": { "color": "#2D2A24" }
    }
  }
}"##;

pub fn build_ove_highlight_theme() -> HighlightTheme {
    serde_json::from_str(OVE_HIGHLIGHT_THEME_JSON)
        .expect("OVE_HIGHLIGHT_THEME_JSON must deserialize into HighlightTheme")
}

/// Synchronizes GPUI Kit's global `Theme` and syntax `HighlightTheme` to `ove`'s warm-paper palette.
pub fn apply_ove_theme(cx: &mut App) {
    Theme::change(ThemeMode::Light, None, cx);
    let p = OvePalette::warm_paper();
    let highlight = Arc::new(build_ove_highlight_theme());

    Theme::update(cx, |theme| {
        theme.font_size = px(12.5);
        theme.mono_font_size = px(12.5);
        theme.highlight_theme = highlight;
        #[cfg(target_os = "windows")]
        {
            theme.font_family = "Segoe UI Variable Text".into();
            theme.mono_font_family = "Cascadia Code".into();
        }
        #[cfg(not(target_os = "windows"))]
        {
            theme.mono_font_family = "monospace".into();
        }

        let c = &mut theme.colors;
        c.background = p.bg;
        c.foreground = p.text;
        c.border = p.border;
        c.input = p.border2;
        c.ring = p.accent_ring;
        c.caret = p.accent;
        c.selection = p.accent_soft;
        c.muted = p.panel;
        c.muted_foreground = p.muted;
        c.accent = p.hover;
        c.accent_foreground = p.text;
        c.primary = p.accent;
        c.primary_hover = p.accent2;
        c.primary_active = p.accent2;
        c.primary_foreground = rgb(0xFFFFFF).into();
        c.secondary = p.panel;
        c.secondary_hover = p.hover;
        c.secondary_active = p.sel;
        c.secondary_foreground = p.text;
        c.sidebar = p.panel;
        c.sidebar_foreground = p.text;
        c.sidebar_border = p.border;
        c.sidebar_accent = p.hover;
        c.sidebar_accent_foreground = p.text;
        c.tab_bar = p.panel;
        c.tab = p.panel;
        c.tab_foreground = p.muted;
        c.tab_active = p.bg;
        c.tab_active_foreground = p.text;
        c.title_bar = p.panel;
        c.title_bar_border = p.border;
        c.status_bar = p.panel;
        c.status_bar_border = p.border;
        c.popover = p.bg;
        c.popover_foreground = p.text;
        c.list = p.panel;
        c.list_hover = p.hover;
        c.list_active = p.accent_soft;
        c.list_active_border = p.accent_border;
        c.scrollbar = rgba(0x00000000).into();
        c.scrollbar_thumb = rgba(0xACA69855).into();
        c.scrollbar_thumb_hover = rgba(0x857F7288).into();
        c.danger = p.red;
        c.success = p.green;
        c.warning = p.amber;
        c.info = p.blue;
        c.drag_border = p.accent;
    });
    Theme::sync_base(cx);
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use gpui_kit::{AssetSource, DevicePixels, SvgRenderer, size};

    use super::{
        COLOR_ICON_SIZE_PX, CUSTOM_SVGS, EB_GARAMOND_OTF, OveAssets, build_ove_highlight_theme,
        color_icon_device_px, custom_svg_bytes, file_icon_asset, render_color_svg_bytes,
    };

    #[::core::prelude::v1::test]
    fn parses_ove_highlight_theme_and_embeds_eb_garamond() {
        let theme = build_ove_highlight_theme();
        assert_eq!(theme.name, "ove Warm Paper");
        assert!(theme.style.editor_background.is_some());
        assert!(theme.style.editor_active_line.is_some());
        assert!(theme.style.syntax.keyword.is_some());
        assert_eq!(&EB_GARAMOND_OTF[..4], b"OTTO");
        assert_eq!(EB_GARAMOND_OTF.len(), 316_832);
        assert_eq!(CUSTOM_SVGS.len(), 51);
        assert!(OveAssets.load("ove-icons/fnm.svg").ok().flatten().is_none());

        let mut seen = HashSet::new();
        for &(path, bytes) in CUSTOM_SVGS {
            assert!(seen.insert(path), "duplicate SVG asset key: {path}");
            let svg = std::str::from_utf8(bytes).expect("embedded SVG must be UTF-8");
            assert!(svg.starts_with("<svg "), "{path} must start with <svg");
            assert!(
                svg.contains("xmlns=\"http://www.w3.org/2000/svg\""),
                "{path} must declare SVG xmlns for standalone rasterization"
            );
            assert!(svg.contains("viewBox=\""), "{path} must declare viewBox");
            assert!(svg.ends_with("</svg>"), "{path} must end with </svg>");
            assert!(
                OveAssets.load(path).unwrap().is_some(),
                "OveAssets must load {path}"
            );
        }
    }

    #[::core::prelude::v1::test]
    fn maps_file_and_folder_icons_to_embedded_svg_assets() {
        let cases: &[(&str, Option<&str>, bool, bool, &str)] = &[
            // Folders
            ("assets", None, true, true, "ove-icons/folder.svg"),
            ("ove", None, true, false, "ove-icons/folder-open.svg"),
            ("src", None, true, true, "ove-icons/fsrc.svg"),
            ("src", None, true, false, "ove-icons/fsrc-open.svg"),
            (".github", None, true, true, "ove-icons/ghf.svg"),
            (".vscode", None, true, false, "ove-icons/fvsc.svg"),
            ("node_modules", None, true, true, "ove-icons/folder.svg"),
            // Languages & frameworks
            ("main.rs", Some("rs"), false, false, "ove-icons/rs.svg"),
            ("index.ts", Some("ts"), false, false, "ove-icons/ts.svg"),
            ("mod.mts", Some("mts"), false, false, "ove-icons/ts.svg"),
            ("vite.config.js", Some("js"), false, false, "ove-icons/js.svg"),
            ("App.tsx", Some("tsx"), false, false, "ove-icons/tsx.svg"),
            ("Button.jsx", Some("jsx"), false, false, "ove-icons/jsx.svg"),
            ("build.py", Some("py"), false, false, "ove-icons/py.svg"),
            ("main.go", Some("go"), false, false, "ove-icons/go.svg"),
            ("App.java", Some("java"), false, false, "ove-icons/java.svg"),
            ("Main.kt", Some("kt"), false, false, "ove-icons/kt.svg"),
            ("ffi.c", Some("c"), false, false, "ove-icons/c.svg"),
            ("header.h", Some("h"), false, false, "ove-icons/c.svg"),
            ("pty.cpp", Some("cpp"), false, false, "ove-icons/cpp.svg"),
            ("Program.cs", Some("cs"), false, false, "ove-icons/cs.svg"),
            ("App.swift", Some("swift"), false, false, "ove-icons/swift.svg"),
            ("Rakefile.rb", Some("rb"), false, false, "ove-icons/rb.svg"),
            ("Gemfile", None, false, false, "ove-icons/rb.svg"),
            ("index.php", Some("php"), false, false, "ove-icons/php.svg"),
            ("init.lua", Some("lua"), false, false, "ove-icons/lua.svg"),
            ("main.dart", Some("dart"), false, false, "ove-icons/dart.svg"),
            ("build.zig", Some("zig"), false, false, "ove-icons/zig.svg"),
            ("index.html", Some("html"), false, false, "ove-icons/html.svg"),
            ("app.css", Some("css"), false, false, "ove-icons/css.svg"),
            ("theme.scss", Some("scss"), false, false, "ove-icons/scss.svg"),
            ("App.vue", Some("vue"), false, false, "ove-icons/vue.svg"),
            ("Nav.svelte", Some("svelte"), false, false, "ove-icons/svelte.svg"),
            ("schema.sql", Some("sql"), false, false, "ove-icons/sql.svg"),
            // Scripts, Docker, config & assets
            ("install.sh", Some("sh"), false, false, "ove-icons/sh.svg"),
            ("setup.ps1", Some("ps1"), false, false, "ove-icons/ps1.svg"),
            ("build.cmd", Some("cmd"), false, false, "ove-icons/cmd.svg"),
            ("Dockerfile", None, false, false, "ove-icons/docker.svg"),
            ("Dockerfile.dev", Some("dev"), false, false, "ove-icons/docker.svg"),
            ("docker-compose.yml", Some("yml"), false, false, "ove-icons/docker.svg"),
            ("package.json", Some("json"), false, false, "ove-icons/json.svg"),
            ("ci.yml", Some("yml"), false, false, "ove-icons/yaml.svg"),
            ("Cargo.toml", Some("toml"), false, false, "ove-icons/toml.svg"),
            ("ove.csproj", Some("csproj"), false, false, "ove-icons/xml.svg"),
            ("README.md", Some("md"), false, false, "ove-icons/md.svg"),
            (".env", None, false, false, "ove-icons/env.svg"),
            (".env.local", Some("local"), false, false, "ove-icons/env.svg"),
            ("Cargo.lock", Some("lock"), false, false, "ove-icons/lock.svg"),
            ("package-lock.json", Some("json"), false, false, "ove-icons/lock.svg"),
            (".gitignore", None, false, false, "ove-icons/git.svg"),
            ("icon.ico", Some("ico"), false, false, "ove-icons/img.svg"),
            ("logo.svg", Some("svg"), false, false, "ove-icons/svg.svg"),
            ("notes.txt", Some("txt"), false, false, "ove-icons/file.svg"),
            ("LICENSE", None, false, false, "ove-icons/license.svg"),
            ("LICENSE-MIT", None, false, false, "ove-icons/license.svg"),
            // Case-insensitive extension fallback when `ext` is omitted
            ("Alpha.RS", None, false, false, "ove-icons/rs.svg"),
        ];

        for &(name, ext, is_dir, collapsed, expected) in cases {
            let actual = file_icon_asset(name, ext, is_dir, collapsed);
            assert_eq!(actual, expected, "wrong icon for {name}");
            assert!(
                CUSTOM_SVGS.iter().any(|(k, _)| *k == actual),
                "missing embedded SVG for {actual}"
            );
        }
    }

    #[::core::prelude::v1::test]
    fn panel_zoom_changes_color_icon_layout_size() {
        use gpui_kit::{Styled, px};

        for (zoom, expected) in [(0.75, 12.0), (1.0, 16.0), (1.5, 24.0), (1.75, 28.0)] {
            let mut icon = super::scaled_color_icon("ove-icons/ts.svg", zoom);
            let size = &icon.style().size;
            assert_eq!(size.width, Some(px(expected).into()));
            assert_eq!(size.height, Some(px(expected).into()));
        }
    }

    #[::core::prelude::v1::test]
    fn color_icon_rasterizes_at_exact_16px_dpi_dimensions() {
        assert_eq!(COLOR_ICON_SIZE_PX, 16.0);

        for (scale, expected) in [
            (1.0_f32, 16),
            (1.25, 20),
            (1.5, 24),
            (1.75, 28),
            (2.0, 32),
            (2.5, 40),
            (3.0, 48),
            (0.0, 16),
            (-1.0, 16),
            (f32::NAN, 16),
            (f32::INFINITY, 16),
        ] {
            assert_eq!(
                color_icon_device_px(COLOR_ICON_SIZE_PX, scale),
                expected,
                "wrong device px for scale {scale}"
            );
        }

        let renderer = SvgRenderer::new(Arc::new(OveAssets));
        for asset_path in ["ove-icons/rs.svg", "ove-icons/docker.svg", "ove-icons/cpp.svg"] {
            let bytes = custom_svg_bytes(asset_path).expect("embedded icon bytes");
            for (scale, expected) in [(1.0_f32, 16), (1.25, 20), (1.5, 24), (2.0, 32)] {
                let device_px = color_icon_device_px(COLOR_ICON_SIZE_PX, scale);
                let image = render_color_svg_bytes(&renderer, bytes, device_px)
                    .expect("embedded SVG must rasterize");
                assert_eq!(
                    image.size(0),
                    size(DevicePixels(expected), DevicePixels(expected)),
                    "wrong raster size for {asset_path} at {scale}x"
                );
                let pixels = image.as_bytes(0).expect("rasterized frame bytes");
                assert!(
                    pixels.chunks_exact(4).any(|bgra| bgra[3] > 0),
                    "rasterized {asset_path} at {scale}x must contain visible pixels"
                );
            }
        }

        for &(asset_path, bytes) in CUSTOM_SVGS {
            let image = render_color_svg_bytes(&renderer, bytes, 24)
                .unwrap_or_else(|err| panic!("failed to rasterize {asset_path}: {err}"));
            assert_eq!(
                image.size(0),
                size(DevicePixels(24), DevicePixels(24)),
                "unexpected 150% DPI raster size for {asset_path}"
            );
        }
    }

    fn relative_luminance(hex: u32) -> f64 {
        let lin = |ch: u32| {
            let c = f64::from(ch & 0xFF) / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(hex >> 16) + 0.7152 * lin(hex >> 8) + 0.0722 * lin(hex)
    }

    fn contrast_ratio(fg: u32, bg: u32) -> f64 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    #[::core::prelude::v1::test]
    fn warm_paper_text_and_comment_tokens_meet_wcag_aa_contrast() {
        const BG: u32 = 0xFAF9F5;
        const PANEL: u32 = 0xF3F1EA;
        // Comment, line number, dim, muted, and semantic accents all meet >= 4.5:1 on bg/panel.
        assert!(contrast_ratio(0x716B5E, BG) >= 4.5);
        assert!(contrast_ratio(0x756F62, BG) >= 4.5);
        assert!(contrast_ratio(0x706A5E, BG) >= 4.5);
        assert!(contrast_ratio(0x706A5E, PANEL) >= 4.5);
        assert!(contrast_ratio(0x615C51, PANEL) >= 4.5);
        assert!(contrast_ratio(0xAF4F30, PANEL) >= 4.5);
        assert!(contrast_ratio(0x456F2E, PANEL) >= 4.5);
        assert!(contrast_ratio(0x8E5B10, PANEL) >= 4.5);
    }
}
