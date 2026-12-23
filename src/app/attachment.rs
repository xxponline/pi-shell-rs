//! 图片附件模型与共享纯逻辑（change `add-image-attachments-and-preview` D1）。
//!
//! 本模块不依赖终端与 gpui：附件数据结构、上限夹取、mime/尺寸/体积文案与
//! 内容指纹——TUI 附件条、GPUI 缩略图/预览与 embed 配置都走同一份实现。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::RangeInclusive;

use crate::app::clipboard::ClipboardImage;
use crate::app::image::image_dimensions;

/// 附件数量默认上限（代码内常量，不写 settings.json）。
pub const DEFAULT_ATTACHMENTS_MAX: usize = 4;

/// 附件数量上限的夹取范围（嵌入方配置一律夹取到此区间）。
pub const ATTACHMENTS_MAX_RANGE: RangeInclusive<usize> = 1..=16;

/// compact 期间本地排队的一条提交（文本 + 随行附件，补发时还原 `images`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QueuedMessage {
    /// 提交文本（已 trim）。
    pub text: String,
    /// 随行附件（顺序 = 提交时附件条顺序）。
    pub images: Vec<Attachment>,
}

impl QueuedMessage {
    /// 构造无附件的排队项（测试与纯文本提交便利）。
    ///
    /// 输入: text — 提交文本；
    /// 输出: 附件为空的排队项
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn text_only(text: impl Into<String>) -> Self {
        Self { text: text.into(), images: Vec::new() }
    }
}

/// 附件条 `✕` 删除钮的命中矩形（渲染期回写，2D 命中判定用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachmentHit {
    /// 起始显示列（含边界）。
    pub x0: u16,
    /// 结束显示列（独占边界）。
    pub x1: u16,
    /// 绝对屏行（0-based，含 header）。
    pub y: u16,
    /// 命中的附件标识（`Attachment::id`）。
    pub id: u64,
}

/// 输入侧的一张图片附件（挂 `App`，不挂编辑器缓冲——GPUI Textarea 是外部控件）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// 全局自增标识（不复用；命中/预览/缓存绑定用，不面向用户）。
    pub id: u64,
    /// mime 类型（`image/png` / `image/jpeg` / `image/webp` / `image/gif`）。
    pub mime: String,
    /// 图片原始字节（提交时一次性 base64，不长期保存编码副本）。
    pub bytes: Vec<u8>,
    /// 从图片头解析出的逻辑宽（解析不出为 None）。
    pub width: Option<u32>,
    /// 从图片头解析出的逻辑高（解析不出为 None）。
    pub height: Option<u32>,
}

/// 把剪贴板图片扩展名映射为 mime 类型。
///
/// 输入: ext — 扩展名（png/jpg/jpeg/webp/gif，其它未知值）；
/// 输出: 对应 mime 字符串；未知扩展名按 `image/png` 兜底
pub(crate) fn mime_from_ext(ext: &str) -> &'static str {
    match ext {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "image/png",
    }
}

/// 把 mime 类型缩写为附件条显示用的扩展名标签。
///
/// 输入: mime — mime 类型文本；
/// 输出: `png`/`jpg`/`webp`/`gif` 简写；未知 mime 取 `/` 后段或 `?`
pub(crate) fn ext_label_from_mime(mime: &str) -> String {
    match mime {
        "image/png" => "png".to_string(),
        "image/jpeg" | "image/jpg" => "jpg".to_string(),
        "image/webp" => "webp".to_string(),
        "image/gif" => "gif".to_string(),
        other => other
            .split_once('/')
            .map(|(_, tail)| tail.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "?".to_string()),
    }
}

/// 附件数量上限夹取（统一入口：默认值/嵌入配置/运行时 setter 都经过它）。
///
/// 输入: n — 期望上限（任意 usize）；
/// 输出: 夹取到 `ATTACHMENTS_MAX_RANGE`（1..=16）后的生效上限
pub fn clamp_attachments_max(n: usize) -> usize {
    n.clamp(*ATTACHMENTS_MAX_RANGE.start(), *ATTACHMENTS_MAX_RANGE.end())
}

/// 人类可读的字节数（附件条摘要显示）。
///
/// 输入: bytes — 字节数；
/// 输出: `<1024` → `NBy`；`<1MB` → `NKB`；其余 → `N.NMB`（一位小数）
pub(crate) fn format_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{}KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// 附件内容指纹（mime + 长度 + 均匀采样片段哈希）。
///
/// 功能: GPUI 缩略图/预览缓存键——不做全量逐字节哈希，均匀抽 64 段×8 字节
///       + 长度参与，耗时 O(1) 且足以区分不同图片；
/// 输入: mime — mime 类型；bytes — 图片原始字节；
/// 输出: 内容指纹（哈希值）
pub(crate) fn content_fingerprint(mime: &str, bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    mime.hash(&mut hasher);
    bytes.len().hash(&mut hasher);
    const SEGMENTS: usize = 64;
    const SEG_LEN: usize = 8;
    let stride = bytes.len() / SEGMENTS;
    if stride == 0 {
        bytes.hash(&mut hasher);
    } else {
        for i in 0..SEGMENTS {
            let start = i * stride;
            let end = (start + SEG_LEN).min(bytes.len());
            bytes[start..end].hash(&mut hasher);
        }
    }
    hasher.finish()
}

