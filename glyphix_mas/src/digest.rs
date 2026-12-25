use crate::{ubjson, Output, V};
use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, Mac};
use md5::Md5;
use serde_json::json;
use sha1::Sha1;
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};

pub fn execute(v: &V, data: &[u8]) -> Option<Output> {
    let method = v["method"].as_str()?;
    if method == "base64Decode" {
        return Some((json!({}), STANDARD.decode(data).ok()?));
    }
    if method == "base64Encode" {
        return Some((json!({"value":STANDARD.encode(data)}), vec![]));
    }
    let algorithm = v["algorithm"].as_str()?.to_ascii_lowercase();
    let result = match method {
        "hash" => match algorithm.as_str() {
            "md5" => Md5::digest(data).to_vec(),
            "sha1" => Sha1::digest(data).to_vec(),
            "sha224" => Sha224::digest(data).to_vec(),
            "sha256" => Sha256::digest(data).to_vec(),
            "sha384" => Sha384::digest(data).to_vec(),
            "sha512" => Sha512::digest(data).to_vec(),
            _ => return None,
        },
        "hmac" => hmac(&algorithm, &STANDARD.decode(v["key"].as_str()?).ok()?, data)?,
        _ => return None,
    };
    let value = match v["encode"].as_str().unwrap_or("arraybuffer") {
        "hex" => result
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        "base64" => STANDARD.encode(result),
        "arraybuffer" => return Some((json!({}), result.to_vec())),
        _ => return None,
    };
    Some((json!({"value":value}), vec![]))
}

fn hmac(algorithm: &str, key: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    macro_rules! calculate {
        ($digest:ty) => {{
            let mut mac = Hmac::<$digest>::new_from_slice(key).ok()?;
            mac.update(data);
            Some(mac.finalize().into_bytes().to_vec())
        }};
    }
    match algorithm.to_ascii_lowercase().as_str() {
        "md5" => calculate!(Md5),
        "sha1" => calculate!(Sha1),
        "sha224" => calculate!(Sha224),
        "" | "sha256" => calculate!(Sha256),
        "sha384" => calculate!(Sha384),
        "sha512" => calculate!(Sha512),
        _ => None,
    }
}

pub fn unwrap_args(raw: &[u8]) -> Option<Vec<u8>> {
    use rand_chacha::ChaCha20Rng;
    use rsa::rand_core::{RngCore, SeedableRng};

    // MAS wire encoding state, independent of the request's signing key.
    let key: [u8; 32] = [
        122, 44, 243, 65, 149, 110, 19, 185, 141, 34, 71, 196, 111, 129, 160, 62, 89, 29, 116, 178,
        199, 74, 229, 22, 56, 155, 208, 98, 255, 33, 138, 76,
    ];
    let nonce: [u8; 12] = [211, 80, 158, 114, 27, 108, 248, 3, 174, 69, 201, 127];
    let counter = 1u32;
    counter.checked_add(u32::try_from(raw.len().checked_sub(1)? / 64).ok()?)?;
    // rand_chacha exposes the first nonce word as the high half of the counter.
    let mut cipher = ChaCha20Rng::from_seed(key);
    cipher.set_stream(u64::from_le_bytes(nonce[4..].try_into().ok()?));
    let high = u32::from_le_bytes(nonce[..4].try_into().ok()?);
    cipher.set_word_pos(((u128::from(high) << 32) | u128::from(counter)) * 16);
    let mut bytes = vec![0; raw.len()];
    cipher.fill_bytes(&mut bytes);
    for (byte, input) in bytes.iter_mut().zip(raw) {
        *byte ^= input;
    }
    Some(bytes)
}

pub fn hmac_reply(raw: &[u8]) -> Option<Vec<u8>> {
    let p = ubjson::decode(raw)?;
    let binary;
    let algorithm = match p["algorithm"].as_str() {
        Some(s) => s,
        None => {
            binary = ubjson::bytes(&p["algorithm"])?;
            std::str::from_utf8(&binary).ok()?
        }
    };
    let field = |v: &V| match v.as_str() {
        Some(s) => Some(s.as_bytes().to_vec()),
        None => ubjson::bytes(v),
    };
    let tag = hmac(algorithm, &field(&p["key"])?, &field(&p["text"])?)?;
    ubjson::object(&[("len", &tag.len().into())], Some(("sign", &tag)))
}
