//! 给模型的图片超过上限时缩小（pi-durable 1.6 的 `images/fit`）。
//!
//! 用 `image`（§13.4，只开 PNG / JPEG / GIF / WebP）：解码、按 EXIF 方向摆正、透明铺到白底、
//! 长边逐级变短、编成 JPEG，直到放得下 [`IMAGE_LIMIT_BYTES`]。重新编码不带 EXIF。动图只取第一帧。
//! 没超限的图一个字节都不动。解码按 `image` 的默认上限（单张至多分配 512 MiB），防解压炸弹。

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use komo_kernel::types::tool::{IMAGE_LIMIT_BYTES, ToolImage};

/// 依次试的长边（像素）。原图更短的那几档跳过。
const EDGES: [u32; 5] = [2048, 1600, 1200, 800, 512];
/// JPEG 质量。
const QUALITY: u8 = 80;

/// 图片默认交给模型的最大宽度（像素）。按看得清界面文字定：2880 宽的 retina 截图（逻辑 1440）缩到
/// 1280 是逻辑像素的 0.89 倍，13px 的界面字约 11.5px，还认得出；模型侧按图片面积计 token，比整张
/// 1568 长边少约一成。要细节用 `crop` 裁一块（裁出来的不再缩，除非更宽），或 `max_width: 0` 看原图。
pub const DEFAULT_IMAGE_WIDTH: u32 = 1280;

/// 从原图裁出的一块（像素，左上角为原点）；超出边界的部分收到图内。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// [`view`] 的结果：交给模型的图，原图尺寸（认得出时），以及裁剪 / 缩小之后的尺寸（动过时）。
#[derive(Debug, Clone, PartialEq)]
pub struct Viewed {
    pub image: ToolImage,
    pub original: Option<(u32, u32)>,
    pub sent: Option<(u32, u32)>,
}

/// 读图交给模型之前：先裁（给了 `crop`），再把宽于 `max_width` 的缩到这个宽（0 = 不缩），重编成
/// PNG（截图里的字比 JPEG 清楚）；最后照样过 [`fit`] 的字节上限。没动的图一个字节都不改；默认缩小
/// 这一步认不出、解不开时不拦这次读取，退回原图交给 [`fit`]。
pub async fn view(image: ToolImage, max_width: u32, crop: Option<Crop>) -> Result<Viewed, String> {
    let original = dimensions(&image);
    let wide = original.is_some_and(|(width, _)| max_width > 0 && width > max_width);
    if crop.is_none() && !wide {
        return Ok(Viewed {
            image: fit(image).await?,
            original,
            sent: None,
        });
    }
    let fallback = image.clone();
    let worked = tokio::task::spawn_blocking(move || reframe(&image, max_width, crop))
        .await
        .map_err(|error| format!("裁剪 / 缩小图片的线程没跑完：{error}"))?;
    match worked {
        Ok((reframed, size)) => Ok(Viewed {
            image: fit(reframed).await?,
            original,
            sent: Some(size),
        }),
        Err(reason) if crop.is_some() => Err(reason),
        Err(reason) => {
            tracing::debug!(%reason, "默认缩小没成，交原图");
            Ok(Viewed {
                image: fit(fallback).await?,
                original,
                sent: None,
            })
        }
    }
}

/// 只读文件头拿尺寸，不解码整张。
fn dimensions(image: &ToolImage) -> Option<(u32, u32)> {
    let mut reader = ImageReader::new(Cursor::new(&image.bytes));
    match ImageFormat::from_mime_type(&image.mime) {
        Some(format) => reader.set_format(format),
        None => reader = reader.with_guessed_format().ok()?,
    }
    reader.into_dimensions().ok()
}

fn reframe(
    image: &ToolImage,
    max_width: u32,
    crop: Option<Crop>,
) -> Result<(ToolImage, (u32, u32)), String> {
    let mut decoded = decode(image)?;
    if let Some(crop) = crop {
        let (width, height) = (decoded.width(), decoded.height());
        if crop.width == 0 || crop.height == 0 || crop.x >= width || crop.y >= height {
            return Err(format!(
                "crop {{x: {}, y: {}, width: {}, height: {}}} 不在图内：原图 {width}×{height}",
                crop.x, crop.y, crop.width, crop.height
            ));
        }
        decoded = decoded.crop_imm(
            crop.x,
            crop.y,
            crop.width.min(width - crop.x),
            crop.height.min(height - crop.y),
        );
    }
    if max_width > 0 && decoded.width() > max_width {
        let height = ((u64::from(decoded.height()) * u64::from(max_width)
            + u64::from(decoded.width()) / 2)
            / u64::from(decoded.width()))
        .max(1) as u32;
        decoded = decoded.resize_exact(max_width, height, FilterType::CatmullRom);
    }
    let size = (decoded.width(), decoded.height());
    let mut bytes = Vec::new();
    let flat = if decoded.color().has_alpha() {
        DynamicImage::ImageRgba8(decoded.to_rgba8())
    } else {
        DynamicImage::ImageRgb8(decoded.to_rgb8())
    };
    flat.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .map_err(|error| format!("编不成 PNG：{error}"))?;
    Ok((
        ToolImage {
            mime: "image/png".into(),
            bytes,
        },
        size,
    ))
}

