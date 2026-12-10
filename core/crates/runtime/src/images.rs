//! Working with a document's images: converting between the formats glTF carries (PNG, JPEG, and
//! WebP through `EXT_texture_webp`) and resizing them, larger or smaller.
//!
//! - `image.convert`: `{"image": id, "format": "png" | "jpeg" | "webp", "quality": 1..=100?}`
//!   re-encodes the image in place (JPEG at `quality`, 90 by default; PNG and WebP losslessly).
//!   Textures follow the format: a WebP image is a texture's `EXT_texture_webp` source, a PNG or
//!   JPEG one its core source, so textures that showed the image keep showing it. With
//!   `"images": [id, …]` instead of `image`, or neither (every image), it converts several as one
//!   undo step, passing over images already in the format, images it can't decode (KTX2), and
//!   for JPEG, images with transparency, which JPEG would lose.
//! - `image.resize`: `{"image": id, "width": px, "height": px, "filter": "lanczos" | "linear" |
//!   "nearest"?}` scales the image to that size (Lanczos by default), keeping its format.
//!
//! [`info`] describes an image (or a texture's), for frontends to show its size and format.

use std::sync::Arc;

use mishmesh_document::{Image, Texture, TextureWebp};
use mishmesh_store::{Handle, Read, Transaction};
use serde_json::{Value, json};

use crate::command::{Command, CommandError, CommandInfo, Context, Registry, handle_arg};
use crate::progress::Progress;

pub(crate) fn register(registry: &mut Registry) {
    registry.register(Convert);
    registry.register(Resize);
}

/// The formats images convert to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Webp,
}

impl Format {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "png" | "image/png" => Some(Self::Png),
            "jpeg" | "jpg" | "image/jpeg" => Some(Self::Jpeg),
            "webp" | "image/webp" => Some(Self::Webp),
            _ => None,
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }
}

/// The image's format, from its MIME type or else its bytes.
pub fn format_of(read: &impl Read, image: Handle<Image>) -> Option<Format> {
    let row = read.get_row(image).ok()?;
    row.mime_type
        .as_deref()
        .and_then(Format::parse)
        .or_else(|| match image::guess_format(&row.data).ok()? {
            image::ImageFormat::Png => Some(Format::Png),
            image::ImageFormat::Jpeg => Some(Format::Jpeg),
            image::ImageFormat::WebP => Some(Format::Webp),
            _ => None,
        })
}

/// The image a texture shows, or the image itself.
pub fn image_of(read: &impl Read, table: &str, row: u64) -> Option<Handle<Image>> {
    match table {
        "Image" => {
            let image: Handle<Image> = crate::unpack(row);
            read.contains(image).then_some(image)
        }
        "Texture" => {
            let texture: Handle<Texture> = crate::unpack(row);
            let row = read.get_row(texture).ok()?;
            mishmesh_document::texture_image(read, &row, texture)
        }
        _ => None,
    }
}

/// `{"image": id, "width", "height", "format", "bytes", "name", "uri"}` for an image, or a
/// texture's image; `null` when there's none or it can't be decoded.
pub fn info(read: &impl Read, table: &str, row: u64) -> Value {
    let Some(image) = image_of(read, table, row) else {
        return Value::Null;
    };
    let Ok(data) = read.get(Image::DATA, image) else {
        return Value::Null;
    };
    let Ok((width, height)) = image::ImageReader::new(std::io::Cursor::new(&data[..]))
        .with_guessed_format()
        .map_err(|_| ())
        .and_then(|r| r.into_dimensions().map_err(|_| ()))
    else {
        return Value::Null;
    };
    json!({
        "image": crate::pack(image),
        "width": width,
        "height": height,
        "format": format_of(read, image).map(Format::mime),
        "bytes": data.len(),
        "name": read.get(Image::NAME, image).ok().cloned().flatten(),
        "uri": read.get(Image::URI, image).ok().cloned().flatten(),
    })
}

/// Encodes `pixels` as `format`.
pub fn encode(
    pixels: &image::DynamicImage,
    format: Format,
    quality: u8,
) -> Result<Vec<u8>, CommandError> {
    let failed = |e: image::ImageError| CommandError::InvalidArguments(e.to_string());
    let mut out = Vec::new();
    match format {
        Format::Png => pixels
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .map_err(failed)?,
        Format::Jpeg => {
            // JPEG has no alpha.
            let rgb = pixels.to_rgb8();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100))
                .encode_image(&rgb)
                .map_err(failed)?;
        }
        Format::Webp => {
            let rgba = pixels.to_rgba8();
            image::codecs::webp::WebPEncoder::new_lossless(&mut out)
                .encode(
                    &rgba,
                    rgba.width(),
                    rgba.height(),
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(failed)?;
        }
    }
    Ok(out)
}

