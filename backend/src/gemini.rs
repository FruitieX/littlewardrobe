//! Image requests for Google's Gemini API. Its OpenAI-compatible endpoint
//! serves chat, but for the Gemini image models it has no `/images/edits`,
//! answers 404 to `/images/generations` and can't return their JPEGs through
//! chat. [`request`] and [`response`] translate the Images API requests this
//! app makes to the native `generateContent` call and back.
//!
//! The models have no transparency either, so `background: transparent` asks
//! for a magenta canvas, which is then cut out.

use crate::error::{ApiError, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

const MAGENTA_CANVAS: &str = "Background override: this image is drawn on an opaque canvas and the background is removed afterwards. Wherever these instructions ask for transparency, an empty cell or clear padding, show one perfectly uniform pure magenta (#FF00FF) instead. It fills the whole canvas edge to edge, without tiles, frames, gradients or shadows. Any grid is only a guide for placing subjects: leave uninterrupted magenta between them, with no divider lines or gutters. Draw only opaque subjects, without steam, glow or see-through parts, and never use magenta inside one.";

/// The native API's base when `base_url` is Gemini's compatible endpoint
/// and `path` is an image request.
pub fn native_base<'a>(base_url: &'a str, path: &str) -> Option<&'a str> {
    let base = base_url.trim_end_matches('/').strip_suffix("/openai")?;
    (path.starts_with("images/") && base.ends_with("/v1beta")).then_some(base)
}

/// The `generateContent` path and body for an Images API request.
pub fn request(body: &Value) -> Result<(String, Value)> {
    let model = body["model"].as_str().unwrap_or_default();
    let model = model.strip_prefix("models/").unwrap_or(model);
    if model.is_empty()
        || !model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._".contains(c))
    {
        return Err(ApiError::bad("Choose a valid Gemini image model."));
    }
    let mut prompt = body["prompt"].as_str().unwrap_or_default().to_string();
    if transparent(body) {
        prompt = format!("{prompt}\n{MAGENTA_CANVAS}");
    }
    let mut parts = vec![json!({"text":prompt})];
    let references = body["reference_images"].as_array().into_iter().flatten();
    let edited = body["image"].as_array().into_iter().flatten();
    for url in references.chain(edited.map(|image| &image["image_url"])) {
        let (mime, data) = url
            .as_str()
            .and_then(|url| url.strip_prefix("data:")?.split_once(";base64,"))
            .ok_or_else(|| ApiError::bad("Invalid reference image."))?;
        parts.push(json!({"inlineData":{"mimeType":mime,"data":data}}));
    }
    let mut config = json!({"responseModalities":["IMAGE"]});
    // Edits keep the shape of the original: another one would make the model
    // invent what the photo cut off.
    let ratio = match body["size"].as_str() {
        _ if body["image"].is_array() => None,
        Some("1536x1024") => Some("3:2"),
        Some("1024x1536") => Some("2:3"),
        Some("auto") | None => None,
        Some(_) => Some("1:1"),
    };
    if let Some(ratio) = ratio {
        config["imageConfig"] = json!({"aspectRatio":ratio});
    }
    Ok((
        format!("models/{model}:generateContent"),
        json!({"contents":[{"parts":parts}],"generationConfig":config}),
    ))
}

/// The Images API response for a `generateContent` answer to `body`.
pub async fn response(body: &Value, answer: &Value) -> Result<Value> {
    let encoded = answer["candidates"][0]["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["thought"] != true)
        .filter_map(|part| part["inlineData"]["data"].as_str())
        .next_back()
        .ok_or_else(|| ApiError::bad("The provider returned no image."))?;
    if !transparent(body) {
        return Ok(json!({"data":[{"b64_json":encoded}]}));
    }
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| ApiError::bad("The provider returned invalid image data."))?;
    let png = tokio::task::spawn_blocking(move || cut_out(&bytes))
        .await
        .map_err(ApiError::internal)??;
    Ok(json!({"data":[{"b64_json":STANDARD.encode(png)}]}))
}

fn transparent(body: &Value) -> bool {
    body["background"] == "transparent"
}

