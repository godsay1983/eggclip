use super::*;
fn vector() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/rotation.json"
    ))
    .unwrap()
}
#[test]
fn node_rust_exact_registration_key_packet_and_head() {
    let v = vector();
    let head: Membership = serde_json::from_value(v["head"].clone()).unwrap();
    let owner: TrustedPeer = serde_json::from_value(v["owner"].clone()).unwrap();
    let peer: TrustedPeer = serde_json::from_value(v["client"].clone()).unwrap();
    let owner_key =
        Ed25519Identity::from_seed(fixed(v["keys"]["ownerSeed"].as_str().unwrap()).unwrap());
    let client_key =
        Ed25519Identity::from_seed(fixed(v["keys"]["clientSeed"].as_str().unwrap()).unwrap());
    let secret = X25519Secret::from_private_key(
        fixed(v["keys"]["clientPrivate"].as_str().unwrap()).unwrap(),
    );
    let request = Registration::open(&json(&v["registration"]).unwrap(), &head, &peer).unwrap();
    assert_eq!(
        serde_json::to_value(request.clone().sign(&client_key).unwrap()).unwrap(),
        v["registration"]
    );
    assert!(open_head(&json(&head).unwrap(), &head.space_id, &owner, 1, None).is_ok());
    let packet = seal(
        &head,
        &request,
        &fixed(v["keys"]["root"].as_str().unwrap()).unwrap(),
        &owner_key,
        &X25519Secret::from_private_key(
            fixed(v["keys"]["ephemeralPrivate"].as_str().unwrap()).unwrap(),
        ),
        [46; 12],
    )
    .unwrap();
    assert_eq!(serde_json::to_value(&packet).unwrap(), v["packet"]);
    let verified = KeyPacket::verify(&json(&packet).unwrap(), &head, &owner, &request).unwrap();
    assert_eq!(
        *verified.open(&secret).unwrap(),
        fixed::<32>(v["keys"]["root"].as_str().unwrap()).unwrap()
    );
    assert!(verified
        .open(&X25519Secret::from_private_key([99; 32]))
        .is_err());
    let mut tampered = packet.clone();
    tampered.tag = crypto::encode_base64url(&[0; 16]);
    assert!(KeyPacket::verify(&json(&tampered).unwrap(), &head, &owner, &request).is_err());
    let mut removed = head.clone();
    removed.key_version = 3;
    removed.members.retain(|m| m != &peer);
    removed = removed.sign(&owner_key).unwrap();
    assert!(open_head(
        &json(&removed).unwrap(),
        &head.space_id,
        &owner,
        2,
        Some(&head)
    )
    .is_ok());
    assert_eq!(
        open_head(
            &json(&head).unwrap(),
            &head.space_id,
            &owner,
            1,
            Some(&removed)
        )
        .err(),
        Some("rollback")
    );
    assert!(Registration::open(&json(&request).unwrap(), &removed, &peer).is_err());
    assert_eq!(
        seal(&removed, &request, &[45; 32], &owner_key, &secret, [1; 12]).err(),
        Some("revoked")
    );
    let mut rebound = request.clone();
    rebound.recipient_key = crypto::encode_base64url(&[66; 32]);
    assert!(Registration::open(&json(&rebound).unwrap(), &head, &peer).is_err());
    assert!(KeyPacket::verify(&json(&packet).unwrap(), &head, &owner, &rebound).is_err());
}