impl Attachment {
    /// 由剪贴板图片构造附件（解析 mime 与图片头尺寸）。
    ///
    /// 输入: image — 剪贴板读到的图片（bytes + ext）；id — 分配的全局标识；
    /// 输出: 构造好的附件（宽高解析不出时为 None）
    pub(crate) fn from_clipboard(image: ClipboardImage, id: u64) -> Self {
        let mime = mime_from_ext(image.ext).to_string();
        let dims = image_dimensions(&image.bytes, &mime);
        Self {
            id,
            mime,
            bytes: image.bytes,
            width: dims.map(|(w, _)| w),
            height: dims.map(|(_, h)| h),
        }
    }

    /// 附件条显示用的扩展名标签（pn/gif 等简写）。
    ///
    /// 输入: self；
    /// 输出: `png`/`jpg`/`webp`/`gif` 等短标签
    pub(crate) fn ext_label(&self) -> String {
        ext_label_from_mime(&self.mime)
    }

    /// 附件条显示用的尺寸文案。
    ///
    /// 输入: self；
    /// 输出: Some("800x600")；宽高缺失时 None（渲染端显示 `-`）
    pub(crate) fn dimensions_label(&self) -> Option<String> {
        match (self.width, self.height) {
            (Some(w), Some(h)) => Some(format!("{w}x{h}")),
            _ => None,
        }
    }

    /// 附件条显示用的体积文案。
    ///
    /// 输入: self；
    /// 输出: 人类可读字节数（如 `124KB`）
    pub(crate) fn size_label(&self) -> String {
        format_bytes(self.bytes.len())
    }

    /// 内容指纹（GPUI 缓存键）。
    ///
    /// 输入: self；
    /// 输出: 内容指纹（哈希值）
    #[cfg_attr(not(feature = "gpui-support"), allow(dead_code))]
    pub(crate) fn fingerprint(&self) -> u64 {
        content_fingerprint(&self.mime, &self.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1.1 clamp 边界：0→1、100→16、范围内原样返回。
    #[test]
    fn clamp_attachments_max_boundaries() {
        assert_eq!(clamp_attachments_max(0), 1);
        assert_eq!(clamp_attachments_max(1), 1);
        assert_eq!(clamp_attachments_max(4), 4);
        assert_eq!(clamp_attachments_max(16), 16);
        assert_eq!(clamp_attachments_max(100), 16);
        assert_eq!(DEFAULT_ATTACHMENTS_MAX, 4);
    }

    /// mime/ext 双向映射与未知值兜底。
    #[test]
    fn mime_and_ext_labels() {
        assert_eq!(mime_from_ext("png"), "image/png");
        assert_eq!(mime_from_ext("jpg"), "image/jpeg");
        assert_eq!(mime_from_ext("webp"), "image/webp");
        assert_eq!(mime_from_ext("gif"), "image/gif");
        assert_eq!(ext_label_from_mime("image/png"), "png");
        assert_eq!(ext_label_from_mime("image/jpeg"), "jpg");
        assert_eq!(ext_label_from_mime("image/webp"), "webp");
        assert_eq!(ext_label_from_mime("image/gif"), "gif");
        assert_eq!(ext_label_from_mime("weird"), "?");
    }

    /// 体积文案：B / KB / MB 三档。
    #[test]
    fn format_bytes_tiers() {
        assert_eq!(format_bytes(0), "0B");
        assert_eq!(format_bytes(1023), "1023B");
        assert_eq!(format_bytes(1024), "1KB");
        assert_eq!(format_bytes(126_976), "124KB");
        assert_eq!(format_bytes(1024 * 1024), "1.0MB");
        assert_eq!(format_bytes(1024 * 1024 * 3 / 2), "1.5MB");
    }

    /// 尺寸不可解析 → None；可解析的 PNG 头 → Some(WxH)。
    #[test]
    fn dimensions_label_from_png_header() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&800u32.to_be_bytes());
        png.extend_from_slice(&600u32.to_be_bytes());
        let att = Attachment::from_clipboard(
            ClipboardImage { bytes: png, ext: "png" },
            7,
        );
        assert_eq!(att.mime, "image/png");
        assert_eq!(att.dimensions_label().as_deref(), Some("800x600"));
        assert_eq!(att.ext_label(), "png");

        let bad = Attachment::from_clipboard(
            ClipboardImage { bytes: b"not-an-image".to_vec(), ext: "png" },
            8,
        );
        assert_eq!(bad.dimensions_label(), None);
    }

    /// 内容指纹：同内容同指纹、不同内容不同指纹。
    #[test]
    fn fingerprint_is_content_sensitive() {
        let a = content_fingerprint("image/png", b"hello-world");
        let b = content_fingerprint("image/png", b"hello-world");
        let c = content_fingerprint("image/png", b"hello-world!");
        let d = content_fingerprint("image/jpeg", b"hello-world");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
    }
}