/// Turns the magenta canvas behind a picture into transparency. Pixels near
/// the canvas are unmixed from it, which keeps edges smooth without a pink rim.
fn cut_out(bytes: &[u8]) -> Result<Vec<u8>> {
    // How far from the canvas JPEG smears its colour.
    const REACH: usize = 3;
    let invalid = || ApiError::bad("The provider returned invalid image data.");
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| invalid())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    let mut image = reader.decode().map_err(|_| invalid())?.to_rgba8();
    let (width, height) = (image.width() as usize, image.height() as usize);
    let pixels: Vec<[f32; 3]> = image
        .pixels()
        .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
        .collect();
    let magenta = |p: &[f32; 3]| p[0].min(p[2]) - p[1];

    let border: Vec<&[f32; 3]> = (0..width * height)
        .filter(|at| {
            let (x, y) = (at % width, at / width);
            x == 0 || y == 0 || x == width - 1 || y == height - 1
        })
        .map(|at| &pixels[at])
        .filter(|p| magenta(p) > 180.0)
        .collect();
    if border.len() * 10 < (width + height) * 2 * 9 {
        return Err(ApiError::bad(
            "The image model did not draw a plain background. Try again.",
        ));
    }
    let key = [0, 1, 2].map(|c| border.iter().map(|p| p[c]).sum::<f32>() / border.len() as f32);
    let full = magenta(&key);
    // 1 is the canvas, about 0 a neutral colour, below 0 a green one.
    let share: Vec<f32> = pixels.iter().map(|p| magenta(p) / full).collect();
    let canvas = |at: usize| share[at] > 0.7;

    for (at, pixel) in image.pixels_mut().enumerate() {
        if canvas(at) {
            *pixel = image::Rgba([0; 4]);
            continue;
        }
        let (x, y) = (at % width, at / width);
        // Anything pinker than the cap is taken for JPEG noise, not a subject.
        let (mut near, mut subject) = (false, share[at].min(0.5));
        for ny in y.saturating_sub(REACH)..=(y + REACH).min(height - 1) {
            for nx in x.saturating_sub(REACH)..=(x + REACH).min(width - 1) {
                let other = ny * width + nx;
                near |= canvas(other);
                subject = subject.min(share[other]);
            }
        }
        if !near {
            continue;
        }
        let alpha = ((1.0 - share[at]) / (1.0 - subject)).clamp(0.0, 1.0);
        for c in 0..3 {
            let clean = (pixels[at][c] - (1.0 - alpha) * key[c]) / alpha;
            pixel[c] = clean.clamp(0.0, 255.0) as u8;
        }
        pixel[3] = (alpha * 255.0).round() as u8;
    }
    let mut png = std::io::Cursor::new(vec![]);
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(ApiError::internal)?;
    Ok(png.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(canvas: [u8; 3]) -> Vec<u8> {
        let image = image::RgbImage::from_fn(128, 128, |x, y| {
            let inside = (x as i32 - 64).pow(2) + (y as i32 - 64).pow(2) < 40 * 40;
            image::Rgb(if inside { [240, 240, 235] } else { canvas })
        });
        let mut bytes = std::io::Cursor::new(vec![]);
        image
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn only_image_requests_to_gemini_are_translated() {
        let gemini = "https://generativelanguage.googleapis.com/v1beta/openai/";
        assert_eq!(
            native_base(gemini, "images/edits"),
            Some("https://generativelanguage.googleapis.com/v1beta")
        );
        assert_eq!(native_base(gemini, "chat/completions"), None);
        assert_eq!(
            native_base("https://api.openai.com/v1", "images/edits"),
            None
        );
    }

    #[test]
    fn requests_carry_references_edits_and_shape() {
        let (path, body) = request(&json!({"model":"models/gemini-x","prompt":"Draw","size":"1536x1024","background":"transparent","reference_images":["data:image/png;base64,AA=="],"image":[{"image_url":"data:image/jpeg;base64,BB=="}]})).unwrap();
        assert_eq!(path, "models/gemini-x:generateContent");
        let parts = &body["contents"][0]["parts"];
        assert!(parts[0]["text"].as_str().unwrap().contains("#FF00FF"));
        assert_eq!(
            parts[1]["inlineData"],
            json!({"mimeType":"image/png","data":"AA=="})
        );
        assert_eq!(parts[2]["inlineData"]["mimeType"], "image/jpeg");
        assert!(body["generationConfig"]["imageConfig"].is_null());
        let (_, body) =
            request(&json!({"model":"gemini-x","prompt":"Draw","size":"1536x1024"})).unwrap();
        assert_eq!(
            body["generationConfig"]["imageConfig"]["aspectRatio"],
            "3:2"
        );
        assert!(request(&json!({"model":"../files","prompt":"Draw"})).is_err());
    }

    #[tokio::test]
    async fn magenta_becomes_transparent_without_a_pink_rim() {
        let answer = |bytes: &[u8]| json!({"candidates":[{"content":{"parts":[{"thought":true,"inlineData":{"data":"AA=="}},{"inlineData":{"data":STANDARD.encode(bytes)}}]}}]});
        let body = json!({"background":"transparent"});
        let result = response(&body, &answer(&jpeg([255, 0, 255])))
            .await
            .unwrap();
        let png = STANDARD
            .decode(result["data"][0]["b64_json"].as_str().unwrap())
            .unwrap();
        let image = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(image.get_pixel(2, 2)[3], 0);
        assert_eq!(image.get_pixel(64, 64)[3], 255);
        for p in image.pixels().filter(|p| p[3] > 64) {
            assert!(
                p[0].min(p[2]) as i32 - (p[1] as i32) < 60,
                "pink edge: {p:?}"
            );
        }
        assert!(
            response(&body, &answer(&jpeg([250, 250, 250])))
                .await
                .is_err()
        );
        assert!(response(&body, &json!({"candidates":[]})).await.is_err());
    }
}
