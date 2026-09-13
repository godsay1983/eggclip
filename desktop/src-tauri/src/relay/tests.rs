use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn creds() -> Credentials {
    Credentials::new("synthetic".into(), "synthetic".into()).unwrap()
}
fn config() -> S3RelayConfig {
    S3RelayConfig {
        schema_version: 1,
        endpoint: "https://s3.example.com".into(),
        region: "us-east-1".into(),
        bucket: "clip-test".into(),
        prefix: "eggclip/".into(),
        path_style: true,
    }
}

#[test]
fn aws_official_vectors_match() {
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/signing.json"
    ))
    .unwrap();
    let c = Credentials::new(
        v["accessKey"].as_str().unwrap().into(),
        v["secretKey"].as_str().unwrap().into(),
    )
    .unwrap();
    let region = v["region"].as_str().unwrap();
    let date = v["date"].as_str().unwrap();
    let host = v["host"].as_str().unwrap();
    for case in v["cases"].as_array().unwrap() {
        let mut headers: BTreeMap<String, String> =
            serde_json::from_value(case["headers"].clone()).unwrap();
        headers.insert("host".into(), host.into());
        signing::sign(
            &c,
            region,
            date,
            case["method"].as_str().unwrap(),
            case["path"].as_str().unwrap(),
            case["query"].as_str().unwrap(),
            &mut headers,
            case["body"].as_str().unwrap().as_bytes(),
        )
        .unwrap();
        assert!(headers["authorization"].ends_with(case["signature"].as_str().unwrap()));
    }
    let p = &v["presign"];
    let url = signing::presign(
        &c,
        region,
        date,
        "GET",
        host,
        p["path"].as_str().unwrap(),
        86400,
    )
    .unwrap();
    assert!(url.contains(p["signature"].as_str().unwrap()));
}

#[test]
fn listing_vectors_match_harmony() {
    let vectors: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../protocol/test-vectors/s3/listing.json"
    ))
    .unwrap();
    for v in vectors.as_array().unwrap() {
        let result = parse_list(
            v["xml"].as_str().unwrap().as_bytes(),
            "eggclip/",
            v["previous"].as_str(),
        );
        assert_eq!(result.is_ok(), v["ok"].as_bool().unwrap(), "{}", v["name"]);
        if let Ok(page) = result {
            assert_eq!(serde_json::to_value(page.keys).unwrap(), v["keys"]);
            assert_eq!(serde_json::to_value(page.next_token).unwrap(), v["token"]);
        }
    }
}

#[test]
fn limits_scoping_and_canonical_targets() {
    let mut cfg = config();
    cfg.endpoint = "https://S3.EXAMPLE.COM:443/".into();
    let client = S3Client::new(cfg.clone(), creds()).unwrap();
    assert_eq!(
        client.target(Some("eggclip/a.json")).unwrap(),
        ("s3.example.com".into(), "/clip-test/eggclip/a.json".into())
    );
    for key in [
        "eggclip/../a",
        "todo/a",
        "eggclip/",
        "eggclip/a%2f",
        "eggclip//a",
        "eggclip/中",
    ] {
        assert!(client.target(Some(key)).is_err());
    }
    for method in ["DELETE", "HEAD", "POST"] {
        assert!(client.invitation_url("eggclip/a", method, 300).is_err());
    }
    assert!(client.invitation_url("eggclip/a", "GET", 301).is_err());
    assert!(client.invitation_url("eggclip/a", "PUT", 300).is_ok());
    cfg.path_style = false;
    assert_eq!(
        S3Client::new(cfg.clone(), creds())
            .unwrap()
            .target(None)
            .unwrap()
            .0,
        "clip-test.s3.example.com"
    );
    cfg.endpoint = "https://127.0.0.1/".into();
    assert!(S3Client::new(cfg, creds()).is_err());
    assert!(validate_etag("x\r\nAuthorization:y").is_err());
    assert!(validate_token(&"a".repeat(2049)).is_err());
    assert_eq!(
        signing::query(&[("continuation-token".into(), "a+/= &!".into())]),
        "continuation-token=a%2B%2F%3D%20%26%21"
    );
    let xml = format!(
        "<ListBucketResult><IsTruncated>false</IsTruncated>{}</ListBucketResult>",
        (0..101)
            .map(|i| format!("<Contents><Key>eggclip/{i}</Key></Contents>"))
            .collect::<String>()
    );
    assert!(matches!(
        parse_list(xml.as_bytes(), "eggclip/", None),
        Err(RelayError::TooLarge)
    ));
}

struct Step {
    method: &'static str,
    path: &'static str,
    condition: Option<&'static str>,
    response: String,
    delay_ms: u64,
}

