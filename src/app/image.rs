//! 图片块的共享纯逻辑（change `add-image-placeholder-and-gpui-rendering`，design D1）。
//!
//! 本模块不依赖终端与 gpui：base64 解码、图片头尺寸解析、工具结果 image 块
//! 提取与占位文本生成——TUI 与 GPUI 两条渲染路径共用同一份实现（无 TTY 可单测）。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use serde_json::Value;

/// 尺寸解析只解 base64 前缀的字符数（≈ 48KB 图片字节）：足以覆盖 PNG IHDR、
/// GIF 逻辑屏、WebP 块头与常见 JPEG（SOF 在巨型 EXIF 之后的极少见情形回退无尺寸）。
const DIM_PREFIX_B64_CHARS: usize = 65_536;

/// 把已去空白、已截断的 base64 字符解码为字节（容忍缺失 padding）。
///
/// 输入: clean — 仅含 base64 字母表字符与 `=` 的字节序列；
/// 输出: Some(解码字节)；遇字母表外字符返回 None（`=` 起停止）
fn decode_clean(clean: &[u8]) -> Option<Vec<u8>> {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for &b in clean {
        if b == b'=' {
            break;
        }
        let val = ALPHABET.iter().position(|&a| a == b)? as u32;
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

/// base64 解码（标准字母表、容忍空白与 padding）。
///
/// 输入: input — base64 文本（可含 ASCII 空白与 `=` padding）；
/// 输出: Some(解码出的字节)；遇非法字符返回 None（`=` 之后的内容被忽略）
pub(crate) fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    decode_clean(&clean)
}

/// base64 前缀解码：仅解前 `max_chars` 个非空白 base64 字符（用于头部嗅探）。
///
/// 输入: input — base64 文本；max_chars — 最多取多少个字符（对齐到 4 的倍数）；
/// 输出: Some(前缀字节)；非法字符返回 None
fn base64_prefix_decode(input: &str, max_chars: usize) -> Option<Vec<u8>> {
    let mut clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .take(max_chars)
        .collect();
    if clean.len() == max_chars {
        // 截断在 4 字符边界上（完整倍组），避免半组尾部产生多余字节
        clean.truncate(clean.len() / 4 * 4);
    }
    decode_clean(&clean)
}

/// 工具卡内图片的显示宽度上限（逻辑 px；spec：宽 ≤ min(容器可用宽, 480px)）。
#[cfg_attr(not(feature = "gpui-support"), allow(dead_code))] // 默认构建仅单测用
pub(crate) const TOOL_IMAGE_MAX_WIDTH: f32 = 480.0;

/// 工具卡内图片的显示高度上限（逻辑 px；spec：高 ≤ 100px）。
#[cfg_attr(not(feature = "gpui-support"), allow(dead_code))] // 默认构建仅单测用
pub(crate) const TOOL_IMAGE_MAX_HEIGHT: f32 = 100.0;

/// 计算工具卡内结果图片的显示尺寸（宽/高双上限 + 容器可用宽，只缩不放）。
///
/// 功能: 以 `scale = min(1, min(avail_w, 480)/img_w, 100/img_h)` 等比缩放，
///       小图保持原尺寸不放大；`avail_w` 非正或非有限时按 480px 宽上限处理；
/// 输入: img_w / img_h — 图片（或预算缩放后纹理）像素尺寸；avail_w — 卡片内容
///       可用宽度（逻辑 px，来自视口宽 − 卡片水平留白）；
/// 输出: (显示宽, 显示高)；图片宽高非正/非有限时回退 (1.0, 1.0)（不产生 0/NaN 布局）
#[cfg_attr(not(feature = "gpui-support"), allow(dead_code))] // 默认构建仅单测用
pub(crate) fn tool_image_display_size(img_w: f32, img_h: f32, avail_w: f32) -> (f32, f32) {
    if !(img_w > 0.0 && img_h > 0.0) || !img_w.is_finite() || !img_h.is_finite() {
        return (1.0, 1.0);
    }
    let max_w = if avail_w.is_finite() && avail_w > 0.0 {
        avail_w.min(TOOL_IMAGE_MAX_WIDTH)
    } else {
        TOOL_IMAGE_MAX_WIDTH
    };
    let scale = (max_w / img_w)
        .min(TOOL_IMAGE_MAX_HEIGHT / img_h)
        .min(1.0);
    ((img_w * scale).max(1.0), (img_h * scale).max(1.0))
}

/// 工具结果里一个 `image` 块（借用自结果 JSON，零拷贝）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResultImage<'a> {
    /// mime 类型原文（缺 `mimeType` 时为 `unknown`）。
    pub mime: &'a str,
    /// base64 编码的图片数据原文（借用）。
    pub data: &'a str,
    /// 从图片头解析出的逻辑尺寸（解析不出为 None）。
    pub dims: Option<(u32, u32)>,
    /// 占位文本（`[Image: <mime> <W>x<H>]` / 无尺寸时 `[Image: <mime>]`）。
    pub placeholder: String,
    /// 内容指纹（mime + data 的哈希；GPUI 缓存键用）。
    pub fingerprint: u64,
}

