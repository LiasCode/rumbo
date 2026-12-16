//! Prepares the images an extension shows the model, so every model API
//! reads them, at a size a model sees whole.

use std::io::Cursor;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::{ImageFormat, ImageReader};
use rumbo_core::Image;

/// Limits on an image shown to the model. Models see an image as tokens in
/// proportion to its area, and resize anything larger than about this
/// themselves, so a larger one costs the same and only travels further.
const MAX_SIDE: u32 = 1568;
const MAX_PIXELS: f64 = 1_150_000.0;

/// The largest file sent as it is: model APIs take about 5 MB of base64 for
/// each image.
const MAX_BYTES: usize = 3_750_000;

/// Prepares an image for the model: as it is when it is small enough and
/// every model API reads it, and otherwise as a PNG, smaller when it is
/// large. It says what the image is, too, such as `png, 3000×1500, shown at
/// 1568×784`, or why it cannot be shown.
pub(crate) fn prepare(image: Image) -> Result<(Image, String), String> {
    let data = STANDARD
        .decode(&image.data)
        .map_err(|error| format!("its data is not base64: {error}"))?;

    let (format, name) = match image::guess_format(&data) {
        Ok(ImageFormat::Png) => (ImageFormat::Png, "png"),
        Ok(ImageFormat::Jpeg) => (ImageFormat::Jpeg, "jpeg"),
        Ok(ImageFormat::Gif) => (ImageFormat::Gif, "gif"),
        Ok(ImageFormat::WebP) => (ImageFormat::WebP, "webp"),
        _ => return Err("it is not a PNG, JPEG, GIF, or WebP image".to_string()),
    };

    let reader = || ImageReader::with_format(Cursor::new(&data), format);
    let undecoded = |error| format!("it cannot be decoded: {error}");

    let (width, height) = reader().into_dimensions().map_err(undecoded)?;
    let shown = fit(width, height);
    let whole = shown == (width, height);

    let about = if whole {
        format!("{name}, {width}×{height}")
    } else {
        format!("{name}, {width}×{height}, shown at {}×{}", shown.0, shown.1)
    };

    if whole && data.len() <= MAX_BYTES && readable(&data, format) {
        // The type is what the data is, whatever the extension says of it.
        let image = Image {
            media_type: format.to_mime_type().to_string(),
            data: image.data,
        };

        return Ok((image, about));
    }

    let mut pixels = reader().decode().map_err(undecoded)?.into_rgba8();

    // Each pixel is the average of those it covers, which keeps thin lines
    // and small text legible when a screen is made smaller.
    if !whole {
        pixels = image::imageops::thumbnail(&pixels, shown.0, shown.1);
    }

    let mut written = Cursor::new(Vec::new());

    pixels
        .write_to(&mut written, ImageFormat::Png)
        .map_err(|error| format!("it cannot be written as a PNG: {error}"))?;

    let image = Image {
        media_type: ImageFormat::Png.to_mime_type().to_string(),
        data: STANDARD.encode(written.into_inner()),
    };

    Ok((image, about))
}

/// Whether every model API reads an image as it is. Some do not read a PNG
/// of other than 8-bit color, such as a 16-bit gray one, which they take
/// for a blank one.
fn readable(data: &[u8], format: ImageFormat) -> bool {
    // The bit depth and the color type in the header, where 2 is color and
    // 6 is color with transparency.
    format != ImageFormat::Png || matches!(data.get(24..26), Some([8, 2 | 6]))
}

/// The largest size of the same proportions that is within the limits,
/// never larger than the one given.
fn fit(width: u32, height: u32) -> (u32, u32) {
    let (wide, high) = (f64::from(width), f64::from(height));

    let ratio = (f64::from(MAX_SIDE) / wide.max(high))
        .min((MAX_PIXELS / (wide * high)).sqrt())
        .min(1.0);

    let scaled = |side: f64| ((side * ratio) as u32).max(1);

    if ratio < 1.0 {
        (scaled(wide), scaled(high))
    } else {
        (width, height)
    }
}

#[cfg(test)]
mod tests {
    use image::{DynamicImage, GenericImageView};

    use super::*;

    fn encoded(pixels: &DynamicImage, format: ImageFormat) -> Image {
        let mut written = Cursor::new(Vec::new());

        pixels.write_to(&mut written, format).unwrap();

        Image {
            media_type: "image/whatever".to_string(),
            data: STANDARD.encode(written.into_inner()),
        }
    }

    fn decoded(image: &Image) -> DynamicImage {
        image::load_from_memory(&STANDARD.decode(&image.data).unwrap()).unwrap()
    }

    #[test]
    fn a_small_image_is_shown_as_it_is() {
        for (format, name) in [
            (ImageFormat::Png, "png"),
            (ImageFormat::Jpeg, "jpeg"),
            (ImageFormat::WebP, "webp"),
        ] {
            let given = encoded(&DynamicImage::new_rgb8(4, 2), format);
            let (image, about) = prepare(given.clone()).unwrap();

            assert_eq!(about, format!("{name}, 4×2"));
            assert_eq!(image.media_type, format!("image/{name}"));
            assert_eq!(image.data, given.data);
        }
    }

    #[test]
    fn a_large_image_is_made_smaller() {
        let given = encoded(&DynamicImage::new_rgb8(3000, 1500), ImageFormat::Png);
        let (image, about) = prepare(given).unwrap();

        let (width, height) = decoded(&image).dimensions();

        assert_eq!(about, format!("png, 3000×1500, shown at {width}×{height}"));
        assert!(width <= MAX_SIDE && f64::from(width * height) <= MAX_PIXELS);
        assert!(width.abs_diff(height * 2) <= 2);
    }

    #[test]
    fn an_image_not_every_model_reads_is_written_again() {
        let given = encoded(&DynamicImage::new_luma16(4, 2), ImageFormat::Png);
        let (image, about) = prepare(given).unwrap();
        let data = STANDARD.decode(&image.data).unwrap();

        assert_eq!(about, "png, 4×2");
        assert!(readable(&data, ImageFormat::Png));
    }

    #[test]
    fn what_is_no_image_says_why() {
        let given = |data: &str| Image {
            media_type: "image/png".to_string(),
            data: data.to_string(),
        };

        let why = prepare(given(&STANDARD.encode("not one"))).unwrap_err();

        assert_eq!(why, "it is not a PNG, JPEG, GIF, or WebP image");
        assert!(prepare(given("*")).unwrap_err().contains("not base64"));
    }
}
