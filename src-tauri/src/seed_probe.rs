//! 取色能力的只读探针，仅供 `examples/` 与调试使用。
//!
//! # 为什么要有这个出口
//!
//! 取色会对**用户真实的壁纸**解码（实测有 3840×2160 的 JPEG），而单元测试只能用手写的
//! 小规模 PNG。两者的栈占用完全不同 —— 曾经出现"测试全过、真机上主线程爆栈"的情况，
//! 因为测试线程的栈比主线程大。
//! 留一个能直接喂真实文件的入口，才复现得了这类与输入规模相关的问题。

/// 从本地图片提取 M3 种子色（`#rrggbb`）。
pub fn extract_seed_from_file(path: &std::path::Path) -> Result<String, String> {
    crate::m3::extract::extract_seed_from_file(path)
}

/// 只做"解码 + 缩放"，不做取色。
///
/// 用于把问题定位到具体某一步：如果它不崩而 `extract_seed_from_file` 崩，
/// 那问题就在量化/打分，而不在解码或缩放。
pub fn decode_and_resize_only(path: &std::path::Path) -> Result<String, String> {
    crate::m3::extract::decode_and_resize_only(path)
}

/// **在当前线程**直接取色（不切大栈线程）。
///
/// 专门用于测量"需要多大栈"：调用方自己控制线程与 `stack_size`。
/// 生产代码不应走这个入口。
pub fn extract_seed_from_file_inline(path: &std::path::Path) -> Result<String, String> {
    crate::m3::extract::extract_seed_from_file_inline(path)
}