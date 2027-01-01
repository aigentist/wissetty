//! Makes large images small enough to send them to a model.

use std::io::Cursor;

use anyhow::Context;
use forge_app::domain::Image;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, Rgb, RgbImage, imageops};
use tokio::sync::Semaphore;

/// Largest width and height in pixels, and largest memory of a decoded image
const MAX_SIDE: u32 = 20_000;
const MAX_MEMORY: u64 = 256 * 1024 * 1024;
const JPEG_QUALITY: u8 = 85;
const MAX_ATTEMPTS: usize = 10;
/// `thumbnail` overflows when one pixel replaces more than 16 million
const MIN_FACTOR: f64 = 0.001;
/// Shrinks a little more than estimated, because a smaller picture needs more
/// bytes for each pixel
const MARGIN: f64 = 0.95;

/// A decoded image can need some hundred MiB, and files are read in parallel
static ONE_AT_A_TIME: Semaphore = Semaphore::const_new(1);

/// Checks whether images of a MIME type can be scaled down.
pub fn can_scale(mime_type: &str) -> bool {
    matches!(mime_type, "image/png" | "image/jpeg" | "image/webp")
}

/// Creates the image to send from the content of a PNG, JPEG or WebP file. A
/// file within the limit is used unchanged, a larger one becomes a JPEG within
/// the limit.
///
/// # Arguments
///
/// * `content` - The content of the file
/// * `mime_type` - The type of an image that is used unchanged
/// * `limit` - Largest size of the image in bytes
///
/// # Errors
///
/// Fails when a larger image cannot be decoded, has extreme dimensions or does
/// not get small enough.
pub async fn fit_image(content: Vec<u8>, mime_type: &str, limit: u64) -> anyhow::Result<Image> {
    let before = content.len() as u64;
    if before <= limit {
        return Ok(Image::new_bytes(content, mime_type));
    }

    let permit = ONE_AT_A_TIME.acquire().await?;
    let scaled = tokio::task::spawn_blocking(move || {
        // Held by the work itself, which goes on when the caller is cancelled
        let _permit = permit;
        scale(&content, limit)
    })
    .await?
    .with_context(|| {
        format!(
            "Image of {before} bytes cannot be reduced to the limit of {limit} bytes. Use a smaller image or increase WISSETTY_MAX_IMAGE_SIZE_BYTES."
        )
    })?;

    let after = scaled.len() as u64;
    Ok(Image::new_bytes(scaled, "image/jpeg").reduced(before, after))
}

fn scale(content: &[u8], limit: u64) -> anyhow::Result<Vec<u8>> {
    let image = flatten(decode(content)?);
    let mut factor = 1.0;
    for _ in 0..MAX_ATTEMPTS {
        let jpeg = if factor < 1.0 {
            let side = |pixels: u32| ((f64::from(pixels) * factor).round() as u32).max(1);
            let (width, height) = (side(image.width()), side(image.height()));
            // `resize` needs up to 16 bytes for each pixel of a large photo
            encode(&imageops::thumbnail(&image, width, height))?
        } else {
            encode(&image)?
        };
        if jpeg.len() as u64 <= limit {
            return Ok(jpeg);
        }
        factor *= (limit as f64 / jpeg.len() as f64).sqrt() * MARGIN;
        if factor < MIN_FACTOR {
            break;
        }
    }
    anyhow::bail!("The limit is too low for this image")
}

