use super::*;
use axum::{
    body::Body,
    http::{Method, Request, header},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

#[test]
fn browser_number_comparison_preserves_actual_conflicts_and_large_integer_precision() {
    assert!(domain::json_equal(
        &json!({"quantity": 2.0, "nested":[1.0,0.5]}),
        &json!({"quantity":2,"nested":[1,0.5]})
    ));
    assert!(!domain::json_equal(
        &json!({"quantity":2.0}),
        &json!({"quantity":3})
    ));
    assert!(!domain::json_equal(
        &json!(9007199254740993u64),
        &json!(9007199254740992.0)
    ));
    assert!(!domain::json_equal(
        &json!({"quantity":2}),
        &json!({"quantity":2,"note":null})
    ));
    let mut state = model::HouseholdState::default();
    state.locations.push(clothing::StorageLocation {
        id: "box-a".into(),
        name: "Winter box".into(),
        note: "".into(),
    });
    state.garments.push(clothing::Garment {
        id: "garment-a".into(),
        name: "Cotton shirt".into(),
        category: "tops".into(),
        size_system: "cm".into(),
        season: "all".into(),
        condition: "good".into(),
        status: "stored".into(),
        location_id: "box-a".into(),
        purchase_price: Some(12.0),
        ..Default::default()
    });
    let mut before = serde_json::to_value(&state.garments[0]).unwrap();
    before["purchasePrice"] = json!(11);
    let removal = |before: Value| {
        [model::Change {
            collection: "garments".into(),
            key: "garment-a".into(),
            field: None,
            before,
            after: Value::Null,
        }]
    };
    assert!(domain::apply_changes(&mut state, &removal(before.clone())).is_err());
    assert_eq!(state.garments[0].purchase_price, Some(12.0));
    before["purchasePrice"] = json!(12);
    domain::apply_changes(&mut state, &removal(before)).unwrap();
    assert!(state.garments.is_empty());
}

fn worker_headers(token: &str) -> axum::http::HeaderMap {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
    headers
}

#[tokio::test]
async fn companion_jobs_are_scoped_claimed_once_revocable_and_forward_requested_reasoning() {
    let (server, _dir) = server();
    let cookie = owner(&server).await;
    let household: String = server
        .db
        .lock()
        .unwrap()
        .query_row("SELECT id FROM households", [], |r| r.get(0))
        .unwrap();
    let pairing = ai::provision_companion(&server, &household, "gpt-6-luna", "xhigh").unwrap();
    let token = pairing["token"].as_str().unwrap();
    let headers = worker_headers(token);
    let (_, config, _) = request(
        &server,
        Method::GET,
        "/api/ai/config",
        Value::Null,
        Some(&cookie),
    )
    .await;
    assert_eq!(config["config"]["transport"], "companion");
    assert_eq!(config["config"]["reasoningEffort"], "xhigh");
    assert!(!config.to_string().contains(token));
    assert_eq!(config["companion"]["online"], false);
    assert!(
        companion::send(&server, &household, "models", None)
            .await
            .is_err()
    );
    let _ = companion::heartbeat(axum::extract::State(server.clone()), headers.clone())
        .await
        .unwrap();
    let second_state: String = server
        .db
        .lock()
        .unwrap()
        .query_row("SELECT state FROM households", [], |r| r.get(0))
        .unwrap();
    server
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO households(id,name,state) VALUES('other','Other',?1)",
            [second_state],
        )
        .unwrap();
    let other = worker_headers(&companion::rotate(&server, "other").unwrap());
    let test_server = server.clone();
    let test_cookie = cookie.clone();
    let waiting = tokio::spawn(async move {
        request(&test_server,Method::POST,"/api/ai/test",json!({"config":{"enabled":true,"transport":"companion","baseUrl":"https://api.openai.com/v1","model":"gpt-6-luna","reasoningEffort":"xhigh","imageModel":"gpt-image-2-medium","imageSize":"1024x1024","responseFormat":"schema","tokenParameter":"omit"}}),Some(&test_cookie)).await
    });
    let mut job = Value::Null;
    for _ in 0..100 {
        job = companion::claim(axum::extract::State(server.clone()), headers.clone())
            .await
            .unwrap()
            .0["job"]
            .clone();
        if !job.is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(job["body"]["model"], "gpt-6-luna");
    assert_eq!(job["body"]["reasoning_effort"], "xhigh");
    assert!(
        companion::claim(axum::extract::State(server.clone()), headers.clone())
            .await
            .unwrap()
            .0["job"]
            .is_null()
    );
    assert!(
        companion::claim(axum::extract::State(server.clone()), other.clone())
            .await
            .unwrap()
            .0["job"]
            .is_null()
    );
    let payload = || companion::Completion {
        id: job["id"].as_str().unwrap().into(),
        lease: job["lease"].as_str().unwrap().into(),
        failed: false,
        result: Some(json!({"choices":[{"message":{"content":"Connected"}}]})),
    };
    assert!(
        companion::complete(axum::extract::State(server.clone()), other, Json(payload()))
            .await
            .is_err()
    );
    let mut invalid = payload();
    invalid.lease = "a".repeat(64);
    assert!(
        companion::complete(
            axum::extract::State(server.clone()),
            headers.clone(),
            Json(invalid)
        )
        .await
        .is_err()
    );
    let _ = companion::complete(
        axum::extract::State(server.clone()),
        headers.clone(),
        Json(payload()),
    )
    .await
    .unwrap();
    assert!(
        companion::complete(
            axum::extract::State(server.clone()),
            headers.clone(),
            Json(payload())
        )
        .await
        .is_err()
    );
    assert_eq!(waiting.await.unwrap().0, StatusCode::OK);
    assert_eq!(
        server
            .db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM companion_jobs", [], |r| r
                .get::<_, u32>(0))
            .unwrap(),
        0
    );
    companion::rotate(&server, &household).unwrap();
    assert!(
        companion::claim(axum::extract::State(server.clone()), headers)
            .await
            .is_err()
    );
    let request = Request::builder()
        .uri("/api/state")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app(server).oneshot(request).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

pub(super) fn server() -> (Server, tempfile::TempDir) {
    server_with(None)
}
fn server_with(oidc: Option<oidc::Oidc>) -> (Server, tempfile::TempDir) {
    let directory = tempfile::tempdir().expect("temporary data directory");
    (server_in(directory.path(), oidc), directory)
}
fn server_in(directory: &std::path::Path, oidc: Option<oidc::Oidc>) -> Server {
    let config = Arc::new(Config {
        origin: "http://localhost:3101".into(),
        secure_cookie: false,
        setup_token: "test-bootstrap-secret".into(),
        data_dir: directory.into(),
        encryption_key: [19u8; 32],
        oidc,
    });
    let (notices, _) = broadcast::channel(64);
    Server {
        db: db::Database::open(&directory.join("test.sqlite3"))
            .map_err(|error| error.1)
            .unwrap(),
        config,
        notices,
        dummy_hash: auth::dummy_hash().into(),
        client: reqwest::Client::new(),
        limits: Arc::new(Mutex::new(HashMap::new())),
    }
}
pub(super) async fn request(
    server: &Server,
    method: Method,
    path: &str,
    body: Value,
    cookie: Option<&str>,
) -> (StatusCode, Value, Option<String>) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-littlewardrobe-request", "1")
        .header(header::ORIGIN, &server.config.origin);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let response = app(server.clone())
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .map(|cookie| cookie.to_str().unwrap().split(';').next().unwrap().into());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        cookie,
    )
}
pub(super) async fn owner(server: &Server) -> String {
    let (status,body,cookie)=request(server,Method::POST,"/api/auth/setup",json!({"setupToken":"test-bootstrap-secret","email":"owner@example.test","name":"Sam","password":"a sufficiently long password","householdName":"Our family"}),None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["recoveryCode"].as_str().unwrap().len() >= 32);
    cookie.unwrap()
}
pub(super) async fn operation(
    server: &Server,
    cookie: &str,
    operation: Value,
) -> (StatusCode, Value) {
    let (status, body, _) = request(
        server,
        Method::POST,
        "/api/operations",
        json!({"id":uuid::Uuid::new_v4().to_string(),"operation":operation}),
        Some(cookie),
    )
    .await;
    (status, body)
}

