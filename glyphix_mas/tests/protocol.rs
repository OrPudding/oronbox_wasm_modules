use super::*;

fn response(s: &mut Session, id: u8, body: &[u8]) -> Option<Output> {
    let mut frame = Link::default().reply(id, body)?;
    as_incoming(&mut frame);
    s.receive(&frame, &V::Null)
}

fn as_incoming(frame: &mut [u8]) {
    frame.swap(6, 7);
    let n = frame.len() - 3;
    let crc = frame::crc(&frame[1..n]);
    frame[n..n + 2].copy_from_slice(&crc.to_be_bytes());
}
#[test]
fn first_valid_inventory_wins_and_late_packets_cannot_redirect_writes() {
    let mut s = Session {
        version: 2006006,
        ..Default::default()
    };
    let request = json!({"op":"inventory","token":1});
    let first = s.run(request, &[]).unwrap().1;
    let second = s
        .run(json!({"op":"inventory","token":1,"retry":true}), &[])
        .unwrap()
        .1;
    assert_eq!((first[9], second[9]), (20, 16));
    let result = response(
        &mut s,
        second[8],
        br#"[{"id":"z","version":"1"},{"id":"a","version":"2"}]"#,
    )
    .unwrap()
    .0;
    assert_eq!(result["result"][0]["name"], "z");
    assert!(response(&mut s, first[8], b"[]").is_none());
    assert_eq!(
        s.run(json!({"op":"app_launch","path":"z","token":2}), &[])
            .unwrap()
            .1[9],
        16
    );
    assert!(apps::inventory(br#"[{"id":"a","version":"1"},{"id":"a","version":"2"}]"#).is_none());
}
#[test]
fn fetch_reassembles_in_order_with_and_without_gzip() {
    use std::io::Read;
    let body: Vec<_> = (0..48000).map(|i| i as u8).collect();
    for version in [0, 2006006] {
        let mut fetch = network::Outgoing::new(
            &json!({"op":"fetch","task":"app-fetch-task-1","status":200,"headers":"{}"}),
            &body,
            version,
            1,
        )
        .unwrap();
        let mut bytes = vec![];
        loop {
            let (part, last) = fetch.next().unwrap();
            assert!(part.len() + 32 <= LIMIT);
            let v = ubjson::decode(&part).unwrap();
            let content = &v["body"]["content"];
            bytes.extend(ubjson::bytes(&content["msg"]).unwrap());
            assert_eq!(content["index"], bytes.len());
            assert_eq!(content["timestamp"], 1);
            if last {
                break;
            }
        }
        if version != 0 {
            let mut decoded = vec![];
            flate2::read::GzDecoder::new(&bytes[..])
                .read_to_end(&mut decoded)
                .unwrap();
            bytes = decoded;
        }
        let n = u16::from_be_bytes([bytes[0], bytes[1]]) as usize;
        assert_eq!(bytes[2 + n..], body);
    }
}

#[test]
fn hmac_matches_rfc4231_without_plaintext_fallback() {
    let mut body = b"mas_hmac\0\x01".to_vec();
    body.extend(
        ubjson::object(
            &[
                ("text", &"Hi There".into()),
                ("algorithm", &"sha256".into()),
            ],
            Some(("key", &[11; 20])),
        )
        .unwrap(),
    );
    let request = |version| {
        network::incoming(
            &mut Default::default(),
            &mut Link::default(),
            Frame {
                id: 32,
                flag: NORMAL,
                body: &body,
            },
            true,
            version,
            &V::Null,
        )
        .unwrap()
    };
    let (_, reply) = request(2_005_004);
    let data = ubjson::decode(&reply[10..reply.len() - 3]).unwrap();
    assert_eq!(data["len"], 32);
    assert_eq!(
        ubjson::bytes(&data["sign"]).unwrap(),
        [
            0xb0, 0x34, 0x4c, 0x61, 0xd8, 0xdb, 0x38, 0x53, 0x5c, 0xa8, 0xaf, 0xce, 0xaf, 0x0b,
            0xf1, 0x2b, 0x88, 0x1d, 0xc2, 0x00, 0xc9, 0x83, 0x3d, 0xa7, 0x26, 0xe9, 0x37, 0x6c,
            0x2e, 0x32, 0xcf, 0xf7
        ]
    );
    assert!(request(2_005_005).1.is_empty());
    let binary_algorithm = ubjson::object(
        &[
            ("key", &"\x0b".repeat(20).into()),
            ("text", &"Hi There".into()),
        ],
        Some(("algorithm", b"sha256")),
    )
    .unwrap();
    assert_eq!(
        digest::hmac_reply(&binary_algorithm).unwrap(),
        reply[10..reply.len() - 3]
    );
}

#[test]
fn caller_key_verification_rejects_changed_message_and_wrong_padding() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use rand_chacha::ChaCha20Rng;
    use rsa::{
        pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding},
        rand_core::SeedableRng,
        RsaPrivateKey,
    };
    let mut rng = ChaCha20Rng::from_seed([43; 32]);
    let private = RsaPrivateKey::new(&mut rng, 2048).unwrap();
    let pem = private.to_pkcs8_pem(LineEnding::LF).unwrap();
    let public = private
        .to_public_key()
        .to_public_key_pem(LineEnding::LF)
        .unwrap();
    let mut p = json!({"op":"rsa","method":"sign","algorithm":"RSA_SHA256","key":pem.as_str(),"seed":STANDARD.encode([9;32])});
    let mut s = Session::default();
    let message = b"offline\0test";
    let signature = s.run(p.clone(), message).unwrap().0;
    let args = ubjson::object(
        &[("key", &p["key"]), ("algorithm", &"".into())],
        Some(("text", message)),
    )
    .unwrap();
    let mut request = Link::default()
        .request(1, "sign", "mas_cipher_sign", ALTERNATE, &args)
        .unwrap();
    request[8] = 37;
    as_incoming(&mut request);
    let receive = json!({"op":"receive","seed":p["seed"]});
    s.version = 2_005_004;
    assert_eq!(
        s.receive(&request, &V::Null).unwrap().0["needsEntropy"],
        true
    );
    let reply = s.run(receive.clone(), &request).unwrap().1;
    assert_eq!(reply[8..10], [37, REPLY]);
    assert_eq!(
        ubjson::decode(&reply[10..reply.len() - 3]).unwrap()["sign"],
        signature["value"]
    );
    s.version = 2_005_005;
    assert!(s.run(receive.clone(), &request).unwrap().1.is_empty());
    let payload = digest::unwrap_args(&args).unwrap();
    let mut packet = Link::default()
        .request(2, "sign", "mas_cipher_sign", NORMAL, &payload)
        .unwrap();
    as_incoming(&mut packet);
    let response = s.run(receive, &packet).unwrap().1;
    assert_eq!(response[10..response.len() - 3], reply[10..reply.len() - 3]);
    p["method"] = "verify".into();
    p["key"] = public.into();
    p["signature"] = signature["value"].clone();
    assert_eq!(s.run(p.clone(), message).unwrap().0["value"], true);
    assert_eq!(s.run(p.clone(), b"changed").unwrap().0["value"], false);
    let verify_key = p["key"].clone();
    for algorithm in [
        "SHA256withRSA",
        "SHA512withRSA",
        "SHA1withRSA",
        "MD5withRSA",
    ] {
        p["method"] = "sign".into();
        p["algorithm"] = algorithm.into();
        p["key"] = pem.as_str().into();
        let signed = s.run(p.clone(), message).unwrap().0;
        p["method"] = "verify".into();
        p["key"] = verify_key.clone();
        p["signature"] = signed["value"].clone();
        assert_eq!(s.run(p.clone(), message).unwrap().0["value"], true);
        assert_eq!(s.run(p.clone(), b"changed").unwrap().0["value"], false);
    }
    p["method"] = "rsa".into();
    p["action"] = "encrypt".into();
    assert!(s.run(p.clone(), message).is_none());
    p["transformation"] = "RSA/ECB/OAEPWithSHA-256AndMGF1Padding".into();
    let encrypted = s.run(p.clone(), message).unwrap().0;
    let mut data = STANDARD
        .decode(encrypted["value"].as_str().unwrap())
        .unwrap();
    p["key"] = pem.as_str().into();
    p["action"] = "decrypt".into();
    assert_eq!(s.run(p.clone(), &data).unwrap().1, message);
    let public_key = verify_key.clone();
    for transformation in [
        "RSA/ECB/PKCS_v15andMGF1Padding",
        "RSA/ECB/OAEPwithMD5andMGF1Padding",
        "RSA/ECB/OAEPwithSHA-1andMGF1Padding",
    ] {
        p["transformation"] = transformation.into();
        p["method"] = "rsa".into();
        p["action"] = "encrypt".into();
        p["key"] = public_key.clone();
        let encrypted = s.run(p.clone(), message).unwrap().0;
        let bytes = STANDARD
            .decode(encrypted["value"].as_str().unwrap())
            .unwrap();
        p["action"] = "decrypt".into();
        p["key"] = pem.as_str().into();
        assert_eq!(s.run(p.clone(), &bytes).unwrap().1, message);
    }
    p["transformation"] = "RSA/ECB/OAEPWithSHA-256AndMGF1Padding".into();
    data[0] ^= 1;
    assert!(s.run(p, &data).is_none());
}