/// 占位文本（对齐 pi `imageFallback`）。
///
/// 输入: mime — mime 类型文本；dims — 可解析出的尺寸；
/// 输出: 有尺寸 → `[Image: <mime> <W>x<H>]`；无尺寸 → `[Image: <mime>]`
pub(crate) fn image_placeholder(mime: &str, dims: Option<(u32, u32)>) -> String {
    match dims {
        Some((w, h)) => format!("[Image: {mime} {w}x{h}]"),
        None => format!("[Image: {mime}]"),
    }
}

/// 图片块内容指纹（mime + 长度 + 均匀采样片段哈希）。
///
/// 功能: 每帧构建卡片模型时都要算指纹（design D2），因此不做全量逐字节
///       哈希——均匀抽 64 段×8 字符（≤512 字符）+ 长度参与，对大 base64
///       只花 O(1) 时间，同时足以区分 different 图片（同长度同格式的 PNG
///       也因中段像素区不同而不同）；
/// 输入: mime — mime 类型；data — base64 数据文本；
/// 输出: 内容指纹（哈希值）
pub(crate) fn image_fingerprint(mime: &str, data: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    mime.hash(&mut hasher);
    data.len().hash(&mut hasher);
    // 按字节边界均分取 64 段，每段至多 8 字节（不要求 UTF-8 对齐，
    // base64 为纯 ASCII；用 as_bytes 避免切片 panic）。
    let bytes = data.as_bytes();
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

/// 从结果 JSON 的 `content[]` 提取全部 `type == "image"` 块。
///
/// 功能: 按出现顺序取 `mimeType` / `data`，用前缀解码 + 头解析得出尺寸，
///       并生成占位文本与内容指纹；非数组/缺字段防御式跳过，绝不 panic；
/// 输入: result — 工具结果 JSON（`effective_result` 的产物：终态或 partial）；
/// 输出: 按序的图片块描述（无 `image` 块为空 Vec）
pub(crate) fn result_images(result: &Value) -> Vec<ResultImage<'_>> {
    let Some(items) = result.get("content").and_then(|c| c.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        if item.get("type").and_then(|t| t.as_str()) != Some("image") {
            continue;
        }
        let mime = item.get("mimeType").and_then(|m| m.as_str()).unwrap_or("unknown");
        let data = item.get("data").and_then(|d| d.as_str()).unwrap_or("");
        let dims = base64_prefix_decode(data, DIM_PREFIX_B64_CHARS)
            .and_then(|bytes| image_dimensions(&bytes, mime));
        out.push(ResultImage {
            mime,
            data,
            dims,
            placeholder: image_placeholder(mime, dims),
            fingerprint: image_fingerprint(mime, data),
        });
    }
    out
}