/// Whether any pixel is less than opaque.
fn transparent(pixels: &image::DynamicImage) -> bool {
    pixels.color().has_alpha() && pixels.to_rgba8().pixels().any(|p| p.0[3] < 255)
}

fn decode(tx: &Transaction<'_>, image: Handle<Image>) -> Result<image::DynamicImage, CommandError> {
    let data = tx.get(Image::DATA, image)?;
    image::load_from_memory(data)
        .map_err(|e| CommandError::InvalidArguments(format!("the image can't be read: {e}")))
}

fn image_arg(tx: &Transaction<'_>, args: &Value) -> Result<Handle<Image>, CommandError> {
    let image: Handle<Image> = handle_arg(args, "image")?;
    if !tx.contains(image) {
        return Err(CommandError::Stale("that image no longer exists".into()));
    }
    Ok(image)
}

/// Replaces the image's bytes with `data` in `format`, renaming an external file's extension.
fn store(
    tx: &mut Transaction<'_>,
    image: Handle<Image>,
    data: Vec<u8>,
    format: Format,
) -> Result<(), CommandError> {
    tx.set(Image::DATA, image, Arc::new(data))?;
    tx.set(Image::MIME_TYPE, image, Some(format.mime().to_owned()))?;
    if let Some(uri) = tx.get(Image::URI, image)?.clone()
        && !uri.starts_with("data:")
    {
        let stem = match uri.rfind('.') {
            Some(dot) if !uri[dot..].contains('/') => &uri[..dot],
            _ => &uri[..],
        };
        tx.set(
            Image::URI,
            image,
            Some(format!("{stem}.{}", format.extension())),
        )?;
    }
    Ok(())
}

/// Points textures showing `image` at it through the slot its format belongs in: the core source
/// for PNG and JPEG, `EXT_texture_webp` for WebP.
fn retarget_textures(tx: &mut Transaction<'_>, image: Handle<Image>, format: Format) {
    if format == Format::Webp {
        let textures: Vec<Handle<Texture>> = tx
            .rows::<Texture>()
            .filter(|&t| tx.get(Texture::SOURCE, t).ok().copied().flatten() == Some(image))
            .collect();
        for texture in textures {
            let _ = tx.set(Texture::SOURCE, texture, None);
            let existing: Vec<_> = if tx.has_table::<TextureWebp>() {
                tx.rows_by(TextureWebp::TEXTURE, texture).collect()
            } else {
                Vec::new()
            };
            match existing.first() {
                Some(&row) => {
                    let _ = tx.set(TextureWebp::SOURCE, row, Some(image));
                }
                None => {
                    tx.insert_row(TextureWebp {
                        texture: Some(texture),
                        source: Some(image),
                    });
                }
            }
        }
    } else if tx.has_table::<TextureWebp>() {
        let rows: Vec<Handle<TextureWebp>> = tx.rows_by(TextureWebp::SOURCE, image).collect();
        for row in rows {
            if let Ok(Some(texture)) = tx.get(TextureWebp::TEXTURE, row).copied() {
                let _ = tx.set(Texture::SOURCE, texture, Some(image));
            }
            let _ = tx.delete(row);
        }
    }
}

struct Convert;

impl Command for Convert {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "image.convert",
            label: "Convert Image",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let format = args
            .get("format")
            .and_then(Value::as_str)
            .and_then(Format::parse)
            .ok_or_else(|| {
                CommandError::InvalidArguments("`format` must be png, jpeg or webp".into())
            })?;
        let quality = args
            .get("quality")
            .and_then(Value::as_u64)
            .map_or(90, |q| q.clamp(1, 100) as u8);
        if args.get("image").is_some() {
            let image = image_arg(tx, args)?;
            if format_of(tx, image) != Some(format) || format == Format::Jpeg {
                let pixels = decode(tx, image)?;
                let data = encode(&pixels, format, quality)?;
                store(tx, image, data, format)?;
            }
            retarget_textures(tx, image, format);
            return Ok(());
        }
        // Several, or every image.
        let job = ConvertJob::prepare(tx, args)?;
        let encoded = job.encode(&Progress::new()).unwrap_or_default();
        job.finish(tx, encoded)
    }
}

/// Converting several images, or every one (`image.convert` without `image`), in three parts so
/// the slow middle one, encoding, can run on other threads while the document stays usable.
pub struct ConvertJob {
    format: Format,
    quality: u8,
    images: Vec<(Handle<Image>, Arc<Vec<u8>>, Format)>,
}

/// An image's new bytes, or `None` to leave them as they were.
pub type Encoded = Vec<(Handle<Image>, Option<Vec<u8>>)>;

