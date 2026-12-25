use crate::{ubjson, Output, V};
use base64::{engine::general_purpose::STANDARD, Engine};
use md5::Md5;
use rand_chacha::ChaCha20Rng;
use rsa::{
    pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey},
    pkcs8::{DecodePrivateKey, DecodePublicKey},
    rand_core::SeedableRng,
    traits::PublicKeyParts,
    Oaep, Pkcs1v15Encrypt, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey,
};
use serde_json::json;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};

fn signature(algorithm: &str, data: &[u8]) -> Option<(Pkcs1v15Sign, Vec<u8>)> {
    Some(match algorithm {
        "RSA_SHA256" | "SHA256withRSA" => {
            (Pkcs1v15Sign::new::<Sha256>(), Sha256::digest(data).to_vec())
        }
        "SHA512withRSA" => (Pkcs1v15Sign::new::<Sha512>(), Sha512::digest(data).to_vec()),
        "SHA1withRSA" => (Pkcs1v15Sign::new::<Sha1>(), Sha1::digest(data).to_vec()),
        "MD5withRSA" => (Pkcs1v15Sign::new::<Md5>(), Md5::digest(data).to_vec()),
        _ => return None,
    })
}

pub fn execute(v: &V, data: &[u8]) -> Option<Output> {
    let key = v["key"].as_str()?.trim();
    if key.len() > 8192 {
        return None;
    }
    let padding = match v["transformation"]
        .as_str()
        .unwrap_or("")
        .rsplit('/')
        .next()?
        .to_ascii_lowercase()
        .as_str()
    {
        "pkcs_v15andmgf1padding" | "pkcs1padding" => 0,
        "oaepwithmd5andmgf1padding" => 1,
        "oaepwithsha-1andmgf1padding" => 2,
        "" | "oaepwithsha-256andmgf1padding" => 3,
        _ => -1,
    };
    let action = match v["method"].as_str()? {
        "sign" | "verify" => v["method"].as_str()?,
        "rsa" if v["transformation"].is_string() && padding >= 0 => match v["action"].as_str()? {
            a @ ("encrypt" | "decrypt") => a,
            _ => return None,
        },
        _ => return None,
    };
    let seed: [u8; 32] = STANDARD.decode(v["seed"].as_str()?).ok()?.try_into().ok()?;
    let mut rng = ChaCha20Rng::from_seed(seed);
    let bytes = match action {
        "sign" | "decrypt" => {
            let private = RsaPrivateKey::from_pkcs8_pem(key)
                .or_else(|_| RsaPrivateKey::from_pkcs1_pem(key))
                .ok()?;
            if !(2048..=4096).contains(&private.n().bits()) {
                return None;
            }
            if action == "sign" {
                let (padding, hash) = signature(v["algorithm"].as_str()?, data)?;
                private.sign_with_rng(&mut rng, padding, &hash).ok()?
            } else {
                match padding {
                    0 => private.decrypt_blinded(&mut rng, Pkcs1v15Encrypt, data),
                    1 => private.decrypt_blinded(&mut rng, Oaep::new::<Md5>(), data),
                    2 => private.decrypt_blinded(&mut rng, Oaep::new::<Sha1>(), data),
                    _ => private.decrypt_blinded(&mut rng, Oaep::new::<Sha256>(), data),
                }
                .ok()?
            }
        }
        "verify" | "encrypt" => {
            let public = RsaPublicKey::from_public_key_pem(key)
                .or_else(|_| RsaPublicKey::from_pkcs1_pem(key))
                .ok()?;
            if !(2048..=4096).contains(&public.n().bits()) {
                return None;
            }
            if action == "verify" {
                let signature = STANDARD.decode(v["signature"].as_str()?).ok()?;
                let (padding, hash) = self::signature(v["algorithm"].as_str()?, data)?;
                let valid = public.verify(padding, &hash, &signature).is_ok();
                return Some((json!({"value":valid}), vec![]));
            }
            match padding {
                0 => public.encrypt(&mut rng, Pkcs1v15Encrypt, data),
                1 => public.encrypt(&mut rng, Oaep::new::<Md5>(), data),
                2 => public.encrypt(&mut rng, Oaep::new::<Sha1>(), data),
                _ => public.encrypt(&mut rng, Oaep::new::<Sha256>(), data),
            }
            .ok()?
        }
        _ => return None,
    };
    if action == "decrypt" {
        return Some((json!({}), bytes));
    }
    Some((json!({"value":STANDARD.encode(bytes)}), vec![]))
}

pub fn plaintext_reply(method: &str, raw: &[u8], seed: &str) -> Option<Vec<u8>> {
    let mut p = ubjson::decode(raw)?;
    let text = p.get_mut("text")?.take();
    let binary;
    let data = match &text {
        V::String(s) if method == "mas_cipher_rsa" && p["action"] == "decrypt" => {
            binary = STANDARD.decode(s).ok()?;
            &binary[..]
        }
        V::String(s) => s.as_bytes(),
        V::Array(_) => {
            binary = ubjson::bytes(&text)?;
            &binary[..]
        }
        _ => return None,
    };
    p["method"] = match method {
        "mas_cipher_sign" | "mas_sign_rsa" => "sign",
        "mas_cipher_rsa" => "rsa",
        _ => return None,
    }
    .into();
    if p["algorithm"] == "" && method != "mas_cipher_rsa" {
        p["algorithm"] = "RSA_SHA256".into();
    }
    p["seed"] = seed.into();
    let (result, bytes) = execute(&p, data)?;
    if let Some(value) = result.get("value") {
        ubjson::object(&[("sign", value)], None)
    } else {
        ubjson::object(&[("sign", &String::from_utf8(bytes).ok()?.into())], None)
    }
}