fn location(id: &str, name: &str) -> Value {
    json!({"id":id,"name":name,"note":""})
}
fn add_location(id: &str, name: &str) -> Value {
    json!({"type":"patch","label":"Location","changes":[{"collection":"locations","key":id,"field":null,"before":null,"after":location(id, name)}]})
}

#[tokio::test]
async fn accounts_require_setup_token_then_share_invited_household_and_reject_unauthenticated_access()
 {
    let (server, _dir) = server();
    assert_eq!(
        request(&server, Method::GET, "/api/state", Value::Null, None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let cookie = owner(&server).await;
    let (_, owner_info, _) = request(
        &server,
        Method::GET,
        "/api/auth/me",
        Value::Null,
        Some(&cookie),
    )
    .await;
    assert_eq!(owner_info["user"]["role"], "owner");
    let (_, invite, _) = request(
        &server,
        Method::POST,
        "/api/invitations",
        json!({"email":"kim@example.test"}),
        Some(&cookie),
    )
    .await;
    let token = invite["url"]
        .as_str()
        .unwrap()
        .split("invite=")
        .nth(1)
        .unwrap();
    let (status,partner,partner_cookie)=request(&server,Method::POST,"/api/auth/join",json!({"token":token,"email":"kim@example.test","name":"Kim","password":"another good long password"}),None).await;
    assert_eq!(status, StatusCode::OK, "{partner}");
    assert_eq!(partner["session"]["householdId"], owner_info["householdId"]);
    let (status, _) = operation(&server, &cookie, add_location("box-a", "Winter box")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, shared, _) = request(
        &server,
        Method::GET,
        "/api/state",
        Value::Null,
        partner_cookie.as_deref(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shared["state"]["locations"][0]["name"], "Winter box");
    assert_eq!(
        request(
            &server,
            Method::POST,
            "/api/invitations",
            json!({"email":"child@example.test"}),
            partner_cookie.as_deref()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(request(&server,Method::POST,"/api/auth/join",json!({"token":token,"email":"kim@example.test","name":"Repeat","password":"another good long password"}),None).await.0,StatusCode::BAD_REQUEST);
    request(
        &server,
        Method::POST,
        "/api/auth/logout",
        json!({}),
        partner_cookie.as_deref(),
    )
    .await;
    assert_eq!(
        request(
            &server,
            Method::GET,
            "/api/state",
            Value::Null,
            partner_cookie.as_deref()
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn mutation_retries_are_idempotent_and_stale_edits_fail_without_losing_other_changes() {
    let (server, _dir) = server();
    let cookie = owner(&server).await;
    let mutation = json!({"id":uuid::Uuid::new_v4().to_string(),"operation":add_location("box-a", "Winter box")});
    let (status, first, _) = request(
        &server,
        Method::POST,
        "/api/operations",
        mutation.clone(),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (_, again, _) = request(
        &server,
        Method::POST,
        "/api/operations",
        mutation,
        Some(&cookie),
    )
    .await;
    assert_eq!(again["revision"], first["revision"]);
    assert_eq!(again["state"]["locations"].as_array().unwrap().len(), 1);
    let patch = |before: &str, after: &str| json!({"type":"patch","label":"Note","changes":[{"collection":"locations","key":"box-a","field":"note","before":before,"after":after}]});
    assert_eq!(
        operation(&server, &cookie, patch("", "Blue lid")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        operation(&server, &cookie, patch("", "Red lid")).await.0,
        StatusCode::CONFLICT
    );
    let (_, state, _) = request(
        &server,
        Method::GET,
        "/api/state",
        Value::Null,
        Some(&cookie),
    )
    .await;
    assert_eq!(state["state"]["locations"][0]["note"], "Blue lid");
}

#[tokio::test]
async fn concurrent_additions_both_apply_and_undo_is_guarded() {
    let (server, _dir) = server();
    let cookie = owner(&server).await;
    let (a, b) = tokio::join!(
        operation(&server, &cookie, add_location("box-a", "Winter box")),
        operation(&server, &cookie, add_location("box-b", "Attic box"))
    );
    assert_eq!(a.0, StatusCode::OK);
    assert_eq!(b.0, StatusCode::OK);
    let (_, state, _) = request(
        &server,
        Method::GET,
        "/api/state",
        Value::Null,
        Some(&cookie),
    )
    .await;
    assert_eq!(state["state"]["locations"].as_array().unwrap().len(), 2);
    let (status, renamed) = operation(&server, &cookie, json!({"type":"patch","label":"Rename","changes":[{"collection":"locations","key":"box-a","field":"name","before":"Winter box","after":"Summer box"}]})).await;
    assert_eq!(status, StatusCode::OK);
    let undo = |event: &Value| json!({"type":"undo","eventId":event["eventId"]});
    assert_eq!(
        operation(&server, &cookie, undo(&a.1)).await.0,
        StatusCode::CONFLICT
    );
    let (status, undone) = operation(&server, &cookie, undo(&renamed)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(undone["state"]["locations"][0]["name"], "Winter box");
    assert_eq!(
        operation(&server, &cookie, undo(&renamed)).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        operation(&server, &cookie, undo(&a.1)).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn cross_origin_writes_and_requests_without_csrf_header_are_rejected() {
    let (server, _dir) = server();
    for (origin, protection) in [
        ("https://other.example", true),
        ("http://localhost:3101", false),
    ] {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/api/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, origin);
        if protection {
            request = request.header("x-littlewardrobe-request", "1");
        }
        let response=app(server.clone()).oneshot(request.body(Body::from(json!({"email":"owner@example.test","password":"some long enough password"}).to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn ai_provider_keys_stay_encrypted_and_connection_tests_use_the_stored_key() {
    let (server, _dir) = server();
    let cookie = owner(&server).await;
    let fixture = Router::new()
        .route(
            "/v1/chat/completions",
            post(
                |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(
                        headers.get("authorization").unwrap(),
                        "Bearer fixture-key-never-expose"
                    );
                    assert_eq!(body["model"], "fixture-chat");
                    Json(json!({"choices":[{"message":{"content":"Connected"}}]}))
                },
            ),
        )
        .route(
            "/v1/models",
            get(|| async { Json(json!({"data":[{"id":"fixture-chat"}]})) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let config = json!({"enabled":true,"baseUrl":format!("http://{address}/v1"),"model":"fixture-chat","imageModel":"","imageSize":"1024x1024","responseFormat":"schema","tokenParameter":"max_completion_tokens"});
    let (status, saved, _) = request(
        &server,
        Method::PUT,
        "/api/ai/config",
        json!({"config":config,"apiKey":"fixture-key-never-expose"}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert!(saved.to_string().find("fixture-key-never-expose").is_none());
    let stored: String = server
        .db
        .lock()
        .unwrap_or_else(|error| panic!("{}", error.1))
        .query_row("SELECT secret FROM providers", [], |row| row.get(0))
        .unwrap();
    assert!(!stored.contains("fixture-key"));
    let (status, connection, _) = request(
        &server,
        Method::POST,
        "/api/ai/test",
        json!({"config":config,"apiKey":null}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{connection}");
    provider.abort();
}

#[tokio::test]
async fn provider_settings_are_owner_only() {
    let (server, _dir) = server();
    let cookie = owner(&server).await;
    let (_, invitation, _) = request(
        &server,
        Method::POST,
        "/api/invitations",
        json!({"email":"member@example.test"}),
        Some(&cookie),
    )
    .await;
    let token = invitation["url"]
        .as_str()
        .unwrap()
        .split("invite=")
        .nth(1)
        .unwrap();
    let (_,_,member)=request(&server,Method::POST,"/api/auth/join",json!({"token":token,"email":"member@example.test","name":"Member","password":"another long strong password"}),None).await;
    assert_eq!(
        request(
            &server,
            Method::GET,
            "/api/ai/config",
            Value::Null,
            member.as_deref()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn backup_restore_is_guarded_atomic_and_owner_only() {
    let (server, _dir) = server();
    let owner = owner(&server).await;
    operation(&server, &owner, add_location("box-a", "Winter box")).await;
    let (status, backup, _) = request(
        &server,
        Method::GET,
        "/api/backup",
        Value::Null,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    operation(&server, &owner, add_location("box-b", "Attic box")).await;
    assert_eq!(
        request(
            &server,
            Method::POST,
            "/api/restore",
            json!({"backup":backup,"expectedRevision":1}),
            Some(&owner)
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let snapshot = request(
        &server,
        Method::GET,
        "/api/state",
        Value::Null,
        Some(&owner),
    )
    .await
    .1;
    let (status, result, _) = request(
        &server,
        Method::POST,
        "/api/restore",
        json!({"backup":backup,"expectedRevision":snapshot["revision"]}),
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let restored = request(
        &server,
        Method::GET,
        "/api/state",
        Value::Null,
        Some(&owner),
    )
    .await
    .1;
    assert_eq!(restored["state"]["locations"].as_array().unwrap().len(), 1);
    assert_eq!(restored["state"]["locations"][0]["name"], "Winter box");
    assert!(restored["revision"].as_u64() > snapshot["revision"].as_u64());
    let mut invalid = backup;
    invalid["state"]["locations"][0]["name"] = json!("");
    assert_eq!(
        request(
            &server,
            Method::POST,
            "/api/restore",
            json!({"backup":invalid,"expectedRevision":restored["revision"]}),
            Some(&owner)
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(
            &server,
            Method::GET,
            "/api/state",
            Value::Null,
            Some(&owner)
        )
        .await
        .1,
        restored
    );
}

#[tokio::test]
async fn family_rename_is_owner_only_scoped_and_rejects_stale_names() {
    let (server, _dir) = server();
    let owner = owner(&server).await;
    let current = request(
        &server,
        Method::GET,
        "/api/auth/me",
        Value::Null,
        Some(&owner),
    )
    .await
    .1;
    let mut notices = server.notices.subscribe();
    let body = json!({"name":"New family","expectedName":current["householdName"]});
    assert_eq!(
        request(&server, Method::PUT, "/api/household", body.clone(), None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    server
        .db
        .lock()
        .unwrap()
        .execute("UPDATE users SET role='member'", [])
        .unwrap();
    assert_eq!(
        request(
            &server,
            Method::PUT,
            "/api/household",
            body.clone(),
            Some(&owner)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    server
        .db
        .lock()
        .unwrap()
        .execute("UPDATE users SET role='owner'", [])
        .unwrap();
    assert_eq!(
        request(
            &server,
            Method::PUT,
            "/api/household",
            body.clone(),
            Some(&owner)
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        notices.try_recv().unwrap(),
        current["householdId"].as_str().unwrap()
    );
    assert_eq!(
        request(
            &server,
            Method::GET,
            "/api/auth/me",
            Value::Null,
            Some(&owner)
        )
        .await
        .1["householdName"],
        "New family"
    );
    assert_eq!(
        request(&server, Method::PUT, "/api/household", body, Some(&owner))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(
            &server,
            Method::PUT,
            "/api/household",
            json!({"name":" ","expectedName":"New family"}),
            Some(&owner)
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn recovery_rotates_codes_and_invalidates_existing_sessions() {
    let (server, _dir) = server();
    let cookie = owner(&server).await;
    let (status, result, _) = request(
        &server,
        Method::POST,
        "/api/auth/recovery-code",
        json!({"currentPassword":"a sufficiently long password"}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let(status,recovered,new_cookie)=request(&server,Method::POST,"/api/auth/recover",json!({"email":"owner@example.test","recoveryCode":result["recoveryCode"],"newPassword":"a replacement family passphrase"}),None).await;
    assert_eq!(status, StatusCode::OK, "{recovered}");
    assert_ne!(result["recoveryCode"], recovered["recoveryCode"]);
    assert_eq!(
        request(
            &server,
            Method::GET,
            "/api/state",
            Value::Null,
            Some(&cookie)
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(
            &server,
            Method::GET,
            "/api/state",
            Value::Null,
            new_cookie.as_deref()
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(request(&server,Method::POST,"/api/auth/recover",json!({"email":"owner@example.test","recoveryCode":result["recoveryCode"],"newPassword":"another family passphrase"}),None).await.0,StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn households_cannot_read_each_others_state_history_or_private_images() {
    let (server, _dir) = server();
    let owner = owner(&server).await;
    operation(
        &server,
        &owner,
        add_location("box-a", "Private household box"),
    )
    .await;
    let other_household = uuid::Uuid::new_v4().to_string();
    let other_user = uuid::Uuid::new_v4().to_string();
    let raw = auth::token();
    {
        let conn = server.db.lock().unwrap();
        conn.execute(
            "INSERT INTO households(id,name,state) VALUES(?1,'Other household',?2)",
            rusqlite::params![
                other_household,
                serde_json::to_string(&model::HouseholdState::default()).unwrap()
            ],
        )
        .unwrap();
        conn.execute("INSERT INTO users(id,household_id,email,name,password_hash,role,recovery_hash) VALUES(?1,?2,'other@example.test','Other',?3,'owner','unused')",rusqlite::params![other_user,other_household,server.dummy_hash.as_ref()]).unwrap();
        conn.execute(
            "INSERT INTO sessions(token_hash,user_id,expires_at,created_at) VALUES(?1,?2,?3,?4)",
            rusqlite::params![
                auth::digest(&raw),
                other_user,
                chrono::Utc::now().timestamp() + 3600,
                chrono::Utc::now().timestamp()
            ],
        )
        .unwrap();
        let owner_household: String = conn
            .query_row(
                "SELECT household_id FROM users WHERE email='owner@example.test'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        conn.execute("INSERT INTO uploads(id,household_id,mime,bytes,created_at) VALUES('private-picture',?1,'image/jpeg',?2,?3)",rusqlite::params![owner_household,vec![0u8;10],chrono::Utc::now().to_rfc3339()]).unwrap();
    }
    let other = format!("littlewardrobe_session={raw}");
    let (status, state, _) = request(
        &server,
        Method::GET,
        "/api/state",
        Value::Null,
        Some(&other),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(state["state"]["locations"].as_array().unwrap().is_empty());
    assert!(
        request(
            &server,
            Method::GET,
            "/api/history",
            Value::Null,
            Some(&other)
        )
        .await
        .1
        .as_array()
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        request(
            &server,
            Method::GET,
            "/api/images/private-picture",
            Value::Null,
            Some(&other)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_panic_holding_the_database_lock_does_not_break_later_requests() {
    let (server, _dir) = server();
    let owner = owner(&server).await;
    let db = server.db.clone();
    let panicked = std::thread::spawn(move || {
        let conn = db.lock().unwrap();
        conn.execute_batch("BEGIN IMMEDIATE; UPDATE households SET revision=revision+1000;")
            .unwrap();
        panic!("simulated handler bug");
    })
    .join();
    assert!(panicked.is_err());
    assert!(server.db.0.is_poisoned());
    {
        let conn = server
            .db
            .lock()
            .expect("a poisoned connection is recovered");
        assert!(
            conn.is_autocommit(),
            "the unfinished transaction was rolled back"
        );
        let revision: i64 = conn
            .query_row("SELECT MAX(revision) FROM households", [], |row| row.get(0))
            .unwrap();
        assert!(revision < 1000);
    }
    assert!(!server.db.0.is_poisoned());
    let (status, _, _) = request(
        &server,
        Method::GET,
        "/api/state",
        Value::Null,
        Some(&owner),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = operation(&server, &owner, add_location("box-a", "Winter box")).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn handler_panics_return_json_and_rate_limits_recover() {
    let router = Router::new()
        .route(
            "/panic",
            get(|| async {
                panic!("simulated handler bug");
                #[allow(unreachable_code)]
                ""
            }),
        )
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(
            super::panic_response,
        ));
    let response = router
        .oneshot(
            Request::builder()
                .uri("/panic")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body: Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        body["message"],
        "The operation could not be completed. Please try again."
    );
    let (server, _dir) = server();
    let limits = server.limits.clone();
    assert!(
        std::thread::spawn(move || {
            let _guard = limits.lock().unwrap();
            panic!("simulated limiter bug");
        })
        .join()
        .is_err()
    );
    server.rate_limit("after-panic", 2, 60).unwrap();
    assert!(!server.limits.is_poisoned());
}

/// A minimal OpenID provider: `/authorize` hands back a code for whichever
/// user the test chose, and `/token` returns that user's ID token.
async fn mock_provider(user: Arc<Mutex<Value>>) -> String {
    use axum::extract::{Form, Query};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let codes: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
    let discovery = json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
    });
    let authorize_codes = codes.clone();
    let token_issuer = issuer.clone();
    let router = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(move || async move { Json(discovery) }),
        )
        .route(
            "/authorize",
            get(
                move |Query(query): Query<HashMap<String, String>>| async move {
                    assert_eq!(query["code_challenge_method"], "S256");
                    let code = uuid::Uuid::new_v4().to_string();
                    let mut claims = user.lock().unwrap().clone();
                    claims["nonce"] = json!(query["nonce"]);
                    claims["challenge"] = json!(query["code_challenge"]);
                    authorize_codes.lock().unwrap().insert(code.clone(), claims);
                    let location = format!(
                        "{}?code={code}&state={}",
                        query["redirect_uri"], query["state"]
                    );
                    (StatusCode::FOUND, [(header::LOCATION, location)])
                },
            ),
        )
        .route(
            "/token",
            post(
                move |Form(form): Form<HashMap<String, String>>| async move {
                    let Some(mut claims) = codes.lock().unwrap().remove(&form["code"]) else {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error":"invalid_grant"})),
                        );
                    };
                    use base64::Engine;
                    use sha2::Digest;
                    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(sha2::Sha256::digest(form["code_verifier"].as_bytes()));
                    if claims["challenge"] != json!(challenge) || form["client_secret"] != "secret"
                    {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error":"invalid_grant"})),
                        );
                    }
                    claims["iss"] = json!(token_issuer);
                    claims["aud"] = json!("littlewardrobe");
                    claims["exp"] = json!(chrono::Utc::now().timestamp() + 60);
                    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(serde_json::to_vec(&claims).unwrap());
                    (
                        StatusCode::OK,
                        Json(json!({"id_token": format!("e30.{payload}.sig")})),
                    )
                },
            ),
        );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    issuer
}

async fn raw(server: &Server, path: &str, cookie: Option<&str>) -> axum::response::Response {
    let mut request = Request::builder().uri(path);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    app(server.clone())
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap()
}
fn cookies(response: &axum::response::Response) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().to_string())
        .collect()
}
/// Runs the browser side of a sign-in and returns where the app sent it back
/// to, plus the session cookie if one was issued.
async fn oidc_sign_in(server: &Server) -> (String, Option<String>, Vec<String>) {
    let start = raw(server, "/api/auth/oidc/login", None).await;
    assert_eq!(start.status(), StatusCode::SEE_OTHER);
    let state = cookies(&start)
        .into_iter()
        .find(|c| c.starts_with("littlewardrobe_oidc="))
        .unwrap();
    let state = state.split(';').next().unwrap().to_string();
    let authorize = start.headers()[header::LOCATION].to_str().unwrap();
    let provider = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(authorize)
        .send()
        .await
        .unwrap();
    let callback = provider.headers()["location"].to_str().unwrap();
    let path = &callback[callback.find("/api/").unwrap()..];
    let done = raw(server, path, Some(&state)).await;
    assert_eq!(done.status(), StatusCode::SEE_OTHER);
    let set = cookies(&done);
    let session = set
        .iter()
        .find(|c| c.starts_with("littlewardrobe_session=") && !c.contains("Max-Age=0"))
        .map(|c| c.split(';').next().unwrap().to_string());
    (
        done.headers()[header::LOCATION].to_str().unwrap().into(),
        session,
        set,
    )
}

#[tokio::test]
async fn oidc_links_mapped_accounts_provisions_family_and_refuses_other_groups() {
    let user = Arc::new(Mutex::new(json!({})));
    let issuer = mock_provider(user.clone()).await;
    let (server, _dir) = server_with(Some(oidc::Oidc::new(oidc::OidcConfig {
        issuer: issuer.clone(),
        client_id: "littlewardrobe".into(),
        client_secret: "secret".into(),
        redirect_url: "http://localhost:3101/api/auth/oidc/callback".into(),
        allowed_groups: vec!["family".into()],
        user_map: vec![("sam".into(), "owner@example.test".into())],
    })));
    let status = request(&server, Method::GET, "/api/auth/status", Value::Null, None).await;
    assert_eq!(status.1["oidc"], true);
    let password_cookie = owner(&server).await;

    // The owner's existing password account is linked through the map.
    *user.lock().unwrap() = json!({"sub":"sub-sam","preferred_username":"sam","name":"Sam","groups":["admins","family"]});
    let (location, session, set) = oidc_sign_in(&server).await;
    assert_eq!(location, "/");
    assert!(
        set.iter()
            .any(|c| c.starts_with("littlewardrobe_session=") && c.contains("Max-Age=31536000"))
    );
    assert!(
        set.iter()
            .any(|c| c.starts_with("littlewardrobe_oidc=;") && c.contains("Max-Age=0"))
    );
    let session = session.unwrap();
    let me = request(
        &server,
        Method::GET,
        "/api/auth/me",
        Value::Null,
        Some(&session),
    )
    .await;
    assert_eq!(me.1["user"]["email"], "owner@example.test");
    assert_eq!(me.1["user"]["role"], "owner");
    // The link is by subject from now on, even if the username changes.
    *user.lock().unwrap() =
        json!({"sub":"sub-sam","preferred_username":"renamed","groups":["family"]});
    let me_again = request(
        &server,
        Method::GET,
        "/api/auth/me",
        Value::Null,
        Some(&oidc_sign_in(&server).await.1.unwrap()),
    )
    .await;
    assert_eq!(me_again.1["user"]["email"], "owner@example.test");
    // Password sign-in is untouched, and its session neither slides nor refreshes.
    let (status, _, _) = request(
        &server,
        Method::POST,
        "/api/auth/login",
        json!({"email":"owner@example.test","password":"a sufficiently long password"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(cookies(&raw(&server, "/api/auth/me", Some(&password_cookie)).await).is_empty());

    // A recreated provider user with the mapped username cannot take over.
    *user.lock().unwrap() =
        json!({"sub":"sub-imposter","preferred_username":"sam","groups":["family"]});
    let (location, session, _) = oidc_sign_in(&server).await;
    assert_eq!(location, "/?oidcError=no_account");
    assert!(session.is_none());

    // Family members without an account join the only household, password-less.
    *user.lock().unwrap() = json!({"sub":"sub-new","preferred_username":"newbie","name":"New Member","groups":["family"]});
    let (_, session, _) = oidc_sign_in(&server).await;
    let me = request(
        &server,
        Method::GET,
        "/api/auth/me",
        Value::Null,
        Some(&session.unwrap()),
    )
    .await;
    let host = issuer.trim_start_matches("http://");
    assert_eq!(me.1["user"]["email"], format!("newbie@{host}"));
    assert_eq!(me.1["user"]["name"], "New Member");
    assert_eq!(
        me.1["householdId"],
        status_household(&server, &password_cookie).await
    );
    let (status, _, _) = request(
        &server,
        Method::POST,
        "/api/auth/login",
        json!({"email":format!("newbie@{host}"),"password":"!"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Other groups are refused without an account or session.
    *user.lock().unwrap() = json!({"sub":"sub-kid","preferred_username":"kid","groups":["kids"]});
    let (location, session, _) = oidc_sign_in(&server).await;
    assert_eq!(location, "/?oidcError=not_allowed");
    assert!(session.is_none());
    let count: i64 = server
        .db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2);

    // A callback without the matching state cookie is refused.
    let wrong = raw(
        &server,
        "/api/auth/oidc/callback?code=x&state=y",
        Some("littlewardrobe_oidc=z"),
    )
    .await;
    assert_eq!(wrong.headers()[header::LOCATION], "/?oidcError=expired");
}
async fn status_household(server: &Server, cookie: &str) -> Value {
    request(
        server,
        Method::GET,
        "/api/auth/me",
        Value::Null,
        Some(cookie),
    )
    .await
    .1["householdId"]
        .clone()
}

#[tokio::test]
async fn oidc_sessions_slide_and_refresh_their_cookie() {
    let (server, _dir) = server();
    owner(&server).await;
    let user: String = server
        .db
        .lock()
        .unwrap()
        .query_row("SELECT id FROM users", [], |r| r.get(0))
        .unwrap();
    let (raw_token, cookie) = auth::create_session(&server, &user, true).unwrap();
    assert!(cookie.contains("Max-Age=31536000"));
    let session = format!("littlewardrobe_session={raw_token}");
    let soon = chrono::Utc::now().timestamp() + 100 * 86400;
    server
        .db
        .lock()
        .unwrap()
        .execute("UPDATE sessions SET expires_at=?1 WHERE sliding=1", [soon])
        .unwrap();
    let response = raw(&server, "/api/auth/me", Some(&session)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(cookies(&response)[0].starts_with(&format!(
        "{session}; Path=/; HttpOnly; SameSite=Lax; Max-Age=31536000"
    )));
    let expires: i64 = server
        .db
        .lock()
        .unwrap()
        .query_row("SELECT expires_at FROM sessions WHERE sliding=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(expires > chrono::Utc::now().timestamp() + 364 * 86400);
    // Without OIDC configured the endpoints do not exist.
    assert_eq!(
        raw(&server, "/api/auth/oidc/login", None).await.status(),
        StatusCode::NOT_FOUND
    );
}

const WARDROBE: [&str; 4] = ["garments", "children", "locations", "saleListings"];

fn stored_events(conn: &rusqlite::Connection) -> Vec<(String, String, Vec<Value>, Value)> {
    conn.prepare("SELECT id,kind,changes,detail FROM events ORDER BY at,id")
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .unwrap()
        .map(|row| {
            let (id, kind, changes, detail) = row.unwrap();
            (
                id,
                kind,
                serde_json::from_str(&changes).unwrap(),
                serde_json::from_str(&detail).unwrap(),
            )
        })
        .collect()
}
fn stored_uploads(conn: &rusqlite::Connection) -> Vec<(String, String, Vec<u8>, String)> {
    conn.prepare("SELECT id,mime,bytes,source_kind FROM uploads ORDER BY id")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap()
}

#[tokio::test]
async fn schema_9_database_with_shopping_data_migrates_and_keeps_the_wardrobe() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("test.sqlite3");
    let (old_state, old_events, old_uploads, old_backup) = {
        let conn = rusqlite::Connection::open(&path).unwrap();
        for migration in [
            include_str!("../migrations/001_initial.sql"),
            include_str!("../migrations/002_companion.sql"),
            include_str!("../migrations/003_media_settings.sql"),
            include_str!("../migrations/004_catalog_settings.sql"),
            include_str!("../migrations/005_item_icons.sql"),
            include_str!("../migrations/006_clothing_photos.sql"),
            include_str!("../migrations/007_photo_intake.sql"),
            include_str!("../migrations/008_quick_add.sql"),
            include_str!("../migrations/009_oidc.sql"),
            include_str!("fixtures/schema_9.sql"),
        ] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute(
            "INSERT INTO sessions(token_hash,user_id,expires_at,created_at) SELECT ?1,id,?2,0 FROM users WHERE role='owner'",
            rusqlite::params![auth::digest(&"f".repeat(64)), chrono::Utc::now().timestamp() + 3600],
        )
        .unwrap();
        let state: String = conn
            .query_row("SELECT state FROM households", [], |row| row.get(0))
            .unwrap();
        let state: Value = serde_json::from_str(&state).unwrap();
        for shopping in ["items", "stores", "recipeBook", "pantry", "preferences"] {
            assert!(!state[shopping].is_null(), "{shopping}");
        }
        for collection in WARDROBE {
            assert!(!state[collection].as_array().unwrap().is_empty());
        }
        let events = stored_events(&conn);
        let uploads = stored_uploads(&conn);
        use base64::Engine;
        let backup = json!({
            "format":"littlewardrobe-household-v1",
            "state":state,
            "events":conn.prepare("SELECT id,actor,kind,at,detail,changes,undone FROM events").unwrap().query_map([], |row| Ok(json!({"id":row.get::<_,String>(0)?,"actor":row.get::<_,String>(1)?,"kind":row.get::<_,String>(2)?,"at":row.get::<_,String>(3)?,"detail":row.get::<_,String>(4)?,"changes":row.get::<_,String>(5)?,"undone":row.get::<_,bool>(6)?}))).unwrap().collect::<std::result::Result<Vec<_>,_>>().unwrap(),
            "images":uploads.iter().map(|(id,mime,bytes,source)|json!({"id":id,"mime":mime,"sourceKind":source,"data":base64::engine::general_purpose::STANDARD.encode(bytes),"at":"2026-10-01T12:00:00+00:00"})).collect::<Vec<_>>(),
        });
        (state, events, uploads, backup)
    };
    let wardrobe_changes = |changes: &[Value]| {
        changes
            .iter()
            .filter(|change| WARDROBE.contains(&change["collection"].as_str().unwrap()))
            .cloned()
            .collect::<Vec<_>>()
    };
    let shopping_kinds = [
        "checkItem",
        "addItem",
        "addIngredients",
        "removeItem",
        "editItem",
        "mealFeedback",
        "finishTrip",
        "observePantry",
        "applyProposal",
        "generateItemIcon",
    ];
    let expected_events: Vec<_> = old_events
        .iter()
        .filter(|(_, kind, changes, _)| {
            !shopping_kinds.contains(&kind.as_str())
                && (changes.is_empty() || !wardrobe_changes(changes).is_empty())
        })
        .map(|(id, kind, changes, _)| (id.clone(), kind.clone(), wardrobe_changes(changes)))
        .collect();
    assert!(expected_events.len() >= 9 && expected_events.len() < old_events.len());

    let server = server_in(directory.path(), None);
    let cookie = &format!("littlewardrobe_session={}", "f".repeat(64));
    {
        let conn = server.db.lock().unwrap();
        let version: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 10);
        let dropped: i64 = conn
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'item_icon%' OR name='ai_proposals'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(dropped, 0);
        let migrated = stored_events(&conn);
        assert_eq!(
            migrated
                .iter()
                .map(|(id, kind, changes, _)| (id.clone(), kind.clone(), changes.clone()))
                .collect::<Vec<_>>(),
            expected_events
        );
        assert!(
            migrated
                .iter()
                .all(|(_, _, _, detail)| detail["storeId"].is_null())
        );
        assert_eq!(stored_uploads(&conn), old_uploads);
        let users: i64 = conn
            .query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))
            .unwrap();
        assert_eq!(users, 2);
        let config: String = conn
            .query_row("SELECT config FROM providers", [], |row| row.get(0))
            .unwrap();
        assert!(!config.contains("prompts") && !config.contains("autoItemIcons"));
    }
    let (revision, stored) = stored_state(&server);
    let stored: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored.as_object().unwrap().len(), 4);
    for collection in WARDROBE {
        assert_eq!(stored[collection], old_state[collection]);
    }

    let (status, loaded, _) = request(
        &server,
        Method::GET,
        "/api/state",
        Value::Null,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{loaded}");
    assert_eq!(loaded["revision"], revision);
    assert_eq!(loaded["state"].as_object().unwrap().len(), 4);
    for collection in WARDROBE {
        assert!(domain::json_equal(
            &loaded["state"][collection],
            &old_state[collection]
        ));
    }
    let (status, me, _) = request(
        &server,
        Method::GET,
        "/api/auth/me",
        Value::Null,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(me["members"].as_array().unwrap().len(), 2);
    let (status, provider, _) = request(
        &server,
        Method::GET,
        "/api/ai/config",
        Value::Null,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{provider}");
    assert_eq!(provider["config"]["model"], "vision-model");
    assert_eq!(provider["hasKey"], true);
    let (status, history, _) = request(
        &server,
        Method::GET,
        "/api/history",
        Value::Null,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(history.as_array().unwrap().len(), expected_events.len());
    let photo = old_state["garments"][0]["photos"][0]["url"]
        .as_str()
        .unwrap();
    assert_eq!(
        raw(&server, photo, Some(cookie)).await.status(),
        StatusCode::OK
    );

    // A change an older client queued offline: it names the selected shop,
    // and its retry after an earlier delivery keeps the stored fingerprint.
    let (id, _, _, detail) = old_events
        .iter()
        .rfind(|(_, kind, _, detail)| {
            kind == "patch" && detail["changes"][0]["collection"] == "garments"
        })
        .unwrap();
    let replay = json!({"id":id,"operation":{"type":"patch","changes":detail["changes"],"label":detail["detail"]["label"]},"storeId":"our-store"});
    let (status, replayed, _) = request(
        &server,
        Method::POST,
        "/api/operations",
        replay,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["revision"], revision);
    let queued = json!({"id":uuid::Uuid::new_v4().to_string(),"operation":{"type":"patch","label":"Location","changes":[{"collection":"locations","key":"box-b","field":null,"before":null,"after":location("box-b", "Attic box")}]},"storeId":"our-store"});
    let (status, added, _) = request(
        &server,
        Method::POST,
        "/api/operations",
        queued,
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{added}");
    assert_eq!(added["state"]["locations"].as_array().unwrap().len(), 2);
    let (status, undone) = operation(&server, cookie, json!({"type":"undo","eventId":id})).await;
    assert_eq!(status, StatusCode::OK, "{undone}");
    assert_eq!(undone["state"]["garments"][1]["notes"], "");

    // Shopping changes are refused without touching the household.
    let before = stored_state(&server);
    for legacy in [
        json!({"type":"checkItem","id":"pasta","checked":true}),
        json!({"type":"finishTrip"}),
        json!({"type":"patch","label":"Shop","changes":[{"collection":"items","key":"pasta","field":"note","before":"","after":"Penne"}]}),
    ] {
        let status = operation(&server, cookie, legacy).await.0;
        assert!(status.is_client_error(), "{status}");
    }
    assert_eq!(stored_state(&server), before);

    // Applying the migration again changes nothing, and neither does reopening.
    let rows = |server: &Server| {
        let conn = server.db.lock().unwrap();
        (
            conn.query_row("SELECT state FROM households", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap(),
            stored_events(&conn),
            stored_uploads(&conn),
        )
    };
    let settled = rows(&server);
    server
        .db
        .lock()
        .unwrap()
        .execute_batch(include_str!("../migrations/010_remove_shopping.sql"))
        .unwrap();
    assert_eq!(rows(&server), settled);
    drop(server);
    let server = server_in(directory.path(), None);
    assert_eq!(rows(&server), settled);

    // A backup downloaded before the migration restores its wardrobe.
    let (status, restored, _) = request(
        &server,
        Method::POST,
        "/api/restore",
        json!({"backup":old_backup,"expectedRevision":stored_state(&server).0}),
        Some(cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    let (_, loaded, _) = request(
        &server,
        Method::GET,
        "/api/state",
        Value::Null,
        Some(cookie),
    )
    .await;
    assert_eq!(loaded["state"].as_object().unwrap().len(), 4);
    for collection in ["children", "locations"] {
        assert!(domain::json_equal(
            &loaded["state"][collection],
            &old_state[collection]
        ));
    }
    for (restored, original) in loaded["state"]["garments"]
        .as_array()
        .unwrap()
        .iter()
        .zip(old_state["garments"].as_array().unwrap())
    {
        let mut restored = restored.clone();
        restored["photos"] = original["photos"].clone();
        assert!(domain::json_equal(&restored, original));
    }
    let photo = loaded["state"]["garments"][0]["photos"][0]["url"]
        .as_str()
        .unwrap();
    assert_eq!(
        raw(&server, photo, Some(cookie)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        loaded["state"]["saleListings"][0]["title"],
        old_state["saleListings"][0]["title"]
    );
    let conn = server.db.lock().unwrap();
    assert_eq!(
        stored_events(&conn)
            .into_iter()
            .map(|(_, kind, changes, _)| (kind, changes.len()))
            .collect::<Vec<_>>(),
        expected_events
            .iter()
            .map(|(_, kind, changes)| (kind.clone(), changes.len()))
            .collect::<Vec<_>>()
    );
}
fn stored_state(server: &Server) -> (u32, String) {
    server
        .db
        .lock()
        .unwrap()
        .query_row("SELECT revision,state FROM households", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap()
}

#[tokio::test]
async fn a_cached_shell_does_not_outlive_a_release() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::create_dir(directory.path().join("assets")).unwrap();
    // Same size and mtime in both releases, as in real Nix builds.
    let write = |path: &str, text: &str| {
        let file = directory.path().join(path);
        std::fs::write(&file, text).unwrap();
        std::fs::File::open(&file)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1))
            .unwrap();
    };
    write("_shell.html", "<html>First release</html>");
    write("assets/app-abcd1234.js", "console.log('release')");
    let router = static_frontend(directory.path().to_str().unwrap());
    let get = |path: &str, etag: Option<axum::http::HeaderValue>| {
        let mut request = Request::builder()
            .uri(path)
            .header("if-modified-since", "Thu, 01 Jan 1970 00:00:01 GMT");
        if let Some(etag) = etag {
            request = request.header("if-none-match", etag);
        }
        router.clone().oneshot(request.body(Body::empty()).unwrap())
    };
    let first = get("/", None).await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(first.headers()["cache-control"], "no-cache");
    let etag = first.headers().get("etag").cloned();
    write("_shell.html", "<html>Newer release</html>");
    let newer = get("/", etag).await.unwrap();
    assert_eq!(newer.status(), StatusCode::OK);
    let bytes = newer.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(bytes.as_ref(), b"<html>Newer release</html>");

    let asset = get("/assets/app-abcd1234.js", None).await.unwrap();
    assert_eq!(asset.status(), StatusCode::OK);
    assert_eq!(
        asset.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );
    let missing = get("/assets/gone-abcd1234.js", None).await.unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(missing.headers()["cache-control"], "no-cache");
}
