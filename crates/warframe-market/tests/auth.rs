mod common;

use common::{FakeTransport, ok, ok_with_token, status};
use warframe_market::{
    MarketError, MarketRequest, MarketResponse, MarketToken, Method, sign_in, verify_token,
};

/// A fake token. Shaped like a JWT so the parsing is exercised, but signed by nobody and
/// belonging to no account.
const FAKE_TOKEN: &str = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJ0ZXN0In0.";
#[test]
fn signin_reads_the_token_from_the_response_header() {
    let transport = FakeTransport::new(vec![ok_with_token(
        r#"{"payload":{"user":{"ingame_name":"someone"}}}"#,
        FAKE_TOKEN,
    )]);

    let token = sign_in(&transport, "player@example.invalid", "not-a-real-password")
        .expect("signin succeeds");

    assert_eq!(token.expose(), FAKE_TOKEN);
}

#[test]
fn signin_asks_for_a_header_token() {
    let transport = FakeTransport::new(vec![ok_with_token("{}", FAKE_TOKEN)]);

    sign_in(&transport, "player@example.invalid", "not-a-real-password").expect("signin succeeds");

    let seen = transport.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, Method::Post);
    assert!(
        seen[0].url.ends_with("/v1/auth/signin"),
        "signin must use the v1 route: {}",
        seen[0].url
    );
    let body = seen[0]
        .body
        .as_ref()
        .map(|body| std::str::from_utf8(body).unwrap())
        .expect("signin sends a body");
    assert!(body.contains("\"auth_type\":\"header\""), "body: {body}");
}

#[test]
fn rejected_credentials_are_reported_as_a_rejection() {
    let transport = FakeTransport::new(vec![status(401)]);

    let outcome = sign_in(&transport, "player@example.invalid", "not-a-real-password");

    assert_eq!(outcome.unwrap_err(), MarketError::Rejected);
}

#[test]
fn a_missing_signin_route_is_not_reported_as_a_bad_password() {
    let transport = FakeTransport::new(vec![status(404)]);

    let outcome = sign_in(&transport, "player@example.invalid", "not-a-real-password");

    assert_eq!(outcome.unwrap_err(), MarketError::SigninUnavailable);
}

#[test]
fn a_signin_without_a_token_is_malformed() {
    let transport = FakeTransport::new(vec![ok("{}")]);

    let outcome = sign_in(&transport, "player@example.invalid", "not-a-real-password");

    assert_eq!(outcome.unwrap_err(), MarketError::Malformed);
}

#[test]
fn a_pasted_token_is_verified_against_the_account_route() {
    let transport = FakeTransport::new(vec![ok(
        r#"{"apiVersion":"0.25.0","data":{},"error":null}"#,
    )]);

    let token = verify_token(&transport, &MarketToken::new(FAKE_TOKEN.to_owned()))
        .expect("a valid token verifies");

    assert_eq!(token.expose(), FAKE_TOKEN);
    let seen = transport.seen();
    assert!(seen[0].url.ends_with("/v2/me"), "url: {}", seen[0].url);
    assert_eq!(
        seen[0].token.as_ref().map(|token| token.expose()),
        Some(FAKE_TOKEN)
    );
}

#[test]
fn a_refused_token_is_unauthorized() {
    let transport = FakeTransport::new(vec![status(401)]);

    let outcome = verify_token(&transport, &MarketToken::new(FAKE_TOKEN.to_owned()));

    assert_eq!(outcome.unwrap_err(), MarketError::Unauthorized);
}

#[test]
fn a_renewed_token_replaces_the_one_that_was_sent() {
    let renewed = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJyZW5ld2VkIn0.";
    let transport = FakeTransport::new(vec![ok_with_token("{}", renewed)]);

    let token = verify_token(&transport, &MarketToken::new(FAKE_TOKEN.to_owned()))
        .expect("verification succeeds");

    assert_eq!(token.expose(), renewed);
}

#[test]
fn neither_the_token_nor_the_password_survives_into_a_rendering() {
    let password = "not-a-real-password";
    let token = MarketToken::new(FAKE_TOKEN.to_owned());

    let rendered = format!("{token:?}");
    assert!(!rendered.contains(FAKE_TOKEN), "token leaked: {rendered}");
    assert!(
        rendered.contains("redacted"),
        "unhelpful rendering: {rendered}"
    );

    let transport = FakeTransport::new(vec![status(401)]);
    let error = sign_in(&transport, "player@example.invalid", password).unwrap_err();
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains(password), "password leaked: {rendered}");
    assert!(
        !rendered.contains("player@example.invalid"),
        "address leaked: {rendered}"
    );

    // The same rule applies once the token is on a request or a response: rendering either must
    // not print it, even though both derive `Clone` and both are ordinary structs a caller might
    // hand to `{:?}` without thinking about what they carry.
    let request = MarketRequest {
        method: Method::Post,
        url: "https://api.warframe.market/v1/auth/signin".to_owned(),
        token: Some(MarketToken::new(FAKE_TOKEN.to_owned())),
        body: Some(zeroize::Zeroizing::new(
            format!(r#"{{"email":"player@example.invalid","password":"{password}"}}"#).into_bytes(),
        )),
    };
    let rendered = format!("{request:?}");
    assert!(!rendered.contains(FAKE_TOKEN), "token leaked: {rendered}");
    assert!(!rendered.contains(password), "password leaked: {rendered}");
    assert!(
        !rendered.contains("player@example.invalid"),
        "address leaked: {rendered}"
    );

    let response = MarketResponse {
        status: 200,
        authorization: Some(zeroize::Zeroizing::new(format!("JWT {FAKE_TOKEN}"))),
        body: b"{}".to_vec(),
    };
    let rendered = format!("{response:?}");
    assert!(!rendered.contains(FAKE_TOKEN), "token leaked: {rendered}");
}