/// Decodes the first picture of a file in the orientation of its metadata
fn decode(content: &[u8]) -> anyhow::Result<DynamicImage> {
    check_webp_metadata(content)?;
    let mut reader = ImageReader::new(Cursor::new(content)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder()?;
    // The reader does not count the memory of the decoded image itself
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// Refuses a WebP with metadata longer than the file. The decoder allocates the
/// declared length, up to 4 GiB, before it reads, and a failed allocation ends
/// the process.
fn check_webp_metadata(content: &[u8]) -> anyhow::Result<()> {
    let Some(([b'R', b'I', b'F', b'F', .., b'W', b'E', b'B', b'P'], mut rest)) =
        content.split_first_chunk::<12>()
    else {
        return Ok(());
    };
    while let Some((header, data)) = rest.split_first_chunk::<8>() {
        let [name @ .., a, b, c, d] = header;
        let size = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
        if name == b"EXIF" && size > data.len() {
            anyhow::bail!("The metadata of the image is damaged");
        }
        // Chunks are padded to an even length
        rest = data
            .get(size.saturating_add(size % 2)..)
            .unwrap_or_default();
    }
    Ok(())
}

/// Puts transparent parts on white, because JPEG has no transparency
fn flatten(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let image = image.into_rgba8();
    RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [red, green, blue, alpha] = image.get_pixel(x, y).0;
        let alpha = u16::from(alpha);
        let blend = |value: u8| ((u16::from(value) * alpha + 255 * (255 - alpha)) / 255) as u8;
        Rgb([blend(red), blend(green), blend(blue)])
    })
}

fn encode(image: &RgbImage) -> anyhow::Result<Vec<u8>> {
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY).encode_image(image)?;
    Ok(jpeg)
}

#[cfg(test)]
pub mod tests {
    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;
    use image::metadata::Orientation;
    use image::{ImageEncoder, ImageFormat, Rgba, RgbaImage};
    use pretty_assertions::assert_eq;

    use super::*;

    const LIMIT: u64 = 20_000;