/// 轻量扫出结果 JSON 里所有 image 块的指纹（不解 base64、不算尺寸）。
///
/// 输入: result — 工具结果 JSON；
/// 输出: 按序的内容指纹（供 GPUI 缓存 live 集合对账用，成本 O(图片数)）
#[cfg_attr(not(feature = "gpui-support"), allow(dead_code))] // 默认构建仅单测用
pub(crate) fn result_image_fingerprints(result: &Value) -> Vec<u64> {
    let Some(items) = result.get("content").and_then(|c| c.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|item| item.get("type").and_then(|t| t.as_str()) == Some("image"))
        .map(|item| {
            let mime = item.get("mimeType").and_then(|m| m.as_str()).unwrap_or("unknown");
            let data = item.get("data").and_then(|d| d.as_str()).unwrap_or("");
            image_fingerprint(mime, data)
        })
        .collect()
}

/// 从图片头解析逻辑尺寸（像素），不依赖图片解码库。
///
/// 功能: 按 mime 分派到对应魔数/头部解析器（PNG IHDR、JPEG SOF、GIF 逻辑屏、
///       WebP VP8/VP8L/VP8X）；只读头几个字节，不分配整图缓冲；
/// 输入: bytes — 图片原始字节；mime — 完整 mime 类型（`image/png` /
///       `image/jpeg` /
///       `image/jpg` / `image/gif` / `image/webp`）；
/// 输出: Some((宽, 高))（均为非零）；mime 未知、头部截断、魔数不符或
///       尺寸为 0 时返回 None（调用方省略占位里的尺寸段）
pub(crate) fn image_dimensions(bytes: &[u8], mime: &str) -> Option<(u32, u32)> {
    let (w, h) = match mime {
        "image/png" => png_dimensions(bytes)?,
        "image/jpeg" | "image/jpg" => jpeg_dimensions(bytes)?,
        "image/gif" => gif_dimensions(bytes)?,
        "image/webp" => webp_dimensions(bytes)?,
        _ => return None,
    };
    if w == 0 || h == 0 { None } else { Some((w, h)) }
}

/// 读 2 字节小端无符号整数。
///
/// 输入: b — 字节切片（须从目标字段起）；
/// 输出: Some(u16)；越界返回 None
fn le_u16(b: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(0..2)?.try_into().ok()?))
}

/// 读 2 字节大端无符号整数。
///
/// 输入: b — 字节切片（须从目标字段起）；
/// 输出: Some(u16)；越界返回 None
fn be_u16(b: &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(0..2)?.try_into().ok()?))
}

/// 读 4 字节大端无符号整数。
///
/// 输入: b — 字节切片（须从目标字段起）；
/// 输出: Some(u32)；越界返回 None
fn be_u32(b: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(0..4)?.try_into().ok()?))
}

/// PNG：8 字节签名后首个块须为 IHDR（宽高为 BE u32，位于偏移 16/20）。
///
/// 输入: bytes — 图片字节；
/// 输出: Some((宽, 高))；签名/块类型不符或不足 24 字节 → None
fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.get(0..8)? != SIG || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let w = be_u32(bytes.get(16..)?)?;
    let h = be_u32(bytes.get(20..)?)?;
    Some((w, h))
}

/// GIF：签名 GIF87a/GIF89a，宽高为逻辑屏描述符里的 LE u16（偏移 6/8）。
///
/// 输入: bytes — 图片字节；
/// 输出: Some((宽, 高))；签名不符或不足 10 字节 → None
fn gif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let sig = bytes.get(0..6)?;
    if sig != b"GIF87a" && sig != b"GIF89a" {
        return None;
    }
    let w = le_u16(bytes.get(6..)?)? as u32;
    let h = le_u16(bytes.get(8..)?)? as u32;
    Some((w, h))
}