impl ConvertJob {
    /// Reads the images and the arguments. Model thread.
    pub fn prepare(read: &impl Read, args: &Value) -> Result<Self, CommandError> {
        let format = args
            .get("format")
            .and_then(Value::as_str)
            .and_then(Format::parse)
            .ok_or_else(|| {
                CommandError::InvalidArguments("`format` must be png, jpeg or webp".into())
            })?;
        let quality = args
            .get("quality")
            .and_then(Value::as_u64)
            .map_or(90, |q| q.clamp(1, 100) as u8);
        let handles: Vec<Handle<Image>> = match args.get("images").and_then(Value::as_array) {
            Some(ids) => ids
                .iter()
                .map(|id| handle_arg(&json!({ "image": id }), "image"))
                .collect::<Result<_, _>>()?,
            None => read.rows::<Image>().collect(),
        };
        // Images it can't place in a format (KTX2) are passed over.
        let images = handles
            .into_iter()
            .filter(|&image| read.contains(image))
            .filter_map(|image| {
                let had = format_of(read, image)?;
                Some((image, read.get(Image::DATA, image).ok()?.clone(), had))
            })
            .collect();
        Ok(Self {
            format,
            quality,
            images,
        })
    }

    /// How many images it looks at.
    pub fn len(&self) -> usize {
        self.images.len()
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    /// Encodes the images, on as many threads as there are cores. `None` if cancelled. Any
    /// thread.
    pub fn encode(&self, progress: &Progress) -> Option<Encoded> {
        progress.start(self.images.len() as u64);
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(self.images.len().max(1));
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut encoded: Encoded = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads)
                .map(|_| {
                    scope.spawn(|| {
                        let mut done = Vec::new();
                        loop {
                            if progress.cancelled() {
                                break;
                            }
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some((image, data, had)) = self.images.get(i) else {
                                break;
                            };
                            done.push((*image, self.encode_one(data, *had)));
                            progress.advance(1);
                        }
                        done
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|w| w.join().unwrap_or_default())
                .collect()
        });
        if progress.cancelled() {
            return None;
        }
        // In the document's order, whichever thread finished first.
        let order: std::collections::HashMap<Handle<Image>, usize> = self
            .images
            .iter()
            .enumerate()
            .map(|(i, (h, ..))| (*h, i))
            .collect();
        encoded.sort_by_key(|(h, _)| order[h]);
        Some(encoded)
    }

    fn encode_one(&self, data: &[u8], had: Format) -> Option<Vec<u8>> {
        if had == self.format {
            return None;
        }
        let pixels = image::load_from_memory(data).ok()?;
        // JPEG would lose the transparency.
        if self.format == Format::Jpeg && transparent(&pixels) {
            return None;
        }
        encode(&pixels, self.format, self.quality).ok()
    }

    /// Puts the encoded images into the document and points their textures at them. Images
    /// deleted meanwhile are passed over. Model thread.
    pub fn finish(&self, tx: &mut Transaction<'_>, encoded: Encoded) -> Result<(), CommandError> {
        for (image, data) in encoded {
            if !tx.contains(image) {
                continue;
            }
            match data {
                Some(data) => store(tx, image, data, self.format)?,
                None if format_of(tx, image) == Some(self.format) => {}
                None => continue,
            }
            retarget_textures(tx, image, self.format);
        }
        Ok(())
    }
}

struct Resize;

impl Command for Resize {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: "image.resize",
            label: "Resize Image",
            menu: None,
            shortcuts: &[],
        }
    }

    fn run(
        &self,
        tx: &mut Transaction<'_>,
        _context: &Context,
        args: &Value,
    ) -> Result<(), CommandError> {
        let image = image_arg(tx, args)?;
        let side = |name: &str| {
            args.get(name)
                .and_then(Value::as_u64)
                .filter(|v| (1..=16384).contains(v))
                .map(|v| v as u32)
                .ok_or_else(|| {
                    CommandError::InvalidArguments(format!("`{name}` must be 1 to 16384 pixels"))
                })
        };
        let (width, height) = (side("width")?, side("height")?);
        let filter = match args.get("filter").and_then(Value::as_str) {
            None | Some("lanczos") => image::imageops::FilterType::Lanczos3,
            Some("linear") => image::imageops::FilterType::Triangle,
            Some("nearest") => image::imageops::FilterType::Nearest,
            Some(other) => {
                return Err(CommandError::InvalidArguments(format!(
                    "unknown filter `{other}`"
                )));
            }
        };
        let format = format_of(tx, image).unwrap_or(Format::Png);
        let pixels = decode(tx, image)?;
        if pixels.width() == width && pixels.height() == height {
            return Ok(());
        }
        let resized = pixels.resize_exact(width, height, filter);
        // Re-encoding a JPEG loses a little more; at a high quality it's not visible.
        let data = encode(&resized, format, 95)?;
        store(tx, image, data, format)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Document;

    fn add_image(document: &mut Document) -> (Handle<Image>, Handle<Texture>) {
        let pixels = image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(8, 4, |x, y| {
            image::Rgba([(x * 30) as u8, (y * 60) as u8, 128, 255])
        }));
        let png = encode(&pixels, Format::Png, 90).unwrap();
        document.with_transaction("Add", |tx| {
            let image = tx.insert_row(Image {
                name: Some("Checker".into()),
                mime_type: Some("image/png".into()),
                uri: Some("textures/checker.png".into()),
                data: Arc::new(png),
                ..Default::default()
            });
            let texture = tx.insert_row(Texture {
                source: Some(image),
                ..Default::default()
            });
            (image, texture)
        })
    }

    #[test]
    fn converting_to_webp_and_back_keeps_textures_showing_it() {
        let mut document = Document::new();
        let (image, texture) = add_image(&mut document);
        let id = crate::pack(image);
        document
            .run("image.convert", &json!({"image": id, "format": "webp"}))
            .unwrap();
        let read = document.store();
        assert_eq!(format_of(read, image), Some(Format::Webp));
        assert_eq!(
            read.get(Image::URI, image).unwrap().as_deref(),
            Some("textures/checker.webp")
        );
        assert_eq!(*read.get(Texture::SOURCE, texture).unwrap(), None);
        assert_eq!(image_of(read, "Texture", crate::pack(texture)), Some(image));
        document
            .run(
                "image.convert",
                &json!({"image": id, "format": "jpeg", "quality": 80}),
            )
            .unwrap();
        let read = document.store();
        assert_eq!(format_of(read, image), Some(Format::Jpeg));
        assert_eq!(*read.get(Texture::SOURCE, texture).unwrap(), Some(image));
        assert_eq!(read.rows::<TextureWebp>().count(), 0);
        let info = info(read, "Texture", crate::pack(texture));
        assert_eq!(info["width"], 8);
        assert_eq!(info["format"], "image/jpeg");
    }

    #[test]
    fn converting_every_image_passes_over_what_it_cant_or_shouldnt() {
        let mut document = Document::new();
        let (opaque, texture) = add_image(&mut document);
        // A transparent one, and one that isn't an image it can decode.
        let see_through =
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(4, 4, |x, _| {
                image::Rgba([200, 100, 50, (x * 60) as u8])
            }));
        let (transparent, other) = document.with_transaction("Add", |tx| {
            let transparent = tx.insert_row(Image {
                mime_type: Some("image/png".into()),
                data: Arc::new(encode(&see_through, Format::Png, 90).unwrap()),
                ..Default::default()
            });
            let other = tx.insert_row(Image {
                mime_type: Some("image/ktx2".into()),
                data: Arc::new(vec![0xAB; 16]),
                ..Default::default()
            });
            (transparent, other)
        });
        document
            .run("image.convert", &json!({"format": "jpeg"}))
            .unwrap();
        let read = document.store();
        assert_eq!(format_of(read, opaque), Some(Format::Jpeg));
        assert_eq!(format_of(read, transparent), Some(Format::Png));
        assert_eq!(
            *read.get(Image::DATA, other).unwrap(),
            Arc::new(vec![0xAB; 16])
        );
        assert_eq!(document.undo_label(), Some("Convert Image"));

        // WebP takes transparency; a list names which.
        document
            .run(
                "image.convert",
                &json!({"images": [crate::pack(opaque), crate::pack(transparent)], "format": "webp"}),
            )
            .unwrap();
        let read = document.store();
        assert_eq!(format_of(read, opaque), Some(Format::Webp));
        assert_eq!(format_of(read, transparent), Some(Format::Webp));
        assert_eq!(
            image_of(read, "Texture", crate::pack(texture)),
            Some(opaque)
        );
        let back = image::load_from_memory(read.get(Image::DATA, transparent).unwrap()).unwrap();
        assert_eq!(back.to_rgba8(), see_through.to_rgba8());
    }

    #[test]
    fn resizing_goes_both_ways() {
        let mut document = Document::new();
        let (image, _) = add_image(&mut document);
        let id = crate::pack(image);
        document
            .run(
                "image.resize",
                &json!({"image": id, "width": 32, "height": 16}),
            )
            .unwrap();
        assert_eq!(info(document.store(), "Image", id)["width"], 32);
        document
            .run(
                "image.resize",
                &json!({"image": id, "width": 2, "height": 1, "filter": "nearest"}),
            )
            .unwrap();
        let info = info(document.store(), "Image", id);
        assert_eq!(
            (info["width"].as_u64(), info["height"].as_u64()),
            (Some(2), Some(1))
        );
        assert_eq!(info["format"], "image/png");
        assert!(
            document
                .run(
                    "image.resize",
                    &json!({"image": id, "width": 0, "height": 1})
                )
                .is_err()
        );
    }
}
