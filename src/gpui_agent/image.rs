//! 工具结果图片的解码与栅格预算（change `add-image-placeholder-and-gpui-rendering`，D4/D5）。
//!
//! 只在 `gpui-support` 下编译：base64 → 图片字节 → 按 mime 解码（含 EXIF 方向）
//! → 超预算等比缩小 → RGBA→BGRA → `image::Frame` → `gpui_kit::RenderImage`。
//! 转换口径与 gpui 内建 `decode_static_image_from_decoder` 一致（`gpui-pre/src/platform.rs`）。

use std::io::Cursor;
use std::sync::Arc;

use gpui_kit::RenderImage;
use image::{DynamicImage, Frame, ImageDecoder as _};

use crate::app::image::base64_decode;

/// 栅格纹理边长硬上限（px）——与 mermaid 栅格预算同值（design D5）。
pub(crate) const IMAGE_MAX_RASTER_SIDE: f32 = 4096.0;

/// 栅格总像素预算（约 8MB RGBA）——与 mermaid 栅格预算同值（design D5）。
pub(crate) const IMAGE_MAX_RASTER_PIXELS: f32 = 2_000_000.0;

/// 工具卡内图片的显示宽度上限（逻辑 px；design D5：`min(容器宽, 480px)`）。
pub(crate) const TOOL_IMAGE_MAX_WIDTH: f32 = 480.0;

/// 解码失败类别（单图回退占位文本，不影响同卡其余内容；design D7）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fallback {
    /// mime 不在支持范围（png/jpeg/gif/webp）。
    Unsupported,
    /// base64 非法、图片数据畸形或尺寸为 0。
    Invalid,
}

/// 解码产物：可渲染的 gpui 图像（像素尺寸经 `RenderImage::size(0)` 读取，
/// 等比已由预算缩放保真）。
#[derive(Debug)]
pub(crate) struct DecodedImage {
    /// gpui 图像（BGRA 帧；`img()` 元素源）。
    pub render: Arc<RenderImage>,
}

/// mime → `image` 解码格式（仅工具结果常见四类）。
///
/// 输入: mime — 完整 mime 类型文本；
/// 输出: Some(ImageFormat)；未知 mime 返回 None（回退类 `Unsupported`）
fn format_from_mime(mime: &str) -> Option<image::ImageFormat> {
    match mime {
        "image/png" => Some(image::ImageFormat::Png),
        "image/jpeg" | "image/jpg" => Some(image::ImageFormat::Jpeg),
        "image/gif" => Some(image::ImageFormat::Gif),
        "image/webp" => Some(image::ImageFormat::WebP),
        _ => None,
    }
}

/// 计算栅格预算缩放系数：边长 ≤ 4096px 且总像素 ≤ 2M（等比，只缩不放）。
///
/// 输入: w / h — 原始图片像素尺寸；
/// 输出: (0, 1] 区间的等比系数；零尺寸返回 1.0（由解码路径另行判失败）
pub(crate) fn raster_budget_scale(w: u32, h: u32) -> f32 {
    if w == 0 || h == 0 {
        return 1.0;
    }
    let (wf, hf) = (w as f32, h as f32);
    let mut scale = 1.0f32;
    let pixels = wf * hf;
    if pixels > IMAGE_MAX_RASTER_PIXELS {
        scale *= (IMAGE_MAX_RASTER_PIXELS / pixels).sqrt();
    }
    let side = wf.max(hf) * scale;
    if side > IMAGE_MAX_RASTER_SIDE {
        scale *= IMAGE_MAX_RASTER_SIDE / side;
    }
    scale.clamp(0.0001, 1.0)
}

/// 按预算缩放后的纹理尺寸（宽高各至少 1；向下取整以保证不越预算）。
///
/// 输入: w / h — 原始尺寸；
/// 输出: (缩放后宽, 缩放后高)；未超预算时原样返回
pub(crate) fn budgeted_dimensions(w: u32, h: u32) -> (u32, u32) {
    let scale = raster_budget_scale(w, h);
    if scale >= 1.0 {
        return (w, h);
    }
    let nw = ((w as f32) * scale).floor().max(1.0) as u32;
    let nh = ((h as f32) * scale).floor().max(1.0) as u32;
    (nw.min(w.max(1)), nh.min(h.max(1)))
}