/// JPEG：扫段找 SOF（基线/渐进等帧头），取段内高/宽（BE u16）。
///
/// 功能: 校验 FF D8 起始标记后逐段走长度跳过 DQT/DHT/APP 等，命中
///       SOF0-SOF15（排除 C4 DHT / C8 JPG / CC DAC）后读精度后两位
///       （高在前、宽在后）；遇 SOS/EOI 或截断即停；
/// 输入: bytes — 图片字节；
/// 输出: Some((宽, 高))；非 JPEG、无 SOF 或截断 → None
fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(0..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut i = 2usize;
    while i + 1 < bytes.len() {
        // 跳过填充的 0xFF
        if bytes[i] != 0xFF {
            return None;
        }
        let mut marker = bytes[i + 1];
        i += 2;
        while marker == 0xFF {
            // 连续 FF 属合法填充
            marker = *bytes.get(i)?;
            i += 1;
        }
        match marker {
            // 独立标记（无长度段）：TEM、RST0-RST7、SOI
            0x01 | 0xD0..=0xD8 => continue,
            // EOI / SOS 之后不会再有 SOF（要么已找到，要么没有）
            0xD9 | 0xDA => return None,
            _ => {}
        }
        // 段长度含自身 2 字节
        let seg_len = be_u16(bytes.get(i..)?)? as usize;
        if seg_len < 2 {
            return None;
        }
        let is_sof = matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        let seg_end = i.checked_add(seg_len)?;
        if seg_end > bytes.len() {
            return None;
        }
        if is_sof {
            // 段体：精度(1) + 高(2) + 宽(2)
            let body = bytes.get(i + 2..seg_end)?;
            let h = be_u16(body.get(1..)?)? as u32;
            let w = be_u16(body.get(3..)?)? as u32;
            return Some((w, h));
        }
        i = seg_end;
    }
    None
}

