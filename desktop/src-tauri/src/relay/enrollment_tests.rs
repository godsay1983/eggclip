use super::*;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::{rustls, TlsAcceptor};

#[tokio::test]
async fn enrollment_tls_request_approval_delivery_retry_and_cleanup() {
    let rcgen::CertifiedKey { cert, key_pair } =
        rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let tls = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key_pair.serialize_der()).into(),
        )
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let http = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .add_root_certificate(reqwest::Certificate::from_der(cert.der()).unwrap())
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let server = tokio::spawn(async move {
        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let mut objects: HashMap<String, Vec<u8>> = HashMap::new();
        let mut deliveries = Vec::new();
        for _ in 0..10 {
            let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut stream = acceptor.accept(stream).await.unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0; 4096];
            let header_end = loop {
                let n = stream.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buffer[..n]);
                if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
                assert!(bytes.len() <= 16384);
            };
            let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
            let lower = headers.to_ascii_lowercase();
            let length: usize = lower
                .lines()
                .find_map(|s| s.strip_prefix("content-length: "))
                .unwrap_or("0")
                .trim()
                .parse()
                .unwrap();
            assert!(length <= MAX_JOIN_BYTES);
            while bytes.len() - header_end < length {
                let n = stream.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buffer[..n]);
            }
            let parts: Vec<_> = headers.lines().next().unwrap().split(' ').collect();
            let method = parts[0];
            let path = parts[1].split('?').next().unwrap().to_string();
            let request_body = bytes[header_end..].to_vec();
            assert!(!String::from_utf8_lossy(&request_body).contains("syntheticSK"));
            if !lower.contains("authorization:") {
                assert!(parts[1].contains("X-Amz-Signature="));
                assert!(parts[1].contains("X-Amz-Credential="));
                assert!(
                    (method == "PUT" && path.ends_with("/request"))
                        || (method == "GET" && path.ends_with("/response"))
                );
            }
            let mut body = Vec::new();
            let status = match method {
                "PUT" if lower.contains("if-none-match: *") && objects.contains_key(&path) => 412,
                "PUT" => {
                    objects.insert(path.clone(), request_body.clone());
                    if path.ends_with("/response") {
                        deliveries.push(request_body);
                        if deliveries.len() == 1 {
                            stream.shutdown().await.unwrap();
                            continue;
                        }
                    }
                    200
                }
                "DELETE" => {
                    objects.remove(&path);
                    204
                }
                "GET" => match objects.get(&path) {
                    Some(v) => {
                        body = v.clone();
                        200
                    }
                    None => 404,
                },
                _ => panic!("unexpected enrollment operation"),
            };
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            stream.write_all(&body).await.unwrap();
            stream.shutdown().await.unwrap();
        }
        assert!(objects.is_empty());
        assert_eq!(deliveries.len(), 2);
        assert_eq!(deliveries[0], deliveries[1]);
    });
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/bootstrap.json"
    ))
    .unwrap();
    let mut grant: JoinGrant = serde_json::from_value(v["grant"].clone()).unwrap();
    grant.config.endpoint = format!("https://localhost:{port}");
    let now = v["invitation"]["createdAt"].as_u64().unwrap();
    let owner_identity = Ed25519Identity::from_seed(
        bootstrap::fixed(v["keys"]["ownerSeed"].as_str().unwrap()).unwrap(),
    );
    let client_identity = Ed25519Identity::from_seed(
        bootstrap::fixed(v["keys"]["clientSeed"].as_str().unwrap()).unwrap(),
    );
    let db = crate::storage::open_in_memory_database().unwrap();
    let mut owner = OwnerEnrollment::start(
        grant,
        v["invitation"]["spaceId"].as_str().unwrap().into(),
        v["invitation"]["ownerId"].as_str().unwrap().into(),
        owner_identity,
        1,
        &db,
        now,
    )
    .unwrap();
    owner.client.use_test_http(http.clone());
    let uri = owner.invitation_string(now).unwrap();
    let decoded = bootstrap_transport::parse_invitation_string(&uri, now).unwrap();
    assert!(decoded.request_url.contains("syntheticAK"));
    assert!(!serde_json::to_string(&decoded)
        .unwrap()
        .contains("syntheticSK"));
    let mut joiner = JoiningEnrollment::from_string(
        &uri,
        v["request"]["clientId"].as_str().unwrap().into(),
        &client_identity,
        now,
    )
    .unwrap();
    joiner.transport = BootstrapTransport::for_test(http);
    assert!(owner.poll_request(|| now).await.unwrap().is_none());
    joiner.submit(|| now).await.unwrap();
    assert_eq!(joiner.submit(|| now).await, Err("conflict"));
    assert!(joiner.poll_grant(|| now).await.unwrap().is_none());
    let request = owner.poll_request(|| now).await.unwrap().unwrap();
    let (code, binding) = owner.confirmation(&request, now).unwrap();
    assert_eq!(code, joiner.confirmation_code(now).unwrap());
    assert_eq!(
        owner
            .approve_and_deliver(&request, "", 1, &db, || now)
            .await,
        Err("confirmation")
    );
    assert_eq!(
        owner
            .approve_and_deliver(&request, &binding, 1, &db, || now)
            .await,
        Err("network")
    );
    owner
        .approve_and_deliver(&request, &binding, 1, &db, || now)
        .await
        .unwrap();
    let received = joiner.poll_grant(|| now).await.unwrap().unwrap();
    assert_eq!(received.secret_key, "syntheticSK");
    assert_eq!(received.space_key, v["grant"]["spaceKey"].as_str().unwrap());
    assert_eq!(owner.cancel(&db).await, Err("consumed"));
    owner.cleanup().await.unwrap();
    server.await.unwrap();
}