#[tokio::test]
async fn settings_probe_checks_permissions_and_deletes_only_its_probe() {
    let path = "/clip-test/eggclip/probes/test";
    let mut put = step("PUT", path, 200, "", "");
    put.condition = Some("if-none-match: *");
    let (client, server) = fixture(
        vec![
            put,
            step("HEAD", path, 200, "", ""),
            step("GET", path, 200, "EggClip storage permission probe v1", ""),
            step(
                "GET",
                "/clip-test/?list-type=2&max-keys=100&prefix=eggclip%2F",
                200,
                "<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>",
                "",
            ),
            step("DELETE", path, 204, "", ""),
        ],
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(
        crate::relay::settings::probe_at(&client, "eggclip/probes/test").await,
        Ok(())
    );
    server.await.unwrap();
}

#[tokio::test]
async fn settings_probe_cleans_after_read_failure_and_reports_cleanup_failure() {
    let path = "/clip-test/eggclip/probes/test";
    for (delete_status, expected) in [(204, "unauthorized"), (403, "cleanup")] {
        let (client, server) = fixture(
            vec![
                step("PUT", path, 200, "", ""),
                step("HEAD", path, 403, "private error", ""),
                step("DELETE", path, delete_status, "", ""),
            ],
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(
            crate::relay::settings::probe_at(&client, "eggclip/probes/test").await,
            Err(expected)
        );
        server.await.unwrap();
    }
}

#[tokio::test]
async fn settings_probe_does_not_delete_after_a_definite_put_rejection() {
    for (status, expected) in [(403, "unauthorized"), (412, "conflict")] {
        let (client, server) = fixture(
            vec![step(
                "PUT",
                "/clip-test/eggclip/probes/test",
                status,
                "",
                "",
            )],
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(
            crate::relay::settings::probe_at(&client, "eggclip/probes/test").await,
            Err(expected)
        );
        server.await.unwrap();
    }
}
fn step(method: &'static str, path: &'static str, status: u16, body: &str, headers: &str) -> Step {
    Step { method, path, condition: None, response: format!("HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}", body.len()), delay_ms: 0 }
}

// Ephemeral TLS fixture, no committed private key, no real bucket/credentials.
async fn fixture(steps: Vec<Step>, deadline: Duration) -> (S3Client, tokio::task::JoinHandle<()>) {
    use tokio_rustls::{rustls, TlsAcceptor};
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
    let mut cfg = config();
    cfg.endpoint = format!("https://localhost:{port}");
    let mut client = S3Client::new(cfg, creds()).unwrap();
    client.http = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .add_root_certificate(reqwest::Certificate::from_der(cert.der()).unwrap())
        .timeout(deadline)
        .build()
        .unwrap();
    let handle = tokio::spawn(async move {
        let acceptor = TlsAcceptor::from(std::sync::Arc::new(tls));
        for step in steps {
            let (stream, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let Ok(mut stream) = acceptor.accept(stream).await else {
                return;
            };
            let mut bytes = Vec::new();
            let mut buf = [0; 4096];
            let header_end = loop {
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buf[..n]);
                if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
                assert!(bytes.len() < 16384);
            };
            let header = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
            assert!(header.starts_with(&format!("{} {} HTTP/1.1", step.method, step.path)));
            let lower = header.to_ascii_lowercase();
            assert!(lower.contains("authorization: aws4-hmac-sha256"));
            if let Some(condition) = step.condition {
                assert!(lower.contains(condition));
            }
            let len: usize = lower
                .lines()
                .find_map(|s| s.strip_prefix("content-length: "))
                .unwrap_or("0")
                .trim()
                .parse()
                .unwrap();
            while bytes.len() - header_end < len {
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buf[..n]);
            }
            assert!(lower.contains(&format!(
                "x-amz-content-sha256: {}",
                signing::hash(&bytes[header_end..])
            )));
            tokio::time::sleep(Duration::from_millis(step.delay_ms)).await;
            let _ = stream.write_all(step.response.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    (client, handle)
}

#[tokio::test]
async fn tls_fixture_crud_conditional_write_and_pagination() {
    let path = "/clip-test/eggclip/a";
    let mut put = step("PUT", path, 200, "", "ETag: \"v1\"\r\n");
    put.condition = Some("if-none-match: *");
    let mut conflict = step("PUT", path, 412, "secret must not escape", "");
    conflict.condition = Some("if-match: \"old\"");
    let steps = vec![put, step("GET", path, 200, "ciphertext", "ETag: \"v1\"\r\n"),
        step("HEAD", path, 200, "", "ETag: \"v1\"\r\n"), conflict,
        step("GET", path, 304, "", ""),
        step("GET", "/clip-test/?list-type=2&max-keys=100&prefix=eggclip%2F", 200, "<ListBucketResult><IsTruncated>true</IsTruncated><Contents><Key>eggclip/a</Key></Contents><NextContinuationToken>a+/=</NextContinuationToken></ListBucketResult>", ""),
        step("GET", "/clip-test/?continuation-token=a%2B%2F%3D&list-type=2&max-keys=100&prefix=eggclip%2F", 200, "<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>", ""),
        step("DELETE", path, 204, "", ""), step("GET", path, 404, "secret", "")];
    let (c, server) = fixture(steps, Duration::from_secs(3)).await;
    assert_eq!(
        c.put(
            "eggclip/a",
            b"ciphertext".to_vec(),
            Condition::NotMatch("*".into())
        )
        .await
        .unwrap()
        .etag
        .as_deref(),
        Some("\"v1\"")
    );
    assert_eq!(
        c.get("eggclip/a", Condition::None).await.unwrap().body,
        b"ciphertext"
    );
    assert_eq!(c.head("eggclip/a").await.unwrap().status, 200);
    assert!(matches!(
        c.put("eggclip/a", vec![], Condition::Match("\"old\"".into()))
            .await,
        Err(RelayError::Conflict)
    ));
    assert_eq!(
        c.get("eggclip/a", Condition::NotMatch("\"v1\"".into()))
            .await
            .unwrap()
            .status,
        304
    );
    let page = c.list(None).await.unwrap();
    assert_eq!(page.keys, vec!["eggclip/a"]);
    assert!(c
        .list(page.next_token.as_deref())
        .await
        .unwrap()
        .keys
        .is_empty());
    assert_eq!(c.delete("eggclip/a").await.unwrap().status, 204);
    assert!(matches!(
        c.get("eggclip/a", Condition::None).await,
        Err(RelayError::NotFound)
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn tls_fixture_error_boundaries_no_redirect_or_automatic_retry() {
    for (status, expected) in [
        (403, RelayError::Unauthorized),
        (409, RelayError::Conflict),
        (429, RelayError::Throttled),
        (503, RelayError::Unavailable),
        (301, RelayError::Redirect),
        (418, RelayError::InvalidResponse),
    ] {
        let (c, server) = fixture(
            vec![step(
                "GET",
                "/clip-test/eggclip/a",
                status,
                "sensitive failure body",
                "Location: https://must-not-contact.example/\r\n",
            )],
            Duration::from_secs(3),
        )
        .await;
        assert!(matches!(c.get("eggclip/a", Condition::None).await, Err(e) if e == expected));
        server.await.unwrap();
    }
    let mut large = step("GET", "/clip-test/eggclip/a", 200, "", "");
    large.response =
        "HTTP/1.1 200 OK\r\nContent-Length: 1048577\r\nConnection: close\r\n\r\n".into();
    let (c, server) = fixture(vec![large], Duration::from_secs(3)).await;
    assert!(matches!(
        c.get("eggclip/a", Condition::None).await,
        Err(RelayError::TooLarge)
    ));
    server.await.unwrap();
    let mut slow = step("GET", "/clip-test/eggclip/a", 200, "", "");
    slow.delay_ms = 500;
    let (c, server) = fixture(vec![slow], Duration::from_millis(200)).await;
    assert!(matches!(
        c.get("eggclip/a", Condition::None).await,
        Err(RelayError::Timeout)
    ));
    server.await.unwrap();
    assert!(matches!(
        c.put("eggclip/a", vec![0; MAX_OBJECT_BYTES + 1], Condition::None)
            .await,
        Err(RelayError::TooLarge)
    ));
}

#[tokio::test]
async fn tls_verification_and_chunked_size_are_not_bypassed() {
    let (mut c, server) = fixture(
        vec![step("GET", "/clip-test/eggclip/a", 200, "", "")],
        Duration::from_secs(3),
    )
    .await;
    c.http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    assert!(matches!(
        c.get("eggclip/a", Condition::None).await,
        Err(RelayError::Network)
    ));
    server.await.unwrap();
    let mut chunked = step("GET", "/clip-test/eggclip/a", 200, "", "");
    chunked.response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n100001\r\n{}\r\n0\r\n\r\n", "x".repeat(MAX_OBJECT_BYTES + 1));
    let (c, server) = fixture(vec![chunked], Duration::from_secs(3)).await;
    assert!(matches!(
        c.get("eggclip/a", Condition::None).await,
        Err(RelayError::TooLarge)
    ));
    server.await.unwrap();
}
