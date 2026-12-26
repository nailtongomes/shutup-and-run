use super::super::mcp::tests::{access, legacy};
use super::super::tests::{admin, call as page, panel, Call};
use super::*;
use axum::body::Body;
use http_body_util::BodyExt;
use tower::ServiceExt;

const HOST: &str = "https://panel.example.com";
const BACK: &str = "https://app.example.com/callback";
/// The pair of RFC 7636, appendix B.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

/// A request of an app: no cookie, no origin.
async fn app(
    web: &Arc<Web>,
    method: &str,
    path: &str,
    kind: &str,
    body: String,
) -> (StatusCode, HeaderMap, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "panel.example.com")
        .header(header::CONTENT_TYPE, kind)
        .body(Body::from(body))
        .unwrap();
    let peer: SocketAddr = "198.51.100.9:50000".parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(peer));
    let answer = router(web.clone()).oneshot(request).await.unwrap();
    let (status, headers) = (answer.status(), answer.headers().clone());
    let bytes = answer.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, body)
}

async fn token(web: &Arc<Web>, form: &[(&str, &str)]) -> (StatusCode, Value) {
    let body = serde_urlencoded::to_string(form).unwrap();
    let (status, headers, answer) = app(
        web,
        "POST",
        "/oauth/token",
        "application/x-www-form-urlencoded",
        body,
    )
    .await;
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    (status, answer)
}

async fn registered_at(web: &Arc<Web>, back: &str) -> String {
    let body = json!({"client_name": "Agent <b>", "redirect_uris": [back], "token_endpoint_auth_method": "client_secret_post", "scope": "x"});
    let (status, _, answer) = app(
        web,
        "POST",
        "/oauth/register",
        "application/json",
        body.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    assert_eq!(answer["token_endpoint_auth_method"], "none");
    answer["client_id"].as_str().unwrap().to_string()
}

fn query(client: &str, back: &str) -> String {
    serde_urlencoded::to_string([
        ("response_type", "code"),
        ("client_id", client),
        ("redirect_uri", back),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "s&1"),
        ("resource", "https://panel.example.com/mcp"),
    ])
    .unwrap()
}

async fn ask_with(web: &Arc<Web>, form: Value) -> (StatusCode, Value) {
    let (status, _, answer, _) = page(web, Call::post("/api/oauth/ask", form)).await;
    (status, answer)
}

