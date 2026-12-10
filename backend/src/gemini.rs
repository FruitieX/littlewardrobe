//! Image requests for Google's Gemini API. Its OpenAI-compatible endpoint
//! serves chat, but for the Gemini image models it has no `/images/edits`,
//! answers 404 to `/images/generations` and can't return their JPEGs through
//! chat. [`request`] and [`response`] translate the Images API requests this
//! app makes to the native `generateContent` call and back.

use crate::error::{ApiError, Result};
use serde_json::{Value, json};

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
    let prompt = body["prompt"].as_str().unwrap_or_default();
    let mut parts = vec![json!({"text":prompt})];
    for image in body["image"].as_array().into_iter().flatten() {
        let (mime, data) = image["image_url"]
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

/// The Images API response for a `generateContent` answer.
pub fn response(answer: &Value) -> Result<Value> {
    let encoded = answer["candidates"][0]["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["thought"] != true)
        .filter_map(|part| part["inlineData"]["data"].as_str())
        .next_back()
        .ok_or_else(|| ApiError::bad("The provider returned no image."))?;
    Ok(json!({"data":[{"b64_json":encoded}]}))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn requests_carry_edits_and_shape() {
        let (path, body) = request(&json!({"model":"models/gemini-x","prompt":"Draw","size":"1536x1024","image":[{"image_url":"data:image/jpeg;base64,BB=="}]})).unwrap();
        assert_eq!(path, "models/gemini-x:generateContent");
        let parts = &body["contents"][0]["parts"];
        assert_eq!(parts[0]["text"], "Draw");
        assert_eq!(
            parts[1]["inlineData"],
            json!({"mimeType":"image/jpeg","data":"BB=="})
        );
        assert!(body["generationConfig"]["imageConfig"].is_null());
        let (_, body) =
            request(&json!({"model":"gemini-x","prompt":"Draw","size":"1536x1024"})).unwrap();
        assert_eq!(
            body["generationConfig"]["imageConfig"]["aspectRatio"],
            "3:2"
        );
        assert!(request(&json!({"model":"../files","prompt":"Draw"})).is_err());
    }

    #[test]
    fn responses_skip_thoughts_and_reject_answers_without_an_image() {
        let answer = json!({"candidates":[{"content":{"parts":[{"thought":true,"inlineData":{"data":"AA=="}},{"inlineData":{"data":"BB=="}}]}}]});
        assert_eq!(response(&answer).unwrap()["data"][0]["b64_json"], "BB==");
        assert!(response(&json!({"candidates":[]})).is_err());
    }
}