/// 放得下就原样交回；放不下就缩，缩不下来是 `Err(原因)`。解码与编码是 CPU 活，放在阻塞线程上。
pub async fn fit(image: ToolImage) -> Result<ToolImage, String> {
    if image.bytes.len() <= IMAGE_LIMIT_BYTES {
        return Ok(image);
    }
    tokio::task::spawn_blocking(move || shrink(&image))
        .await
        .map_err(|error| format!("缩图的线程没跑完：{error}"))?
}

fn shrink(image: &ToolImage) -> Result<ToolImage, String> {
    let decoded = decode(image)?;
    let flat = on_white(&decoded);
    let longest = flat.width().max(flat.height());
    let mut last = String::new();
    // 原图本来就不大（只是编码得胖）：先按原尺寸重编一次。
    let edges = std::iter::once(longest).chain(EDGES.into_iter().filter(|edge| *edge < longest));
    for edge in edges {
        let resized = if edge < longest {
            DynamicImage::ImageRgb8(flat.clone())
                .resize(edge, edge, FilterType::Triangle)
                .into_rgb8()
        } else {
            flat.clone()
        };
        let bytes = encode(&resized)?;
        if bytes.len() <= IMAGE_LIMIT_BYTES {
            tracing::debug!(
                from = image.bytes.len(),
                to = bytes.len(),
                edge,
                "图片缩小后交给模型"
            );
            return Ok(ToolImage {
                mime: "image/jpeg".into(),
                bytes,
            });
        }
        last = format!("长边 {edge} 像素仍有 {} 字节", bytes.len());
    }
    Err(format!("没能缩到上限以内：{last}"))
}

/// 解码并按 EXIF 方向摆正。格式按 mime 定（调用方已经按文件头认过），认不了的再猜一次。
fn decode(image: &ToolImage) -> Result<DynamicImage, String> {
    let mut reader = ImageReader::new(Cursor::new(&image.bytes));
    match ImageFormat::from_mime_type(&image.mime) {
        Some(format) => reader.set_format(format),
        None => {
            reader = reader
                .with_guessed_format()
                .map_err(|error| format!("认不出图片格式：{error}"))?;
        }
    }
    let mut decoder = reader
        .into_decoder()
        .map_err(|error| format!("解不开这张 {}：{error}", image.mime))?;
    let orientation = decoder.orientation().ok();
    let mut decoded = DynamicImage::from_decoder(decoder)
        .map_err(|error| format!("解不开这张 {}：{error}", image.mime))?;
    if let Some(orientation) = orientation {
        decoded.apply_orientation(orientation);
    }
    Ok(decoded)
}

/// JPEG 没有透明：按 alpha 铺到白底上。
fn on_white(image: &DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let rgba = image.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let blend =
            |c: u8| ((u16::from(c) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
        image::Rgb([blend(r), blend(g), blend(b)])
    })
}