/// WebP：RIFF 容器下按首块类型（VP8 / VP8L / VP8X）取画布尺寸。
///
/// 输入: bytes — 图片字节；
/// 输出: Some((宽, 高))；容器/块头不符、截断或未知块型 → None
fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WEBP" {
        return None;
    }
    match bytes.get(12..16)? {
        // 有损：帧标签(3) + 起始码 9D 01 2A + 宽高各 2 字节（LE，低 14 位）
        b"VP8 " => {
            if bytes.get(23..26)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            let w = (le_u16(bytes.get(26..)?)? & 0x3FFF) as u32;
            let h = (le_u16(bytes.get(28..)?)? & 0x3FFF) as u32;
            Some((w, h))
        }
        // 无损：签名字节 2F + 28 位位打包（宽 14 位、高 14 位，LE）
        b"VP8L" => {
            if *bytes.get(20)? != 0x2F {
                return None;
            }
            let b0 = u32::from(*bytes.get(21)?);
            let b1 = u32::from(*bytes.get(22)?);
            let b2 = u32::from(*bytes.get(23)?);
            let b3 = u32::from(*bytes.get(24)?);
            let w = (b0 | ((b1 & 0x3F) << 8)) + 1;
            let h = ((b1 >> 6) | (b2 << 2) | ((b3 & 0x0F) << 10)) + 1;
            Some((w, h))
        }
        // 扩展：标志(1)+保留(3) 后画布宽高各 24 位（LE，存值-1）
        b"VP8X" => {
            let w = u32::from(*bytes.get(24)?)
                | (u32::from(*bytes.get(25)?) << 8)
                | (u32::from(*bytes.get(26)?) << 16);
            let h = u32::from(*bytes.get(27)?)
                | (u32::from(*bytes.get(28)?) << 8)
                | (u32::from(*bytes.get(29)?) << 16);
            Some((w + 1, h + 1))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 工具结果图片块提取：text+image 混合、多图顺序、无尺寸占位、`unknown`
    /// mime、非数组/无 content 防御、指纹对内容敏感。
    #[test]
    fn result_images_extracts_in_order_with_placeholders() {
        let png_b64 = base64_encode_for_test(&png_header(800, 600));
        let gif_b64 = base64_encode_for_test(&gif_header(320, 240));
        let result = serde_json::json!({
            "content": [
                {"type": "text", "text": "图片已读取"},
                {"type": "image", "mimeType": "image/png", "data": png_b64},
                {"type": "image", "mimeType": "image/gif", "data": gif_b64},
                {"type": "image", "mimeType": "image/png", "data": "!!!not-base64"},
                {"type": "image", "mimeType": "image/svg+xml", "data": "AA=="},
                {"type": "image", "data": "AA=="}
            ]
        });
        let imgs = result_images(&result);
        assert_eq!(imgs.len(), 5, "text 块被跳过，5 个 image 块全取");
        assert_eq!(imgs[0].mime, "image/png");
        assert_eq!(imgs[0].dims, Some((800, 600)));
        assert_eq!(imgs[0].placeholder, "[Image: image/png 800x600]");
        assert_eq!(imgs[1].placeholder, "[Image: image/gif 320x240]");
        assert_eq!(imgs[2].placeholder, "[Image: image/png]", "坏 base64 → 无尺寸");
        assert_eq!(imgs[2].dims, None);
        assert_eq!(imgs[3].placeholder, "[Image: image/svg+xml]", "未知 mime → 无尺寸");
        assert_eq!(imgs[4].mime, "unknown", "缺 mimeType → unknown");
        assert_eq!(imgs[4].placeholder, "[Image: unknown]");
        assert_ne!(imgs[0].fingerprint, imgs[1].fingerprint);
        // 轻量指纹与完整提取的指纹一致（同一算法）
        assert_eq!(
            result_image_fingerprints(&result),
            imgs.iter().map(|i| i.fingerprint).collect::<Vec<_>>()
        );
        // 同长度但内容不同的图指纹不同（采样 + 长度已足够区分）
        let a: String = "A".repeat(4096);
        let mut b: String = "A".repeat(4096);
        b.replace_range(2048..2049, "B");
        assert_ne!(image_fingerprint("image/png", &a), image_fingerprint("image/png", &b));
        assert_eq!(image_fingerprint("image/png", &a), image_fingerprint("image/png", &a));
        // 同内容不同顺序仍按出现序；空/畸形结果不 panic
        assert!(result_images(&serde_json::json!({})).is_empty());
        assert!(result_images(&serde_json::json!({"content": "oops"})).is_empty());
        assert!(result_images(&serde_json::json!(null)).is_empty());
    }

    /// 测试用最小 base64 编码器（不引第三方 crate）。
    /// 输入: bytes — 原字节；输出: 标准 base64 文本（带 padding）
    fn base64_encode_for_test(bytes: &[u8]) -> String {
        const A: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            s.push(A[(b[0] >> 2) as usize] as char);
            s.push(A[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
            s.push(if chunk.len() > 1 {
                A[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char
            } else {
                '='
            });
            s.push(if chunk.len() > 2 {
                A[(b[2] & 0x3f) as usize] as char
            } else {
                '='
            });
        }
        s
    }

    /// base64 解码：padding、换行空白、非法字符三条口径（自 `app/clipboard`
    /// 迁入，行为不变）。
    #[test]
    fn base64_decode_handles_padding_and_whitespace() {
        assert_eq!(base64_decode("UE5HREFUQQ==").unwrap(), b"PNGDATA");
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVs\nbG8=").unwrap(), b"hello");
        assert!(base64_decode("!!!!").is_none(), "非法字符 → None");
    }

    /// 构造最小 PNG 头（签名 + IHDR 长度/类型/宽高 + 占位 CRC）。
    /// 输入: w/h — 尺寸；输出: 24+ 字节的 PNG 头部字节
    fn png_header(w: u32, h: u32) -> Vec<u8> {
        let mut b = vec![0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
        b.extend_from_slice(&13u32.to_be_bytes());
        b.extend_from_slice(b"IHDR");
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&[8, 6, 0, 0, 0]);
        b.extend_from_slice(&[0, 0, 0, 0]); // 占位 CRC
        b
    }

    /// 构造最小 JPEG 头（SOI + APP0 退化段 + SOF0 帧头）。
    /// 输入: w/h — 尺寸；输出: JPEG 字节（无压缩数据）
    fn jpeg_header(w: u16, h: u16) -> Vec<u8> {
        let mut b = vec![0xFF, 0xD8];
        // APP0 段（长度 14 = 自身 2 + 12 字节内容）先出现，验证段跳过
        b.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x0E]);
        b.extend_from_slice(&[0u8; 12]);
        // SOF0：长度 17（自身 2 + 精度 1 + 高 2 + 宽 2 + 1 分量 3 + 3 分量项）
        b.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&[0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
        b
    }

    /// 构造最小 GIF 头（签名 + 逻辑屏宽高 LE）。
    /// 输入: w/h — 尺寸；输出: GIF 头部字节
    fn gif_header(w: u16, h: u16) -> Vec<u8> {
        let mut b = b"GIF89a".to_vec();
        b.extend_from_slice(&w.to_le_bytes());
        b.extend_from_slice(&h.to_le_bytes());
        b
    }

    /// 构造 VP8 / VP8L / VP8X 三种最小 WebP 头。
    /// 输入: 无；输出: (VP8 字节, VP8L 字节, VP8X 字节)
    fn webp_headers() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let mut vp8 = b"RIFF".to_vec();
        vp8.extend_from_slice(&100u32.to_le_bytes());
        vp8.extend_from_slice(b"WEBP");
        vp8.extend_from_slice(b"VP8 ");
        vp8.extend_from_slice(&10u32.to_le_bytes()); // 块长
        vp8.extend_from_slice(&[0, 0, 0, 0x9D, 0x01, 0x2A]);
        vp8.extend_from_slice(&(1024u16 | 0xC000).to_le_bytes()); // 低 14 位 = 1024
        vp8.extend_from_slice(&768u16.to_le_bytes());

        let mut vp8l = b"RIFF".to_vec();
        vp8l.extend_from_slice(&100u32.to_le_bytes());
        vp8l.extend_from_slice(b"WEBP");
        vp8l.extend_from_slice(b"VP8L");
        vp8l.extend_from_slice(&10u32.to_le_bytes());
        vp8l.push(0x2F);
        // 宽 800-1=799（14 位），高 600-1=599（14 位），LE 位打包
        let packed: u32 = (799u32) | (599u32 << 14);
        vp8l.extend_from_slice(&packed.to_le_bytes());

        let mut vp8x = b"RIFF".to_vec();
        vp8x.extend_from_slice(&100u32.to_le_bytes());
        vp8x.extend_from_slice(b"WEBP");
        vp8x.extend_from_slice(b"VP8X");
        vp8x.extend_from_slice(&10u32.to_le_bytes());
        vp8x.extend_from_slice(&[0x10, 0, 0, 0]); // flags + 保留
        let w = 1919u32; // 存值 = 宽-1 → 宽 1920
        let h = 1079u32; // 存值 = 高-1 → 高 1080
        vp8x.extend_from_slice(&w.to_le_bytes()[..3]);
        vp8x.extend_from_slice(&h.to_le_bytes()[..3]);
        (vp8, vp8l, vp8x)
    }

    /// 工具卡图片显示尺寸：宽/高双上限、容器可用宽约束、小图不放大、
    /// 非法尺寸回退 1×1。
    #[test]
    fn tool_image_display_size_applies_width_height_and_container_caps() {
        let (w, h) = tool_image_display_size(1000.0, 500.0, 744.0);
        assert!((w - 200.0).abs() < 0.01 && (h - 100.0).abs() < 0.01, "高上限缩放: {w}x{h}");
        let (w, h) = tool_image_display_size(100.0, 50.0, 744.0);
        assert_eq!((w, h), (100.0, 50.0), "小图不放大");
        let (w, h) = tool_image_display_size(800.0, 1200.0, 744.0);
        assert!((w - 800.0 / 12.0).abs() < 0.01 && (h - 100.0).abs() < 0.01, "高图按 100px 高: {w}x{h}");
        let (w, h) = tool_image_display_size(2000.0, 1000.0, 744.0);
        assert!((w - 200.0).abs() < 0.01 && (h - 100.0).abs() < 0.01, "超宽仍按 480 宽上限: {w}x{h}");
        let (w, h) = tool_image_display_size(4000.0, 1000.0, 200.0);
        assert!((w - 200.0).abs() < 0.01 && (h - 50.0).abs() < 0.01, "窄容器按可用宽: {w}x{h}");
        let (w, h) = tool_image_display_size(8000.0, 1000.0, 200.0);
        assert!((w - 200.0).abs() < 0.01 && (h - 25.0).abs() < 0.01, "可用宽小于 480 时取小: {w}x{h}");
        assert_eq!(tool_image_display_size(0.0, 100.0, 744.0), (1.0, 1.0), "非法尺寸回退");
        assert_eq!(tool_image_display_size(100.0, f32::NAN, 744.0), (1.0, 1.0), "NaN 回退");
    }

    /// 四种格式尺寸解析成功口径（PNG / JPEG / GIF / WebP 三块型）。
    #[test]
    fn dimensions_parse_four_formats() {
        assert_eq!(image_dimensions(&png_header(800, 600), "image/png"), Some((800, 600)));
        assert_eq!(image_dimensions(&jpeg_header(1024, 768), "image/jpeg"), Some((1024, 768)));
        assert_eq!(image_dimensions(&jpeg_header(640, 480), "image/jpg"), Some((640, 480)));
        assert_eq!(image_dimensions(&gif_header(320, 240), "image/gif"), Some((320, 240)));
        let (vp8, vp8l, vp8x) = webp_headers();
        assert_eq!(image_dimensions(&vp8, "image/webp"), Some((1024, 768)));
        assert_eq!(image_dimensions(&vp8l, "image/webp"), Some((800, 600)));
        assert_eq!(image_dimensions(&vp8x, "image/webp"), Some((1920, 1080)));
    }

    /// 截断/坏头/未知 mime/零尺寸统一返回 None（不 panic）。
    #[test]
    fn dimensions_reject_bad_input() {
        assert_eq!(image_dimensions(&[], "image/png"), None);
        assert_eq!(image_dimensions(b"\x89PNG", "image/png"), None);
        let png = png_header(800, 600);
        assert_eq!(image_dimensions(&png[..20], "image/png"), None, "截断");
        assert_eq!(image_dimensions(&png, "image/gif"), None, "魔数不符");
        assert_eq!(image_dimensions(&png, "image/svg+xml"), None, "未知 mime");
        assert_eq!(image_dimensions(&png_header(0, 0), "image/png"), None, "零尺寸");
        assert_eq!(image_dimensions(&gif_header(10, 10)[..8], "image/gif"), None);
        let jpeg = jpeg_header(10, 10);
        assert_eq!(image_dimensions(&jpeg[..8], "image/jpeg"), None);
        let mut bad_webp = webp_headers().0;
        bad_webp[23] = 0; // 起始码损坏
        assert_eq!(image_dimensions(&bad_webp, "image/webp"), None);
        // 全 0xFF 字节不会死循环/panic
        assert_eq!(image_dimensions(&[0xFF; 64], "image/jpeg"), None);
    }
}