/// 解码图片字节为 gpui `RenderImage`（EXIF 方向 → 预算缩放 → BGRA）。
///
/// 功能: 走 `image` 解码器读方向并套用（与 gpui 内建解码同口径），
///       超预算等比缩小，RGBA→BGRA 通道交换，单帧 `Frame` 包成 `RenderImage`；
/// 输入: bytes — 图片原始字节；format — 由 mime 决定的解码格式；
/// 输出: `Ok(DecodedImage)`；非法/畸形数据返回 `Err(Fallback::Invalid)`（不 panic）
pub(crate) fn decode_image_bytes(
    bytes: &[u8],
    format: image::ImageFormat,
) -> Result<DecodedImage, Fallback> {
    let mut decoder = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder()
        .map_err(|_| Fallback::Invalid)?;
    let orientation = decoder.orientation().map_err(|_| Fallback::Invalid)?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(|_| Fallback::Invalid)?;
    img.apply_orientation(orientation);
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err(Fallback::Invalid);
    }
    let (nw, nh) = budgeted_dimensions(w, h);
    if (nw, nh) != (w, h) {
        img = img.resize_exact(nw, nh, image::imageops::FilterType::Triangle);
    }
    let mut data = img.into_rgba8();
    // 与 gpui `decode_static_image_from_decoder` 同序：RGBA → BGRA。
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let render = Arc::new(RenderImage::new(vec![Frame::new(data)]));
    Ok(DecodedImage { render })
}

/// 解码原始字节图片（输入侧附件：已是原始 bytes，不经 base64）。
///
/// 功能: mime → 解码格式 → [`decode_image_bytes`]（EXIF 方向 + 预算缩放 + BGRA）；
/// 输入: bytes — 图片原始字节；mime — mime 类型；
/// 输出: `Ok(DecodedImage)`；未知 mime → `Err(Unsupported)`，空/畸形数据 → `Err(Invalid)`
pub(crate) fn decode_image_raw(bytes: &[u8], mime: &str) -> Result<DecodedImage, Fallback> {
    let format = format_from_mime(mime).ok_or(Fallback::Unsupported)?;
    if bytes.is_empty() {
        return Err(Fallback::Invalid);
    }
    decode_image_bytes(bytes, format)
}

