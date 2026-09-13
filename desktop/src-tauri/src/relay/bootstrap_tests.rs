use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Keys {
    owner_seed: String,
    client_seed: String,
    owner_private: String,
    client_private: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vector {
    keys: Keys,
    invitation: JoinInvitation,
    request: JoinRequest,
    grant: JoinGrant,
    response: JoinResponse,
    confirmation_code: String,
    binding: String,
}
fn vector() -> Vector {
    serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/bootstrap.json"
    ))
    .unwrap()
}

#[test]
fn bootstrap_shared_golden_and_rust_roundtrip() {
    let v = vector();
    let now = v.invitation.created_at;
    let client = Ed25519Identity::from_seed(fixed(&v.keys.client_seed).unwrap());
    let owner = Ed25519Identity::from_seed(fixed(&v.keys.owner_seed).unwrap());
    let owner_key = X25519Secret::from_private_key(fixed(&v.keys.owner_private).unwrap());
    let client_key = X25519Secret::from_private_key(fixed(&v.keys.client_private).unwrap());
    let request = sign_request(&v.invitation, v.request.clone(), &client, now).unwrap();
    assert_eq!(request.signature, v.request.signature);
    assert_eq!(request.proof, v.request.proof);
    assert_eq!(
        confirmation_code(&v.invitation, &request, now).unwrap(),
        v.confirmation_code
    );
    assert_eq!(
        request_binding(&v.invitation, &request, now).unwrap(),
        v.binding
    );
    let response = seal_grant(
        &v.invitation,
        &request,
        &owner_key,
        &owner,
        &v.grant,
        fixed(&v.response.nonce).unwrap(),
        now,
    )
    .unwrap();
    assert_eq!(response.body, v.response.body);
    assert_eq!(response.tag, v.response.tag);
    assert_eq!(response.signature, v.response.signature);
    let grant = open_grant(&v.invitation, &request, &v.response, &client_key, now).unwrap();
    assert_eq!(grant.space_key, v.grant.space_key);
    assert_eq!(grant.secret_key, v.grant.secret_key);
}

#[test]
fn bootstrap_rejects_expiry_unknown_versions_and_unbounded_input() {
    let v = vector();
    assert_eq!(
        v.invitation.validate(v.invitation.expires_at),
        Err("expired")
    );
    assert_eq!(
        v.invitation.validate(v.invitation.created_at - 1),
        Err("expired")
    );
    let mut i = v.invitation.clone();
    i.version = 2;
    assert_eq!(i.validate(i.created_at), Err("version"));
    assert!(parse::<JoinInvitation>(&" ".repeat(MAX_JOIN_BYTES + 1)).is_err());
    let mut json = serde_json::to_value(&v.invitation).unwrap();
    json["unexpected"] = true.into();
    assert!(parse::<JoinInvitation>(&json.to_string()).is_err());
}

#[test]
fn bootstrap_rejects_url_injection_and_cross_target_grants() {
    let v = vector();
    for url in [
        v.invitation.request_url.replace("https:", "http:"),
        v.invitation
            .request_url
            .replace("s3.example.com", "user@s3.example.com"),
        format!("{}&X-Amz-Expires=300", v.invitation.request_url),
        format!("{}#fragment", v.invitation.request_url),
        v.invitation
            .request_url
            .replace("/eggclip/", "/eggclip/../eggclip/"),
        v.invitation
            .request_url
            .replace("Expires=300", "Expires=3600"),
    ] {
        let mut i = v.invitation.clone();
        i.request_url = url;
        assert!(i.validate(i.created_at).is_err());
    }
    let mut grant = v.grant;
    grant.config.bucket = "another-bucket".into();
    assert_eq!(grant.validate_for(&v.invitation), Err("target"));
    grant.config.bucket = "clip-test".into();
    grant.access_key = "anotherAK".into();
    assert_eq!(grant.validate_for(&v.invitation), Err("target"));
}

#[test]
fn bootstrap_rejects_tamper_wrong_identity_and_wrong_ephemeral() {
    let v = vector();
    let now = v.invitation.created_at;
    let key = X25519Secret::from_private_key(fixed(&v.keys.client_private).unwrap());
    let mut r = v.request.clone();
    r.client_id = v.invitation.space_id.clone();
    assert!(verify_request(&v.invitation, &r, now).is_err());
    r = v.request.clone();
    r.proof = crypto::encode_base64url(&[0; 32]);
    assert!(verify_request(&v.invitation, &r, now).is_err());
    let mut response = v.response.clone();
    response.body.replace_range(..1, "A");
    assert!(open_grant(&v.invitation, &v.request, &response, &key, now).is_err());
    let wrong_key = X25519Secret::from_private_key([1; 32]);
    assert!(open_grant(&v.invitation, &v.request, &v.response, &wrong_key, now).is_err());
    let mut i = v.invitation.clone();
    i.owner_identity = v.request.client_identity.clone();
    assert!(open_grant(&i, &v.request, &v.response, &key, now).is_err());
}

