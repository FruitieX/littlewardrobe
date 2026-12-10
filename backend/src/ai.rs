use crate::{
    Server, api,
    auth::authenticate,
    error::{ApiError, Result},
};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce, aead::Aead};
use rand::Rng;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ts_rs::TS;
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export, export_to = "../../src/lib/api/")]
pub struct ProviderConfig {
    #[serde(default = "default_transport")]
    pub transport: String,
    #[serde(default)]
    pub reasoning_effort: String,
    pub enabled: bool,
    pub base_url: String,
    pub model: String,
    pub image_model: String,
    pub image_size: String,
    pub response_format: String,
    pub token_parameter: String,
}
fn default_transport() -> String {
    "api".into()
}
impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            transport: default_transport(),
            reasoning_effort: String::new(),
            enabled: false,
            base_url: "https://api.openai.com/v1".into(),
            model: String::new(),
            image_model: String::new(),
            image_size: "1024x1024".into(),
            response_format: "json".into(),
            token_parameter: "max_completion_tokens".into(),
        }
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderInput {
    pub config: ProviderConfig,
    pub api_key: Option<String>,
}
fn validate_config(config: &ProviderConfig) -> Result<()> {
    if !matches!(config.transport.as_str(), "api" | "companion")
        || !matches!(
            config.reasoning_effort.as_str(),
            "" | "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
        )
    {
        return Err(ApiError::bad(
            "Choose a valid provider and reasoning effort.",
        ));
    }
    let url = reqwest::Url::parse(&config.base_url)
        .map_err(|_| ApiError::bad("Enter a valid provider base URL."))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ApiError::bad(
            "Use an HTTP(S) base URL without embedded credentials, query, or fragment.",
        ));
    }
    if config.base_url.len() > 500
        || config.model.len() > 200
        || config.image_model.len() > 200
        || config.enabled && config.model.trim().is_empty()
        || !matches!(config.response_format.as_str(), "schema" | "json" | "text")
        || !matches!(
            config.token_parameter.as_str(),
            "max_completion_tokens" | "max_tokens" | "omit"
        )
        || !matches!(
            config.image_size.as_str(),
            "816x816" | "1024x1024" | "1536x1024" | "1024x1536" | "auto"
        )
    {
        return Err(ApiError::bad(
            "Choose a chat model and valid provider options.",
        ));
    }
    Ok(())
}
fn encrypt(server: &Server, secret: &str) -> Result<String> {
    let cipher = ChaCha20Poly1305::new((&server.config.encryption_key).into());
    let mut nonce = [0u8; 12];
    rand::rng().fill_bytes(&mut nonce);
    let ciphertext = cipher
        .encrypt(&Nonce::from(nonce), secret.as_bytes())
        .map_err(|_| ApiError::internal("secret encryption failed"))?;
    Ok(STANDARD.encode([nonce.as_slice(), ciphertext.as_slice()].concat()))
}
fn decrypt(server: &Server, secret: &str) -> Result<String> {
    let bytes = STANDARD
        .decode(secret)
        .map_err(|_| ApiError::internal("invalid encrypted provider secret"))?;
    if bytes.len() < 13 {
        return Err(ApiError::internal("invalid encrypted provider secret"));
    }
    let (nonce, ciphertext) = bytes.split_at(12);
    let nonce = Nonce::try_from(nonce)
        .map_err(|_| ApiError::internal("invalid encrypted provider secret"))?;
    let cipher = ChaCha20Poly1305::new((&server.config.encryption_key).into());
    let clear = cipher.decrypt(&nonce, ciphertext).map_err(|_| {
        ApiError::internal("cannot decrypt provider secret; verify persistent application key")
    })?;
    String::from_utf8(clear).map_err(ApiError::internal)
}
pub fn provision_companion(
    server: &Server,
    household: &str,
    model: &str,
    reasoning: &str,
) -> Result<Value> {
    let config = ProviderConfig {
        enabled: true,
        transport: "companion".into(),
        model: model.into(),
        reasoning_effort: reasoning.into(),
        image_model: "gpt-image-2-medium".into(),
        response_format: "schema".into(),
        token_parameter: "omit".into(),
        ..ProviderConfig::default()
    };
    validate_config(&config)?;
    let token = crate::companion::rotate(server, household)?;
    let secret = encrypt(server, "")?;
    server.db.lock()?.execute("INSERT INTO providers(household_id,config,secret) VALUES(?1,?2,?3) ON CONFLICT(household_id) DO UPDATE SET config=excluded.config,secret=excluded.secret",params![household,serde_json::to_string(&config)?,secret])?;
    server.notify(household);
    Ok(json!({"url":server.config.origin,"token":token}))
}
/// Switches a household to an API provider, keeping its prompts and other
/// choices as well as the companion's pairing. Returns the previous settings.
pub fn use_api(
    server: &Server,
    household: &str,
    base_url: &str,
    model: &str,
    image_model: &str,
    reasoning: &str,
    key: &str,
) -> Result<Value> {
    if key.is_empty() || key.len() > 2048 {
        return Err(ApiError::bad("Pass the API key on stdin."));
    }
    let previous = optional_provider(server, household)?.0;
    let config = ProviderConfig {
        enabled: true,
        transport: "api".into(),
        base_url: base_url.into(),
        model: model.into(),
        image_model: image_model.into(),
        reasoning_effort: reasoning.into(),
        response_format: "schema".into(),
        token_parameter: "omit".into(),
        ..previous.clone()
    };
    validate_config(&config)?;
    let secret = encrypt(server, key)?;
    server.db.lock()?.execute("INSERT INTO providers(household_id,config,secret) VALUES(?1,?2,?3) ON CONFLICT(household_id) DO UPDATE SET config=excluded.config,secret=excluded.secret",params![household,serde_json::to_string(&config)?,secret])?;
    server.notify(household);
    Ok(json!(previous))
}
pub async fn check_companion(server: &Server, household: &str, images: bool) -> Result<Value> {
    let (config, key) = provider(server, household)?;
    if config.transport != "companion" {
        return Err(ApiError::bad("The household is not using a companion."));
    }
    let models = send(server, household, &config, &key, "models", None).await?;
    let body = json!({"model":config.model,"reasoning_effort":config.reasoning_effort,"messages":[{"role":"user","content":"Reply with just the word Connected."}]});
    let response = send(
        server,
        household,
        &config,
        &key,
        "chat/completions",
        Some(&body),
    )
    .await?;
    if response["choices"][0]["message"]["content"]
        .as_str()
        .is_none()
    {
        return Err(ApiError::bad("The companion returned no chat message."));
    }
    let mut report = json!({"connected":true,"model":config.model,"reasoningEffort":config.reasoning_effort,"modelListed":models["data"].as_array().is_some_and(|models|models.iter().any(|model|model["id"]==config.model))});
    if images {
        let response=send(server,household,&config,&key,"images/generations",Some(&json!({"model":config.image_model,"prompt":"A single folded cotton shirt on warm ivory, friendly soft illustration, no lettering, no border.","size":config.image_size,"n":1}))).await?;
        let bytes = STANDARD
            .decode(
                response["data"][0]["b64_json"]
                    .as_str()
                    .ok_or_else(|| ApiError::bad("The companion returned no image."))?,
            )
            .map_err(|_| ApiError::bad("Invalid companion image."))?;
        let image = tokio::task::spawn_blocking(move || api::encode_image(&bytes))
            .await
            .map_err(ApiError::internal)??;
        report["image"] = api::save_image(server, household, image)?.0;
    }
    Ok(report)
}
fn optional_provider(server: &Server, household: &str) -> Result<(ProviderConfig, String)> {
    let exists: bool = server.db.lock()?.query_row(
        "SELECT EXISTS(SELECT 1 FROM providers WHERE household_id=?1)",
        [household],
        |row| row.get(0),
    )?;
    if exists {
        provider(server, household)
    } else {
        Ok((ProviderConfig::default(), String::new()))
    }
}
pub(crate) fn provider(server: &Server, household: &str) -> Result<(ProviderConfig, String)> {
    let stored: Option<(String, String)> = server
        .db
        .lock()?
        .query_row(
            "SELECT config,secret FROM providers WHERE household_id=?1",
            [household],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (config, secret) =
        stored.ok_or_else(|| ApiError::bad("Connect an AI provider in settings first."))?;
    Ok((serde_json::from_str(&config)?, decrypt(server, &secret)?))
}
pub async fn config(State(server): State<Server>, headers: HeaderMap) -> Result<Json<Value>> {
    let actor = authenticate(&server, &headers)?;
    actor.owner()?;
    let (config, key) = optional_provider(&server, &actor.household_id)?;
    Ok(Json(
        json!({"config":config,"hasKey":!key.is_empty(),"companion":crate::companion::status(&server,&actor.household_id)?}),
    ))
}
pub async fn save_config(
    State(server): State<Server>,
    headers: HeaderMap,
    Json(input): Json<ProviderInput>,
) -> Result<Json<Value>> {
    let actor = authenticate(&server, &headers)?;
    actor.owner()?;
    validate_config(&input.config)?;
    let key = if let Some(key) = input.api_key {
        if key.len() > 2048 {
            return Err(ApiError::bad("The API key is too long."));
        }
        key
    } else {
        optional_provider(&server, &actor.household_id)?.1
    };
    let secret = encrypt(&server, &key)?;
    server.db.lock()?.execute("INSERT INTO providers(household_id,config,secret) VALUES(?1,?2,?3) ON CONFLICT(household_id) DO UPDATE SET config=excluded.config,secret=excluded.secret",params![actor.household_id,serde_json::to_string(&input.config)?,secret])?;
    server.notify(&actor.household_id);
    Ok(Json(
        json!({"config":input.config,"hasKey":!key.is_empty()}),
    ))
}
pub async fn delete_config(
    State(server): State<Server>,
    headers: HeaderMap,
) -> Result<Json<Value>> {
    let actor = authenticate(&server, &headers)?;
    actor.owner()?;
    server.db.lock()?.execute(
        "DELETE FROM providers WHERE household_id=?1",
        [&actor.household_id],
    )?;
    server.db.lock()?.execute(
        "DELETE FROM companion_workers WHERE household_id=?1",
        [&actor.household_id],
    )?;
    server.db.lock()?.execute(
        "DELETE FROM companion_jobs WHERE household_id=?1",
        [&actor.household_id],
    )?;
    server.notify(&actor.household_id);
    Ok(Json(json!({"ok":true})))
}
fn provider_error(status: StatusCode) -> ApiError {
    ApiError(StatusCode::BAD_GATEWAY,match status.as_u16(){401|403=>"The provider rejected its credentials. Check the API key and model access.",429=>"The provider is busy or its quota is exhausted. Try again later.",404=>"The provider endpoint or model was not found. Check the base URL and model.",_=>"The provider could not complete this request. Check its model and compatibility settings."}.into())
}
pub(crate) async fn send(
    server: &Server,
    household: &str,
    config: &ProviderConfig,
    key: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value> {
    if config.transport == "companion" {
        return crate::companion::send(server, household, path, body).await;
    }
    if let (Some(base), Some(body)) = (crate::gemini::native_base(&config.base_url, path), body) {
        let (path, native) = crate::gemini::request(body)?;
        let request = server.client.post(format!("{base}/{path}"));
        let answer = receive(request.header("x-goog-api-key", key).json(&native)).await?;
        return crate::gemini::response(&answer);
    }
    let url = format!("{}/{}", config.base_url.trim_end_matches('/'), path);
    let mut request = if let Some(body) = body {
        server.client.post(&url).json(body)
    } else {
        server.client.get(&url)
    };
    if !key.is_empty() {
        request = request.bearer_auth(key);
    }
    receive(request).await
}
async fn receive(request: reqwest::RequestBuilder) -> Result<Value> {
    let response = request.send().await.map_err(|error| {
        ApiError(
            StatusCode::BAD_GATEWAY,
            if error.is_timeout() {
                "The provider took too long. Try a faster model or retry."
            } else {
                "Cannot reach the configured provider."
            }
            .into(),
        )
    })?;
    if !response.status().is_success() {
        return Err(provider_error(response.status()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > 32 * 1024 * 1024)
    {
        return Err(ApiError::bad("The provider response is too large."));
    }
    // Read incrementally so a chunked provider cannot bypass the response size limit.
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ApiError::bad("The provider response was interrupted."))?
    {
        if bytes.len() + chunk.len() > 32 * 1024 * 1024 {
            return Err(ApiError::bad("The provider response is too large."));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::bad("The provider returned an invalid JSON response."))
}
pub async fn models(State(server): State<Server>, headers: HeaderMap) -> Result<Json<Value>> {
    let actor = authenticate(&server, &headers)?;
    actor.owner()?;
    let (config, key) = provider(&server, &actor.household_id)?;
    let response = send(&server, &actor.household_id, &config, &key, "models", None).await?;
    let models = response["data"]
        .as_array()
        .map(|models| {
            models
                .iter()
                .take(1000)
                .filter_map(|model| model["id"].as_str())
                .filter(|id| id.len() < 200)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(Json(json!({"models":models})))
}
pub async fn test(
    State(server): State<Server>,
    headers: HeaderMap,
    Json(input): Json<ProviderInput>,
) -> Result<Json<Value>> {
    let actor = authenticate(&server, &headers)?;
    actor.owner()?;
    server.rate_limit(&format!("ai-test:{}", actor.household_id), 20, 3600)?;
    validate_config(&input.config)?;
    let key = input.api_key.unwrap_or_else(|| {
        provider(&server, &actor.household_id)
            .map(|(_, key)| key)
            .unwrap_or_default()
    });
    let mut body = json!({"model":input.config.model,"messages":[{"role":"user","content":"Reply with just the word Connected."}]});
    if !input.config.reasoning_effort.is_empty() {
        body["reasoning_effort"] = json!(input.config.reasoning_effort);
    }
    if input.config.token_parameter != "omit" {
        body[&input.config.token_parameter] = json!(128);
    }
    let response = send(
        &server,
        &actor.household_id,
        &input.config,
        &key,
        "chat/completions",
        Some(&body),
    )
    .await?;
    if response["choices"][0]["message"]["content"]
        .as_str()
        .is_none()
    {
        return Err(ApiError::bad(
            "This endpoint did not return a Chat Completions message.",
        ));
    }
    Ok(Json(json!({"ok":true})))
}

pub(crate) fn attached_images(
    server: &Server,
    household: &str,
    urls: &[String],
) -> Result<Vec<Value>> {
    if urls.len() > 4 {
        return Err(ApiError::bad("Attach up to four photos at a time."));
    }
    let conn = server.db.lock()?;
    let mut total = 0;
    urls.iter().map(|url| {
        let id = url.strip_prefix("/api/images/").filter(|id| Uuid::parse_str(id).is_ok())
            .ok_or_else(|| ApiError::bad("Use photos uploaded to your household."))?;
        let stored: Option<(String, Vec<u8>)> = conn.query_row("SELECT mime,bytes FROM uploads WHERE id=?1 AND household_id=?2",params![id,household],|row|Ok((row.get(0)?,row.get(1)?))).optional()?;
        let (mime,bytes) = stored.ok_or_else(||ApiError::bad("The attached image is unavailable in your household."))?;
        total += bytes.len();
        if total > 6 * 1024 * 1024 {
            return Err(ApiError::bad("These photos are too large together. Attach fewer."));
        }
        Ok(json!({"type":"image_url","image_url":{"url":format!("data:{mime};base64,{}",STANDARD.encode(bytes)),"detail":"high"}}))
    }).collect()
}