/// 解码工具结果里的图片块（base64 + mime）。
///
/// 输入: data_b64 — `image` 块的 base64 数据；mime — `mimeType` 文本；
/// 输出: `Ok(DecodedImage)`；未知 mime → `Err(Unsupported)`，
///       base64/数据非法 → `Err(Invalid)`
pub(crate) fn decode_tool_image(data_b64: &str, mime: &str) -> Result<DecodedImage, Fallback> {
    let format = format_from_mime(mime).ok_or(Fallback::Unsupported)?;
    let bytes = base64_decode(data_b64).ok_or(Fallback::Invalid)?;
    if bytes.is_empty() {
        return Err(Fallback::Invalid);
    }
    decode_image_bytes(&bytes, format)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用最小 base64 编码器（不引第三方 crate）。
    /// 输入: bytes — 原字节；输出: 标准 base64 文本（带 padding）
    fn b64(bytes: &[u8]) -> String {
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

    /// 把 DynamicImage 编码成 PNG 字节（测试夹具）。
    /// 输入: img — 任意动态图；输出: PNG 字节
    fn png_bytes(img: &DynamicImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).expect("encode png");
        out.into_inner()
    }

    /// 纯色 RGBA 图（测试夹具）。
    /// 输入: w/h — 尺寸；rgba — 像素 [R,G,B,A]；输出: DynamicImage
    fn solid(w: u32, h: u32, rgba: [u8; 4]) -> DynamicImage {
        let buf = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        DynamicImage::ImageRgba8(buf)
    }

    /// task 3.2：PNG 解码成功、尺寸正确、通道转 BGRA（纯色/多色像素验证）。
    #[test]
    fn decode_png_returns_bgra_pixels_and_size() {
        // 2x1：左红右蓝（[255,0,0,255] / [0,0,255,255]）
        let mut buf = image::RgbaImage::new(2, 1);
        buf.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        buf.put_pixel(1, 0, image::Rgba([0, 0, 255, 255]));
        let bytes = png_bytes(&DynamicImage::ImageRgba8(buf));
        let decoded = decode_tool_image(&b64(&bytes), "image/png").expect("应解码成功");
        let sz = decoded.render.size(0);
        assert_eq!((sz.width.0, sz.height.0), (2, 1));
        let raw = decoded.render.as_bytes(0).expect("应有首帧");
        assert_eq!(raw.len(), 8);
        // BGRA：红 → B=0,G=0,R=255；蓝 → B=255,G=0,R=0
        assert_eq!(&raw[0..4], &[0, 0, 255, 255], "红像素 BGRA");
        assert_eq!(&raw[4..8], &[255, 0, 0, 255], "蓝像素 BGRA");
    }

    /// task 3.2：坏数据/坏 base64/未知 mime 回退（不 panic）。
    #[test]
    fn decode_bad_data_falls_back_without_panic() {
        assert_eq!(
            decode_tool_image("!!!!", "image/png").unwrap_err(),
            Fallback::Invalid
        );
        assert_eq!(
            decode_tool_image(&b64(b"not an image"), "image/png").unwrap_err(),
            Fallback::Invalid
        );
        assert_eq!(decode_tool_image("", "image/png").unwrap_err(), Fallback::Invalid);
        assert_eq!(
            decode_tool_image(&b64(b"anything"), "image/svg+xml").unwrap_err(),
            Fallback::Unsupported
        );
    }

    /// task 3.2：预算系数与缩放后尺寸满足边长 ≤4096 且像素 ≤2M、等比（容差）。
    #[test]
    fn raster_budget_scale_enforces_side_and_pixel_limits() {
        assert_eq!(raster_budget_scale(100, 100), 1.0);
        assert_eq!(raster_budget_scale(0, 100), 1.0);

        // 边长超限：8192x100 → 缩到宽 4096 附近
        let s = raster_budget_scale(8192, 100);
        assert!(s < 1.0);
        assert!(8192.0 * s <= 4096.0 + 0.5, "宽应 ≤4096: {}", 8192.0 * s);

        // 像素超限：2000x2000 → 缩到约 2M 像素
        let s2 = raster_budget_scale(2000, 2000);
        let pixels = 2000.0 * s2 * 2000.0 * s2;
        assert!(pixels <= 2_000_000.0 + 1.0, "像素应 ≤2M: {pixels}");
        assert!(pixels > 1_990_000.0, "应贴预算上限（无损缩到恰好）: {pixels}");

        let (nw, nh) = budgeted_dimensions(1800, 1200);
        assert!((nw as f32 * nh as f32) <= 2_000_000.0);
        let ratio_in = 1800.0 / 1200.0;
        let ratio_out = nw as f32 / nh as f32;
        assert!((ratio_in - ratio_out).abs() < 0.01, "宽高比近似保持");
    }

    /// task 3.2：真实超预算图片解码后纹理尺寸落在预算内。
    #[test]
    fn decode_oversized_image_is_downscaled_within_budget() {
        // 1800x1200 = 2.16M 像素 > 2M 预算（纯色 PNG，编码很快）
        let big = solid(1800, 1200, [10, 20, 30, 255]);
        let bytes = png_bytes(&big);
        let decoded = decode_tool_image(&b64(&bytes), "image/png").expect("应解码成功");
        let sz = decoded.render.size(0);
        let (dw, dh) = (sz.width.0 as u32, sz.height.0 as u32);
        assert!(
            u64::from(dw) * u64::from(dh) <= 2_000_000,
            "超预算图应缩小: {dw}x{dh}"
        );
        assert!(dw < 1800 && dh < 1200);
        let raw = decoded.render.as_bytes(0).expect("应有首帧");
        assert_eq!(
            raw.len(),
            dw as usize * dh as usize * 4,
            "字节数应与纹理尺寸一致"
        );

        // 宽超边长上限：4200x10 → 宽 ≤4096
        let wide = solid(4200, 10, [255, 255, 255, 255]);
        let bytes = png_bytes(&wide);
        let decoded = decode_tool_image(&b64(&bytes), "image/png").expect("应解码成功");
        let dw = decoded.render.size(0).width.0;
        assert!(dw <= 4096, "边长应 ≤4096: {dw}");
    }
}
