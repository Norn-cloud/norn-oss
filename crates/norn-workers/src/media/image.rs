use std::io::Cursor;

use image::{
    DynamicImage, GenericImageView, ImageDecoder, ImageFormat as Codec, ImageReader,
    imageops::FilterType,
};
use resvg::{tiny_skia, usvg};

use crate::{Artifact, LossKind, Result, ResultExt as _, WorkerError, invalid, limit_input, loss};

const MAX_PIXELS: u32 = 24_000_000;
const MAX_EDGE: u32 = 8192;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    WebP,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Convert,
    Resize(Size),
    Thumbnail(Size),
    Crop { x: u32, y: u32, size: Size },
}

/// Re-encode PNG, JPEG or WebP pixels with deterministic dimensions and no
/// EXIF, ICC, timestamps, or other source container metadata.
pub fn transform(bytes: &[u8], operation: Operation, format: ImageFormat) -> Result<Artifact> {
    limit_input(bytes)?;
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .or_invalid("image")?;
    if !matches!(
        reader.format(),
        Some(Codec::Png | Codec::Jpeg | Codec::WebP)
    ) {
        return Err(invalid("image", "expected PNG, JPEG, or WebP"));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder().or_invalid("image")?;
    let (width, height) = decoder.dimensions();
    check_size(Size { width, height })?;
    let image = DynamicImage::from_decoder(decoder).or_invalid("image")?;
    let (width, height) = image.dimensions();
    let output = match operation {
        Operation::Convert => image,
        Operation::Resize(size) => {
            check_size(size)?;
            image.resize_exact(size.width, size.height, FilterType::Lanczos3)
        }
        Operation::Thumbnail(size) => {
            check_size(size)?;
            if width <= size.width && height <= size.height {
                image
            } else {
                image.resize(size.width, size.height, FilterType::Lanczos3)
            }
        }
        Operation::Crop { x, y, size } => {
            check_size(size)?;
            if x.saturating_add(size.width) > width || y.saturating_add(size.height) > height {
                return Err(invalid("image crop", "rectangle extends beyond the source"));
            }
            image.crop_imm(x, y, size.width, size.height)
        }
    };
    let mut losses = vec![loss(
        LossKind::Metadata,
        "image",
        "output contains pixels only, including no EXIF orientation or animation metadata",
    )];
    let (codec, output) = match format {
        ImageFormat::Png => (Codec::Png, output),
        ImageFormat::Jpeg => {
            losses.push(loss(
                LossKind::Precision,
                "JPEG",
                "JPEG re-encoding is lossy and does not preserve transparency",
            ));
            (Codec::Jpeg, DynamicImage::ImageRgb8(output.into_rgb8()))
        }
        ImageFormat::WebP => (Codec::WebP, DynamicImage::ImageRgba8(output.into_rgba8())),
    };
    let mut encoded = Cursor::new(Vec::new());
    output
        .write_to(&mut encoded, codec)
        .or_invalid("image encoder")?;
    Ok(Artifact::new(bytes, encoded.into_inner(), losses))
}

/// Rasterize SVG. External image references and host fonts are disabled.
pub fn svg_to_png(bytes: &[u8], font_bytes: &[u8]) -> Result<Artifact> {
    let options = svg_options(&[font_bytes])?;
    let pixmap = rasterize_svg_with(bytes, &options)?;
    let png = pixmap.encode_png().or_invalid("PNG")?;
    let losses = vec![loss(
        LossKind::Layout,
        "SVG",
        "vector and text content rasterized; external resources are omitted",
    )];
    Ok(Artifact::new(bytes, png, losses))
}

pub(crate) fn svg_options(fonts: &[&[u8]]) -> Result<usvg::Options<'static>> {
    let mut options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    for font in fonts.iter().filter(|font| !font.is_empty()) {
        limit_input(font)?;
        let db = options.fontdb_mut();
        let count = db.len();
        db.load_font_data(font.to_vec());
        if db.len() <= count {
            return Err(invalid("SVG font", "invalid or unsupported font data"));
        }
    }
    Ok(options)
}

pub(crate) fn rasterize_svg_with(
    bytes: &[u8],
    options: &usvg::Options<'_>,
) -> Result<tiny_skia::Pixmap> {
    limit_input(bytes)?;
    let tree = usvg::Tree::from_data(bytes, options).or_invalid("SVG")?;
    let size = tree.size().to_int_size();
    check_size(Size {
        width: size.width(),
        height: size.height(),
    })?;
    let mut pixmap = tiny_skia::Pixmap::new(size.width(), size.height())
        .ok_or(WorkerError::Limit("SVG bitmap"))?;
    resvg::render(&tree, tiny_skia::Transform::default(), &mut pixmap.as_mut());
    Ok(pixmap)
}

fn check_size(size: Size) -> Result<()> {
    if size.width == 0
        || size.height == 0
        || size.width > MAX_EDGE
        || size.height > MAX_EDGE
        || size.width.saturating_mul(size.height) > MAX_PIXELS
    {
        return Err(WorkerError::Limit("image dimensions"));
    }
    Ok(())
}