#[test]
fn bootstrap_ledger_reopens_without_reauthorizing_or_leaking_secrets() {
    use crate::relay::bootstrap_ledger::{self as ledger, JoinLedger};
    let v = vector();
    let now = v.invitation.created_at;
    let path =
        std::env::temp_dir().join(format!("eggclip-bootstrap-{}.sqlite", uuid::Uuid::new_v4()));
    let db = crate::storage::open_database(&path).unwrap();
    ledger::register(&db, &v.invitation, 3, now).unwrap();
    assert!(ledger::register(&db, &v.invitation, 3, now).is_err());
    let response = ledger::approve(
        &db,
        &v.invitation,
        &v.request,
        &v.binding,
        3,
        || now,
        || Ok(v.response.clone()),
    )
    .unwrap();
    let saved = JoinLedger::read(&db, &v.invitation.invitation_id)
        .unwrap()
        .unwrap();
    for secret in [
        &v.invitation.secret,
        &v.invitation.request_url,
        &v.keys.owner_private,
        &v.grant.secret_key,
        &v.grant.space_key,
    ] {
        assert!(!saved.contains(secret));
    }
    drop(db);
    let db = crate::storage::open_database(&path).unwrap();
    let retried = ledger::approve(
        &db,
        &v.invitation,
        &v.request,
        &v.binding,
        3,
        || now,
        || panic!("retry must not encrypt or sign again"),
    )
    .unwrap();
    assert_eq!(retried.body, response.body);
    assert_eq!(retried.nonce, response.nonce);
    assert_eq!(
        ledger::cancel(&db, &v.invitation.invitation_id),
        Err("consumed")
    );
    let mut r = v.request.clone();
    r.nonce = crypto::encode_base64url(&[10; 32]);
    let r = sign_request(
        &v.invitation,
        r,
        &Ed25519Identity::from_seed(fixed(&v.keys.client_seed).unwrap()),
        now,
    )
    .unwrap();
    let binding = request_binding(&v.invitation, &r, now).unwrap();
    assert!(ledger::approve(&db, &v.invitation, &r, &binding, 3, || now, || panic!()).is_err());
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn bootstrap_ledger_cancellation_wins_inflight_crypto_and_survives_restart() {
    use crate::relay::bootstrap_ledger as ledger;
    let v = vector();
    let now = v.invitation.created_at;
    let db = crate::storage::open_in_memory_database().unwrap();
    ledger::register(&db, &v.invitation, 1, now).unwrap();
    let result = ledger::approve(
        &db,
        &v.invitation,
        &v.request,
        &v.binding,
        1,
        || now,
        || {
            ledger::cancel(&db, &v.invitation.invitation_id)?;
            Ok(v.response.clone())
        },
    );
    assert!(matches!(result, Err("stale")));
    assert!(matches!(
        ledger::approve(
            &db,
            &v.invitation,
            &v.request,
            &v.binding,
            1,
            || now,
            || panic!()
        ),
        Err("cancelled")
    ));
}

#[test]
fn bootstrap_ledger_rejects_expiry_generation_change_and_unconfirmed_peer() {
    use crate::relay::bootstrap_ledger as ledger;
    let v = vector();
    let now = std::cell::Cell::new(v.invitation.created_at);
    let db = crate::storage::open_in_memory_database().unwrap();
    ledger::register(&db, &v.invitation, 1, now.get()).unwrap();
    assert!(matches!(
        ledger::approve(
            &db,
            &v.invitation,
            &v.request,
            "",
            1,
            || now.get(),
            || panic!()
        ),
        Err("confirmation")
    ));
    assert!(matches!(
        ledger::approve(
            &db,
            &v.invitation,
            &v.request,
            &v.binding,
            2,
            || now.get(),
            || panic!()
        ),
        Err("stale")
    ));
    let result = ledger::approve(
        &db,
        &v.invitation,
        &v.request,
        &v.binding,
        1,
        || now.get(),
        || {
            now.set(v.invitation.expires_at);
            Ok(v.response.clone())
        },
    );
    assert!(matches!(result, Err("expired")));
}

#[test]
fn bootstrap_ledger_failed_commit_does_not_release_response() {
    use crate::relay::bootstrap_ledger::{self as ledger, JoinLedger};
    struct Failing<'a>(&'a rusqlite::Connection);
    impl JoinLedger for Failing<'_> {
        fn read(&self, id: &str) -> JoinResult<Option<String>> {
            JoinLedger::read(self.0, id)
        }
        fn compare_and_set(&self, _: &str, _: Option<&str>, _: &str) -> JoinResult<()> {
            Err("storage")
        }
    }
    let v = vector();
    let now = v.invitation.created_at;
    let db = crate::storage::open_in_memory_database().unwrap();
    ledger::register(&db, &v.invitation, 1, now).unwrap();
    assert!(matches!(
        ledger::approve(
            &Failing(&db),
            &v.invitation,
            &v.request,
            &v.binding,
            1,
            || now,
            || Ok(v.response.clone())
        ),
        Err("storage")
    ));
}