/// The query of where the person goes back to.
fn went(answer: &Value) -> HashMap<String, String> {
    Url::parse(answer["go"].as_str().unwrap())
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

async fn made(web: &Arc<Web>, session: &str) -> (String, String) {
    let form = json!({"label": "Ops", "acts": {"advance": true}});
    let (_, _, answer, _) = page(web, Call::post("/api/web/agents", form).cookie(session)).await;
    (
        answer["agent"]["id"].as_str().unwrap().to_string(),
        answer["key"].as_str().unwrap().to_string(),
    )
}

/// An app connected with `key`: its client_id and its tokens.
async fn connected(web: &Arc<Web>, key: &str) -> (String, Value) {
    let client = registered_at(web, BACK).await;
    let (status, answer) = ask_with(web, json!({"query": query(&client, BACK), "key": key})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let code = went(&answer)["code"].clone();
    let (status, tokens) = token(
        web,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", &client),
            ("code", &code),
            ("redirect_uri", BACK),
            ("code_verifier", VERIFIER),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    (client, tokens)
}

async fn opens(web: &Arc<Web>, token: &Value) -> bool {
    let (status, _) = legacy(web, token.as_str().unwrap(), "ping", json!({})).await;
    status == StatusCode::OK
}

#[tokio::test]
async fn an_app_finds_its_way_from_the_first_refusal() {
    let (web, _) = panel("oauth-find");
    let (status, headers, _) = app(&web, "POST", "/mcp", "application/json", "{}".into()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let said = headers[header::WWW_AUTHENTICATE].to_str().unwrap();
    let at = said.split('"').nth(1).unwrap();
    assert_eq!(
        at,
        format!("{HOST}/.well-known/oauth-protected-resource/mcp")
    );
    assert!(!said.contains("error"), "nothing was sent: {said}");
    for path in [
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-protected-resource",
    ] {
        let (status, _, body) = app(&web, "GET", path, "", String::new()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["resource"], format!("{HOST}/mcp"));
        assert_eq!(body["authorization_servers"], json!([HOST]));
    }
    let path = "/.well-known/oauth-authorization-server";
    let (_, _, body) = app(&web, "GET", path, "", String::new()).await;
    assert_eq!(body["issuer"], HOST);
    assert_eq!(body["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(body["client_id_metadata_document_supported"], true);
    for field in [
        "authorization_endpoint",
        "token_endpoint",
        "registration_endpoint",
    ] {
        assert!(body[field].as_str().unwrap().starts_with(HOST), "{field}");
    }
    // The page opens for whoever has no session; what it asks, only it may.
    let (status, ..) = app(&web, "GET", "/oauth/authorize?x=1", "", String::new()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, ..) = app(
        &web,
        "POST",
        "/api/oauth/ask",
        "application/json",
        "{}".into(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn an_app_gets_tokens_that_stand_for_the_key_and_end_with_it() {
    let (web, dir) = panel("oauth-flow");
    let session = admin(&web).await;
    let (id, key) = made(&web, &session).await;
    let client = registered_at(&web, BACK).await;
    // Who asks, before any key.
    let (_, who) = ask_with(&web, json!({"query": query(&client, BACK)})).await;
    assert_eq!(who["app"], "Agent <b>");
    assert_eq!(who["host"], "app.example.com");
    assert_eq!(
        (&who["document"], &who["here"]),
        (&Value::Null, &json!(false))
    );
    // Not allowed: said to the app.
    let (_, no) = ask_with(&web, json!({"query": query(&client, BACK), "deny": true})).await;
    let no = went(&no);
    assert_eq!(
        (&no["error"][..], &no["state"][..], &no["iss"][..]),
        ("access_denied", "s&1", HOST)
    );
    // A wrong key goes nowhere.
    let form = json!({"query": query(&client, BACK), "key": "sara_wrong"});
    let (status, answer) = ask_with(&web, form).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(answer["go"].is_null());

    let (client, tokens) = connected(&web, &key).await;
    assert_eq!(
        (&tokens["token_type"], &tokens["expires_in"]),
        (&json!("Bearer"), &json!(3600))
    );
    let first = tokens["access_token"].clone();
    let (_, list) = legacy(&web, first.as_str().unwrap(), "tools/list", json!({})).await;
    assert!(
        list.to_string().contains("start_early"),
        "the key's own rights"
    );
    // A token is no key: it allows no other app.
    let form = json!({"query": query(&client, BACK), "key": first});
    assert_eq!(ask_with(&web, form).await.0, StatusCode::FORBIDDEN);
    // On /web, and nothing of the tokens or the key on the disk or in a log.
    let (_, _, seen, _) = page(&web, Call::get("/api/web/agents").cookie(&session)).await;
    assert_eq!(seen["agents"][0]["apps"][0]["host"], "app.example.com");
    let kept = std::fs::read_to_string(dir.join(FILE)).unwrap() + &access(&dir);
    for secret in [
        &key[5..],
        &first.as_str().unwrap()[5..],
        &tokens["refresh_token"].as_str().unwrap()[5..],
    ] {
        assert!(!kept.contains(secret));
    }
    assert!(kept.contains("oauth_allowed:app.example.com"));

    // Renewed: the one of before still holds, for a call on its way.
    let renew = |refresh: Value| {
        let (web, client) = (web.clone(), client.clone());
        async move {
            let refresh = refresh.as_str().unwrap().to_string();
            token(
                &web,
                &[
                    ("grant_type", "refresh_token"),
                    ("client_id", &client),
                    ("refresh_token", &refresh),
                ],
            )
            .await
        }
    };
    let (status, second) = renew(tokens["refresh_token"].clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(opens(&web, &first).await && opens(&web, &second["access_token"]).await);
    // After a restart too.
    let again = Web::open(
        Monitor::open(&dir, None).unwrap(),
        &dir,
        parse_trust("private").unwrap(),
        None,
    )
    .unwrap();
    assert!(opens(&again, &second["access_token"]).await);

    // The key rotated: all of it stops, and is not renewed.
    page(
        &web,
        Call::post("/api/web/agents/rotate", json!({"id": id})).cookie(&session),
    )
    .await;
    assert!(!opens(&web, &second["access_token"]).await);
    let (status, answer) = renew(second["refresh_token"].clone()).await;
    assert_eq!(
        (status, &answer["error"]),
        (StatusCode::BAD_REQUEST, &json!("invalid_grant"))
    );
    let (_, _, seen, _) = page(&web, Call::get("/api/web/agents").cookie(&session)).await;
    assert_eq!(seen["agents"][0]["apps"], json!([]));
}

#[tokio::test]
async fn a_code_is_of_one_request_and_used_once() {
    let (web, _) = panel("oauth-code");
    let session = admin(&web).await;
    let (_, key) = made(&web, &session).await;
    let client = registered_at(&web, BACK).await;
    let other = registered_at(&web, "https://other.example.com/cb").await;
    for (change, value) in [
        ("code_verifier", "wrong"),
        ("client_id", other.as_str()),
        ("redirect_uri", "https://app.example.com/other"),
        ("code", "0000"),
        ("", ""),
    ] {
        let (_, answer) = ask_with(&web, json!({"query": query(&client, BACK), "key": key})).await;
        let code = went(&answer)["code"].clone();
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("client_id", client.as_str()),
            ("code", code.as_str()),
            ("redirect_uri", BACK),
            ("code_verifier", VERIFIER),
        ];
        for field in &mut form {
            if field.0 == change {
                field.1 = value;
            }
        }
        let (status, answer) = token(&web, &form).await;
        if change.is_empty() {
            assert_eq!(status, StatusCode::OK, "{answer}");
        } else {
            assert_eq!(answer["error"], "invalid_grant", "{change}");
        }
        if change != "code" {
            // Right or wrong, it was taken.
            let (status, _) = token(&web, &form).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }
    // One that waited too long.
    let (_, answer) = ask_with(&web, json!({"query": query(&client, BACK), "key": key})).await;
    let code = went(&answer)["code"].clone();
    for code in web.oauth.codes.lock().unwrap().values_mut() {
        code.until = 0;
    }
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", &client),
        ("code", &code),
        ("code_verifier", VERIFIER),
    ];
    assert_eq!(token(&web, &form).await.0, StatusCode::BAD_REQUEST);
    let (_, answer) = token(&web, &[("grant_type", "password")]).await;
    assert_eq!(answer["error"], "unsupported_grant_type");
    let (status, _) = token(&web, &[("x", "y")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_refresh_token_used_twice_ends_the_connection() {
    let (web, _) = panel("oauth-twice");
    let session = admin(&web).await;
    let (_, key) = made(&web, &session).await;
    let (client, tokens) = connected(&web, &key).await;
    let refresh = tokens["refresh_token"].as_str().unwrap();
    let renew = |refresh: &str| {
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", client.as_str()),
            ("refresh_token", refresh),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let web = web.clone();
        async move {
            let form: Vec<(&str, &str)> = form.iter().map(|(k, v)| (&k[..], &v[..])).collect();
            token(&web, &form).await
        }
    };
    // Asked again at once: the answer was lost, or two calls crossed. Each
    // answer's token holds.
    let (_, one) = renew(refresh).await;
    let (status, two) = renew(refresh).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = renew(two["refresh_token"].as_str().unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(opens(&web, &one["access_token"]).await);
    // Later, someone else has it.
    web.oauth.book.lock().unwrap().grants[0].refreshed -= AGAIN_SECS + 1;
    let (_, answer) = renew(one["refresh_token"].as_str().unwrap()).await;
    assert_eq!(answer["error"], "invalid_grant");
    assert!(!opens(&web, &one["access_token"]).await);
    assert!(web.oauth.book.lock().unwrap().grants.is_empty());

    // Another app's token, and one nobody made.
    let (_, tokens) = connected(&web, &key).await;
    let stolen = [
        ("grant_type", "refresh_token"),
        ("client_id", "other"),
        ("refresh_token", tokens["refresh_token"].as_str().unwrap()),
    ];
    assert_eq!(token(&web, &stolen).await.1["error"], "invalid_grant");
    assert_eq!(renew("sarr_0").await.1["error"], "invalid_grant");
}

#[tokio::test]
async fn a_token_that_ran_out_is_no_guess() {
    let (web, dir) = panel("oauth-out");
    let session = admin(&web).await;
    let (_, key) = made(&web, &session).await;
    let (_, tokens) = connected(&web, &key).await;
    web.oauth.book.lock().unwrap().grants[0].access[0].1 = 1;
    for _ in 0..MAX_FAILURES + 2 {
        let (status, _) = legacy(
            &web,
            tokens["access_token"].as_str().unwrap(),
            "ping",
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    assert!(!access(&dir).contains("mcp_refused"));
    // At most so many apps of a key: the oldest goes.
    for _ in 0..MAX_GRANTS + 1 {
        connected(&web, &key).await;
    }
    assert_eq!(web.oauth.book.lock().unwrap().grants.len(), MAX_GRANTS);
    // Wrong keys on the page wait as anywhere else; the right one does not.
    let client = registered_at(&web, BACK).await;
    let with = |key: &str| json!({"query": query(&client, BACK), "key": key});
    for _ in 0..MAX_FAILURES {
        assert_eq!(
            ask_with(&web, with("sara_x")).await.0,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        ask_with(&web, with("sara_x")).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(ask_with(&web, with(&key)).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_request_that_is_not_right_goes_nowhere() {
    let (web, _) = panel("oauth-wrong");
    let session = admin(&web).await;
    let (_, key) = made(&web, &session).await;
    let client = registered_at(&web, BACK).await;
    let good = query(&client, BACK);
    for (from, to) in [
        ("app.example.com", "evil.example.com"),
        ("callback", "callback%2Fmore"),
        ("response_type=code&", "response_type=token&"),
        ("S256", "plain"),
        (CHALLENGE, "short"),
        ("panel.example.com%2Fmcp", "another.example.com%2Fmcp"),
        ("sarc_", "sarc_x"),
        (
            "client_id=sarc_",
            "client_id=http%3A%2F%2Fapp.example.com%2Fa.json%23",
        ),
        ("state=", "client_id="),
    ] {
        assert!(good.contains(from), "{from}");
        let form = json!({"query": good.replacen(from, to, 1), "key": key});
        let (status, answer) = ask_with(&web, form).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{to}: {answer}");
        assert!(answer["go"].is_null());
    }
    // An app of another panel.
    let (other, _) = panel("oauth-other");
    let (status, _) = ask_with(&other, json!({"query": good})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for back in [
        "http://app.example.com/cb",
        "javascript:alert(1)",
        "https://u:p@app.example.com/",
        "https://app.example.com/#x",
        "app://cb",
    ] {
        let body = json!({"redirect_uris": [back]}).to_string();
        let (status, _, answer) =
            app(&web, "POST", "/oauth/register", "application/json", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{back}");
        assert_eq!(answer["error"], "invalid_redirect_uri");
    }
}

#[test]
fn an_app_on_this_pc_goes_back_to_any_port() {
    let app = App {
        name: "x".into(),
        redirects: vec![
            "http://127.0.0.1/cb".into(),
            "https://app.example.com/cb".into(),
        ],
    };
    assert!(app.returns_to("http://127.0.0.1:53211/cb").is_some());
    for no in [
        "http://127.0.0.1:53211/other",
        "http://localhost:53211/cb",
        "https://app.example.com:8443/cb",
        "https://app.example.com/cb?x=1",
        "http://127.0.0.1.evil.example/cb",
    ] {
        assert!(app.returns_to(no).is_none(), "{no}");
    }
}

#[tokio::test]
async fn an_apps_document_is_its_own_and_of_the_internet() {
    let id = "https://app.example.com/oauth/client.json";
    let doc = json!({"client_id": id, "client_name": "App", "redirect_uris": [BACK, "app://cb"],
        "token_endpoint_auth_method": "private_key_jwt", "token_endpoint_auth_methods_supported": ["none", "private_key_jwt"]});
    let app = app_of_document(id, &doc).unwrap();
    assert_eq!((app.name.as_str(), app.redirects.len()), ("App", 1));
    for (field, value) in [
        ("client_id", json!("https://other.example.com/c.json")),
        ("client_name", json!("")),
        ("redirect_uris", json!(["app://cb"])),
        (
            "token_endpoint_auth_methods_supported",
            json!(["private_key_jwt"]),
        ),
    ] {
        let mut bad = doc.clone();
        bad[field] = value;
        assert!(app_of_document(id, &bad).is_err(), "{field}");
    }
    assert!(document_url(id).is_some());
    for bad in [
        "http://app.example.com/c.json",
        "https://app.example.com",
        "https://app.example.com/",
        "https://192.0.2.1/c.json",
        "https://localhost/c.json",
        "https://app.example.com:8443/c.json",
        "https://app.example.com/../c.json",
        "https://u@app.example.com/c.json",
        "https://app.example.com/c.json#x",
    ] {
        assert!(document_url(bad).is_none(), "{bad}");
    }
    // A name of the owner's own network is not asked.
    let near = Url::parse("https://localhost/c.json").unwrap();
    assert!(document(&near)
        .await
        .unwrap_err()
        .contains("not of the Internet"));
}

#[tokio::test]
async fn a_stranger_does_not_use_up_the_documents_of_others() {
    let (web, _) = panel("oauth-docs");
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let oauth = &web.oauth;
    for i in 0..DOCS_PER_ADDRESS {
        assert!(oauth.may_ask(ip(&format!("2001:db8:1:1::{}", i + 1)), 1000));
    }
    assert!(!oauth.may_ask(ip("2001:db8:1:1::99"), 1000));
    assert!(oauth.may_ask(ip("198.51.100.9"), 1000));
    assert!(oauth.may_ask(ip("2001:db8:1:1::99"), 1060));
    // In all, whoever they are.
    let mut may = 1;
    for i in 0..DOCS_PER_MINUTE {
        may += usize::from(oauth.may_ask(ip(&format!("203.0.113.{i}")), 1060));
    }
    assert_eq!(may, DOCS_PER_MINUTE);
}