#[test]
fn request_and_response_secrets_clone_into_zeroizing_storage() {
    fn assert_body(_: &Option<zeroize::Zeroizing<Vec<u8>>>) {}
    fn assert_token(_: &Option<MarketToken>) {}
    fn assert_authorization(_: &Option<zeroize::Zeroizing<String>>) {}
    let request = MarketRequest {
        method: Method::Post,
        url: "https://example.invalid".into(),
        token: Some(MarketToken::new("test-token".into())),
        body: Some(zeroize::Zeroizing::new(b"test-password".to_vec())),
    };
    let response = MarketResponse {
        status: 200,
        authorization: Some(zeroize::Zeroizing::new("Bearer test-token".into())),
        body: Vec::new(),
    };
    let request_copy = request.clone();
    let response_copy = response.clone();
    assert_token(&request_copy.token);
    assert_body(&request_copy.body);
    assert_authorization(&response_copy.authorization);
}

#[test]
fn account_identity_comes_from_successful_account_responses() {
    let signin = FakeTransport::new(vec![ok_with_token(
        r#"{"payload":{"user":{"id":"  stable-id  ","ingame_name":"name"}}}"#,
        FAKE_TOKEN,
    )]);
    let first = sign_in(&signin, "email", "password").unwrap();
    assert_eq!(first.account_identity(), Some("id:stable-id"));
    assert_eq!(first, MarketToken::new(FAKE_TOKEN.into()));
    assert!(!format!("{first:?}").contains("stable-id"));

    let other = FakeTransport::new(vec![ok_with_token(
        r#"{"payload":{"user":{"id":" ","ingame_name":" other "}}}"#,
        FAKE_TOKEN,
    )]);
    let second = sign_in(&other, "email", "password").unwrap();
    assert_eq!(second.account_identity(), Some("name:other"));
    assert_eq!(first.account_identity(), Some("id:stable-id"));

    let verified = FakeTransport::new(vec![ok_with_token(
        r#"{"data":{"ingameName":"fallback","user":{"id":" nested-id "}}}"#,
        "renewed",
    )]);
    let verified = verify_token(&verified, &second).unwrap();
    assert_eq!(verified.expose(), "renewed");
    assert_eq!(verified.account_identity(), Some("id:nested-id"));

    let direct = FakeTransport::new(vec![ok(
        r#"{"data":{"id":"direct","user":{"id":"nested"}}}"#,
    )]);
    assert_eq!(
        verify_token(&direct, &verified).unwrap().account_identity(),
        Some("id:direct")
    );
    let fallback = FakeTransport::new(vec![ok(r#"{"data":{"user":{"ingameName":"player"}}}"#)]);
    assert_eq!(
        verify_token(&fallback, &verified)
            .unwrap()
            .account_identity(),
        Some("name:player")
    );
}

#[test]
fn identity_survives_ordinary_renewals_and_missing_identity_is_allowed() {
    let signin = FakeTransport::new(vec![ok_with_token(
        r#"{"payload":{"user":{"id":"account"}}}"#,
        FAKE_TOKEN,
    )]);
    let token = sign_in(&signin, "email", "password").unwrap();
    let renewed = warframe_market::renewed_token(&ok_with_token("{}", "next").unwrap(), &token);
    assert_eq!(renewed.account_identity(), Some("id:account"));
    assert_eq!(renewed.expose(), "next");
    assert_eq!(
        warframe_market::renewed_token(&ok("{}").unwrap(), &token).account_identity(),
        Some("id:account")
    );
    let no_identity = FakeTransport::new(vec![ok_with_token(
        r#"{"payload":{"user":{"id":" ","ingame_name":""}}}"#,
        FAKE_TOKEN,
    )]);
    assert_eq!(
        sign_in(&no_identity, "email", "password")
            .unwrap()
            .account_identity(),
        None
    );
    let no_identity = FakeTransport::new(vec![ok("not json")]);
    assert_eq!(
        verify_token(&no_identity, &MarketToken::new(FAKE_TOKEN.into()))
            .unwrap()
            .account_identity(),
        None
    );
}