fn encode(image: &RgbImage) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, QUALITY)
        .encode_image(image)
        .map_err(|error| format!("编不成 JPEG：{error}"))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::types::tool::image_mime;

    /// 一张压不小的 PNG：每个像素都不一样（简单的线性同余噪点，确定性）。
    fn noisy_png(width: u32, height: u32, alpha: bool) -> Vec<u8> {
        let mut state: u32 = 12345;
        let mut next = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as u8
        };
        let image = if alpha {
            DynamicImage::ImageRgba8(image::RgbaImage::from_fn(width, height, |_, _| {
                image::Rgba([next(), next(), next(), next()])
            }))
        } else {
            DynamicImage::ImageRgb8(RgbImage::from_fn(width, height, |_, _| {
                image::Rgb([next(), next(), next()])
            }))
        };
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[tokio::test]
    async fn an_image_within_the_limit_is_left_untouched() {
        let image = ToolImage {
            mime: "image/png".into(),
            bytes: b"\x89PNG\r\n\x1a\nsmall".to_vec(),
        };
        assert_eq!(fit(image.clone()).await.unwrap(), image);
    }

    #[tokio::test]
    async fn bytes_that_are_not_an_image_cannot_be_shrunk() {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.resize(IMAGE_LIMIT_BYTES + 1, 0);
        let image = ToolImage {
            mime: "image/png".into(),
            bytes,
        };
        assert!(fit(image).await.is_err());
    }

    #[tokio::test]
    async fn an_oversized_image_is_shrunk_to_a_jpeg_within_the_limit() {
        let bytes = noisy_png(1400, 1400, false);
        assert!(bytes.len() > IMAGE_LIMIT_BYTES, "{}", bytes.len());
        let fitted = fit(ToolImage {
            mime: "image/png".into(),
            bytes,
        })
        .await
        .unwrap();
        assert_eq!(fitted.mime, "image/jpeg");
        assert_eq!(image_mime(&fitted.bytes), Some("image/jpeg"));
        assert!(fitted.bytes.len() <= IMAGE_LIMIT_BYTES);
    }

    #[tokio::test]
    async fn a_very_large_image_has_its_long_edge_cut_and_keeps_its_aspect() {
        let bytes = noisy_png(4000, 2000, true);
        let fitted = fit(ToolImage {
            mime: "image/png".into(),
            bytes,
        })
        .await
        .unwrap();
        let decoded = image::load_from_memory(&fitted.bytes).unwrap();
        assert!(decoded.width() <= 2048, "{}", decoded.width());
        assert_eq!(decoded.width(), decoded.height() * 2);
    }

    fn size_of(image: &ToolImage) -> (u32, u32) {
        let decoded = image::load_from_memory(&image.bytes).unwrap();
        (decoded.width(), decoded.height())
    }

    /// 宽于默认宽度的截图缩到 1280 宽、保持比例、编成 PNG；窄的原样不动。
    #[tokio::test]
    async fn a_wide_screenshot_is_narrowed_to_the_default_width_by_default() {
        let wide = ToolImage {
            mime: "image/png".into(),
            bytes: noisy_png(2880, 1800, false),
        };
        let viewed = view(wide, DEFAULT_IMAGE_WIDTH, None).await.unwrap();
        assert_eq!(viewed.original, Some((2880, 1800)));
        assert_eq!(viewed.sent, Some((1280, 800)));
        assert_eq!(size_of(&viewed.image), (1280, 800));
        assert!(viewed.image.bytes.len() <= IMAGE_LIMIT_BYTES);

        let narrow = ToolImage {
            mime: "image/png".into(),
            bytes: noisy_png(800, 600, false),
        };
        let viewed = view(narrow.clone(), DEFAULT_IMAGE_WIDTH, None)
            .await
            .unwrap();
        assert_eq!((viewed.image, viewed.sent), (narrow.clone(), None));

        // max_width 0：原图照旧（只受字节上限约束）。
        let wide = ToolImage {
            mime: "image/png".into(),
            bytes: noisy_png(1500, 200, false),
        };
        let viewed = view(wide.clone(), 0, None).await.unwrap();
        assert_eq!((viewed.image, viewed.sent), (wide, None));
    }

    /// crop 裁出一块（越界部分收进图内），裁出来不宽于上限就不缩；落在图外的 crop 报错并带原图尺寸。
    #[tokio::test]
    async fn a_crop_cuts_a_region_and_an_outside_one_is_refused() {
        let shot = ToolImage {
            mime: "image/png".into(),
            bytes: noisy_png(2000, 1000, true),
        };
        let crop = Crop {
            x: 1500,
            y: 900,
            width: 800,
            height: 300,
        };
        let viewed = view(shot.clone(), DEFAULT_IMAGE_WIDTH, Some(crop))
            .await
            .unwrap();
        assert_eq!(viewed.sent, Some((500, 100)));
        assert_eq!(size_of(&viewed.image), (500, 100));
        assert_eq!(viewed.image.mime, "image/png");

        let outside = Crop {
            x: 2000,
            y: 0,
            width: 10,
            height: 10,
        };
        let error = view(shot, DEFAULT_IMAGE_WIDTH, Some(outside))
            .await
            .unwrap_err();
        assert!(error.contains("原图 2000×1000"), "{error}");
    }

    #[test]
    fn transparency_is_laid_on_white() {
        let clear = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([0, 0, 0, 0]),
        ));
        assert_eq!(on_white(&clear).get_pixel(0, 0).0, [255, 255, 255]);
    }
}