    /// Creates a picture with noise, which no format can compress well
    pub fn noise(width: u32, height: u32) -> DynamicImage {
        let mut state = 1u32;
        RgbImage::from_fn(width, height, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [red, green, blue, _] = state.to_be_bytes();
            Rgb([red, green, blue])
        })
        .into()
    }

    /// Encodes a picture as a file
    pub fn file(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut content = Cursor::new(Vec::new());
        image.write_to(&mut content, format).unwrap();
        content.into_inner()
    }

    fn decoded(image: &Image) -> DynamicImage {
        decode(&BASE64_STANDARD.decode(image.data()).unwrap()).unwrap()
    }

    async fn error(content: Vec<u8>, limit: u64) -> String {
        let error = fit_image(content, "image/png", limit).await.unwrap_err();
        format!("{error:#}")
    }

    #[tokio::test]
    async fn test_large_images_fit_the_limit_with_the_same_ratio() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let fixture = file(&noise(400, 200), format);
            let before = fixture.len() as u64;
            assert!(before > LIMIT);

            let image = fit_image(fixture, format.to_mime_type(), LIMIT)
                .await
                .unwrap();

            let after = BASE64_STANDARD.decode(image.data()).unwrap().len() as u64;
            assert!(after <= LIMIT && after > LIMIT / 4, "{after} bytes");
            let picture = decoded(&image);
            assert!(picture.width().abs_diff(picture.height() * 2) <= 1);
            let actual = (image.mime_type().as_str(), *image.reduction());
            let expected = ("image/jpeg", Some((before, after)));
            assert_eq!(actual, expected);
        }
    }

    #[tokio::test]
    async fn test_resolution_stays_when_another_encoding_is_enough() {
        // Faint noise is large as a PNG and nearly nothing as a JPEG
        let mut picture = noise(400, 200).into_rgb8();
        picture
            .iter_mut()
            .for_each(|value| *value = 128 + *value % 4);
        let fixture = file(&picture.into(), ImageFormat::Png);
        assert!(fixture.len() as u64 > LIMIT);

        let image = fit_image(fixture, "image/png", LIMIT).await.unwrap();

        let picture = decoded(&image);
        let actual = (picture.width(), picture.height());
        let expected = (400, 200);
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_image_within_the_limit_is_unchanged() {
        let fixture = file(&noise(20, 10), ImageFormat::Png);
        let limit = fixture.len() as u64;

        let actual = fit_image(fixture.clone(), "image/png", limit)
            .await
            .unwrap();

        let expected = Image::new_bytes(fixture, "image/png");
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_orientation_of_the_metadata_is_applied() {
        let mut fixture = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut fixture, 100);
        // A little-endian TIFF header with the orientation 6 as the only entry
        let exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        encoder.set_exif_metadata(exif.to_vec()).unwrap();
        let mut picture = noise(400, 200).into_rgb8();
        for (x, _, pixel) in picture.enumerate_pixels_mut() {
            // The left half is dark and has to become the upper half
            pixel.0 = pixel
                .0
                .map(|value| value / 2 + if x < 200 { 0 } else { 128 });
        }
        encoder.encode_image(&picture).unwrap();
        let orientation = ImageReader::new(Cursor::new(&fixture))
            .with_guessed_format()
            .unwrap()
            .into_decoder()
            .unwrap()
            .orientation()
            .unwrap();
        assert_eq!(orientation, Orientation::Rotate90);

        let image = fit_image(fixture, "image/jpeg", LIMIT).await.unwrap();

        let picture = decoded(&image).into_luma8();
        let (width, height) = picture.dimensions();
        assert!(height.abs_diff(width * 2) <= 1);
        let actual =
            [height / 4, height * 3 / 4].map(|y| picture.get_pixel(width / 2, y).0[0] < 128);
        let expected = [true, false];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_transparent_parts_become_white() {
        let fixture =
            RgbaImage::from_fn(3, 1, |x, _| Rgba([200, 100, 0, [0, 51, 255][x as usize]]));

        let actual = flatten(fixture.into()).into_raw();

        let expected = vec![255, 255, 255, 244, 224, 204, 200, 100, 0];
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn test_damaged_image_fails() {
        let mut fixture = file(&noise(400, 200), ImageFormat::Png);
        fixture.truncate(fixture.len() / 2);

        let actual = error(fixture, LIMIT).await;

        assert!(actual.contains("WISSETTY_MAX_IMAGE_SIZE_BYTES"), "{actual}");
    }

    #[tokio::test]
    async fn test_webp_with_metadata_longer_than_the_file_fails() {
        let picture = file(&noise(400, 200), ImageFormat::WebP);
        let mut fixture = b"RIFF\xf0\xff\xff\xffWEBPVP8X\x0a\0\0\0\x08\0\0\0".to_vec();
        fixture.extend_from_slice(&[0x8f, 1, 0, 199, 0, 0]);
        fixture.extend_from_slice(&picture[12..]);
        fixture.extend_from_slice(b"EXIF\0\0\0\xe0");

        let actual = error(fixture, LIMIT).await;

        let expected = "The metadata of the image is damaged";
        assert!(actual.ends_with(expected), "{actual}");
    }

    #[tokio::test]
    async fn test_extreme_dimensions_fail_before_decoding() {
        // Only the header is valid, so decoding would give another error
        for (width, height) in [(30_000u32, 1u32), (19_000, 19_000)] {
            let mut fixture = Vec::new();
            image::codecs::png::PngEncoder::new(&mut fixture)
                .write_image(&[0; 3], 1, 1, image::ExtendedColorType::Rgb8)
                .unwrap();
            fixture[16..20].copy_from_slice(&width.to_be_bytes());
            fixture[20..24].copy_from_slice(&height.to_be_bytes());
            let checksum = crc32(&fixture[12..29]);
            fixture[29..33].copy_from_slice(&checksum.to_be_bytes());

            let actual = error(fixture, 10).await;

            assert!(actual.to_lowercase().contains("limit"), "{actual}");
            assert!(
                actual.contains("exceed") || actual.contains("Insufficient"),
                "{actual}"
            );
        }
    }

    #[tokio::test]
    async fn test_limit_that_cannot_be_reached_fails() {
        let fixture = file(&noise(40, 20), ImageFormat::Png);

        let actual = error(fixture, 10).await;

        let expected = "The limit is too low for this image";
        assert!(actual.ends_with(expected), "{actual}");
    }

    #[test]
    fn test_tiny_limit_fails_for_a_photo() {
        let picture = DynamicImage::new_luma8(4200, 4200);
        let fixture = file(&picture, ImageFormat::Png);

        let actual = scale(&fixture, 1).unwrap_err().to_string();

        let expected = "The limit is too low for this image";
        assert_eq!(actual, expected);
    }

    fn crc32(content: &[u8]) -> u32 {
        !content.iter().fold(u32::MAX, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 * (crc & 1))
            })
        })
    }
}
