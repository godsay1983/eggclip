//! Bounded transport framing only; the reconstructed invitation follows the unchanged secure join protocol.
use super::bootstrap::JoinResult;
pub fn frames(text: &str, id: &str) -> JoinResult<Vec<String>> {
    if !text.is_ascii()
        || text.len() > 12000
        || !text.starts_with("eggclip-s3://join/")
        || uuid::Uuid::parse_str(id).is_err()
    {
        return Err("invalid");
    }
    let count = text.len().div_ceil(900);
    Ok(text
        .as_bytes()
        .chunks(900)
        .enumerate()
        .map(|(i, c)| {
            format!(
                "eggclip-s3-qr:1:{id}:{i}:{count}:{}",
                String::from_utf8_lossy(c)
            )
        })
        .collect())
}
pub fn images(text: &str, id: &str) -> JoinResult<Vec<String>> {
    frames(text, id)?
        .into_iter()
        .map(|s| {
            let qr = qrcode::QrCode::with_error_correction_level(s.as_bytes(), qrcode::EcLevel::M)
                .map_err(|_| "capacity")?;
            let svg = qr
                .render::<qrcode::render::svg::Color>()
                .min_dimensions(640, 640)
                .quiet_zone(true)
                .build();
            use base64::Engine;
            Ok(format!(
                "data:image/svg+xml;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(svg)
            ))
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_shared_arkts_framing_vector() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../../../../protocol/test-vectors/s3/qr.json"))
                .unwrap();
        assert_eq!(
            serde_json::to_value(
                frames(v["text"].as_str().unwrap(), v["id"].as_str().unwrap()).unwrap()
            )
            .unwrap(),
            v["frames"]
        );
    }
    #[test]
    fn long_invitation_frames_preserve_every_byte() {
        let text = format!("eggclip-s3://join/{}", "A".repeat(11970));
        let id = "00000000-0000-4000-8000-000000000001";
        let values = frames(&text, id).unwrap();
        assert!(values.len() <= 14);
        assert!(values.iter().all(|v| v.len() < 1000));
        let restored = values
            .iter()
            .map(|v| v.splitn(6, ':').nth(5).unwrap())
            .collect::<String>();
        assert_eq!(restored, text);
        assert_eq!(images(&text, id).unwrap().len(), values.len());
    }
}
