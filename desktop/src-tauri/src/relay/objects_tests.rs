use super::*;
fn vector() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/objects.json"
    ))
    .unwrap()
}
fn root() -> [u8; 32] {
    [7; 32]
}
fn object(kind: &str) -> SealedObject {
    serde_json::from_value(vector()[kind].clone()).unwrap()
}
fn wire(value: &SealedObject) -> String {
    serde_json::to_string(value).unwrap()
}
fn context(value: &SealedObject) -> ObjectContext {
    let h = &value.header;
    ObjectContext {
        kind: h.kind.clone(),
        space_id: h.space_id.clone(),
        key_version: h.key_version,
        device_id: h.device_id.clone(),
        object_id: h.object_id.clone(),
        identity: Ed25519Identity::from_seed([11; 32]).public_key(),
    }
}
#[test]
fn node_rust_arkts_exact_shared_vectors() {
    let v = vector();
    let identity = Ed25519Identity::from_seed([11; 32]);
    for (kind, n) in [("event", 1), ("index", 2), ("ack", 3)] {
        let o = object(kind);
        let c = context(&o);
        let now = o.header.created_at;
        let actual = match kind {
            "event" => {
                let d = event_data(&o.header, v["text"].as_str().unwrap(), 3, &root()).unwrap();
                let (_, opened) = open_event(&wire(&o), &c, &root(), now).unwrap();
                assert_eq!(serde_json::to_value(&opened).unwrap(), v["eventData"]);
                seal_nonce(o.header.clone(), &d, &root(), &identity, [n; 12]).unwrap()
            }
            "index" => {
                let d: IndexData = serde_json::from_value(v["indexData"].clone()).unwrap();
                open_index(&wire(&o), &c, &root(), now).unwrap();
                seal_nonce(o.header.clone(), &d, &root(), &identity, [n; 12]).unwrap()
            }
            _ => {
                let d = AckData {
                    from_seq: 1,
                    through_seq: 2,
                };
                open_ack(&wire(&o), &c, &root(), now, 0, 2).unwrap();
                seal_nonce(o.header.clone(), &d, &root(), &identity, [n; 12]).unwrap()
            }
        };
        assert_eq!(wire(&actual), wire(&o));
    }
}
#[test]
fn rejects_wrong_keys_tampering_targets_versions_and_expiry() {
    let o = object("event");
    let c = context(&o);
    let now = o.header.created_at;
    assert!(open_event(&wire(&o), &c, &[8; 32], now).is_err());
    let mut wrong = context(&o);
    wrong.identity = [8; 32];
    assert!(open_event(&wire(&o), &wrong, &root(), now).is_err());
    wrong = context(&o);
    wrong.key_version = 2;
    assert!(open_event(&wire(&o), &wrong, &root(), now).is_err());
    wrong = context(&o);
    wrong.space_id = o.header.device_id.clone();
    assert!(open_event(&wire(&o), &wrong, &root(), now).is_err());
    for field in ["body", "nonce", "tag", "signature"] {
        let mut altered = serde_json::to_value(&o).unwrap();
        let mut s = altered[field].as_str().unwrap().to_owned();
        s.replace_range(..1, if s.starts_with('A') { "B" } else { "A" });
        altered[field] = s.into();
        let bad: SealedObject = serde_json::from_value(altered).unwrap();
        assert!(open_event(&wire(&bad), &c, &root(), now).is_err());
    }
    let mut bad = o.clone();
    bad.header.relay_version = 2;
    assert!(parse_object(&wire(&bad)).is_err());
    assert!(open_event(&wire(&o), &c, &root(), o.header.expires_at).is_err());
    assert!(open_event(&wire(&o), &c, &root(), now - 300001).is_err());
    let mut bad = o.clone();
    bad.header.revision += 1;
    assert!(open_event(&wire(&bad), &c, &root(), now).is_err());
}
#[test]
fn bounds_canonical_json_utf8_and_random_nonce() {
    let o = object("event");
    let id = Ed25519Identity::from_seed([11; 32]);
    let now = o.header.created_at;
    let a = seal_event(o.header.clone(), &"\0".repeat(MAX_TEXT), 3, &root(), &id).unwrap();
    assert!(wire(&a).len() < MAX_WIRE);
    open_event(&wire(&a), &context(&a), &root(), now).unwrap();
    assert!(seal_event(o.header.clone(), &"a".repeat(MAX_TEXT + 1), 3, &root(), &id).is_err());
    assert!(seal_event(o.header.clone(), "", 0, &root(), &id).is_err());
    let b = seal_event(o.header.clone(), "text", 0, &root(), &id).unwrap();
    assert_ne!(a.nonce, b.nonce);
    assert!(parse_object(&" ".repeat(MAX_WIRE + 1)).is_err());
    assert!(parse_object(&format!(" {}", wire(&o))).is_err());
    assert!(
        parse_object(&wire(&o).replace("\"revision\":2", "\"revision\":2,\"revision\":2")).is_err()
    );
    assert!(parse_object(&wire(&o).replace("\"revision\":2", "\"revision\":2.0")).is_err());
    let mut data: EventData = serde_json::from_value(vector()["eventData"].clone()).unwrap();
    data.text_base64 = "_w".into();
    let invalid = seal_nonce(o.header.clone(), &data, &root(), &id, [4; 12]).unwrap();
    assert!(open_event(&wire(&invalid), &context(&invalid), &root(), now).is_err());
    data = serde_json::from_value(vector()["eventData"].clone()).unwrap();
    data.content_mac = crypto::encode_base64url(&[1; 32]);
    let invalid = seal_nonce(o.header, &data, &root(), &id, [5; 12]).unwrap();
    assert!(open_event(&wire(&invalid), &context(&invalid), &root(), now).is_err());
}
#[test]
fn signed_index_versions_ack_claims_and_pages_are_bounded() {
    let o = object("index");
    let now = o.header.created_at;
    let id = Ed25519Identity::from_seed([11; 32]);
    let (authenticated, mut data) = open_index(&wire(&o), &context(&o), &root(), now).unwrap();
    let checkpoint = next_checkpoint(&authenticated, None).unwrap();
    next_checkpoint(&authenticated, Some(&checkpoint)).unwrap();
    let mut old_header = o.header.clone();
    old_header.revision -= 1;
    let old = seal_index(old_header, &data, &root(), &id).unwrap();
    assert!(next_checkpoint(&old, Some(&checkpoint)).is_err());
    let fork = seal_index(
        o.header.clone(),
        &IndexData { entries: vec![] },
        &root(),
        &id,
    )
    .unwrap();
    assert!(next_checkpoint(&fork, Some(&checkpoint)).is_err());
    data.entries.push(data.entries[0].clone());
    assert!(validate_index(&o.header, &data).is_err());
    data.entries.truncate(1);
    data.entries[0].seq = 129;
    assert!(validate_index(&o.header, &data).is_err());
    data.entries = vec![data.entries[0].clone(); 129];
    assert!(validate_index(&o.header, &data).is_err());
    let ack = object("ack");
    let c = context(&ack);
    assert!(open_ack(&wire(&ack), &c, &root(), now, 3, 10).is_err());
    assert!(open_ack(&wire(&ack), &c, &root(), now, 0, 1).is_err());
    open_ack(&wire(&ack), &c, &root(), now, 2, 2).unwrap();
    assert!(seal_ack(
        ack.header.clone(),
        &AckData {
            from_seq: 3,
            through_seq: 2
        },
        &root(),
        &id
    )
    .is_err());
    let later = seal_ack(
        ack.header,
        &AckData {
            from_seq: 9,
            through_seq: 10,
        },
        &root(),
        &id,
    )
    .unwrap();
    assert_eq!(
        open_ack(&wire(&later), &context(&later), &root(), now, 2, 10)
            .unwrap()
            .1
            .from_seq,
        9
    );
}

#[test]
fn domain_separated_device_cipher_and_epoch_content_keys() {
    let o = object("event");
    let v = vector();
    let text = v["text"].as_str().unwrap();
    let mut other = o.header.clone();
    other.device_id = object("ack").header.object_id;
    let original = event_data(&o.header, text, 3, &root()).unwrap();
    assert_eq!(
        event_data(&other, text, 3, &root()).unwrap().content_mac,
        original.content_mac
    );
    assert_ne!(
        *derive(&root(), &o.header, "cipher").unwrap(),
        *derive(&root(), &other, "cipher").unwrap()
    );
    other.key_version = 2;
    assert_ne!(
        event_data(&other, text, 3, &root()).unwrap().content_mac,
        original.content_mac
    );
}
