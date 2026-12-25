use crate::frame::LIMIT;
use serde_json::{json, Value as V};

fn field(out: &mut Vec<u8>, bytes: &[u8]) -> Option<()> {
    out.push(129);
    out.extend(u16::try_from(bytes.len()).ok()?.to_le_bytes());
    out.extend(bytes);
    Some(())
}
fn integer(out: &mut Vec<u8>, v: i32) {
    out.push(4);
    out.extend(v.to_le_bytes())
}
pub fn ffi(op: &str, v: &V, data: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![];
    field(&mut out, op.as_bytes())?;
    let text = |out: &mut Vec<u8>, k: &str| {
        let s = v[k].as_str()?;
        if s.is_empty() || s.contains('\0') || s.len() >= if op == "app_launch" { 256 } else { 128 }
        {
            return None;
        }
        field(out, format!("{s}\0").as_bytes())
    };
    let number = |k: &str| i32::try_from(v[k].as_i64()?).ok();
    let fd = |out: &mut Vec<u8>| {
        integer(out, number("fd")?);
        Some(())
    };
    match op {
        "svc_update_net_status" => integer(&mut out, v["online"].as_bool()? as i32),
        "open" => {
            let app = v["app"].as_str()?;
            if app.split('.').any(|s| {
                s.is_empty()
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            }) {
                return None;
            }
            field(
                &mut out,
                format!("pkg://{app}/assets/server.jsc\0").as_bytes(),
            )?;
            integer(&mut out, 0);
        }
        "lseek" => {
            fd(&mut out)?;
            integer(&mut out, 0);
            integer(&mut out, if v["end"] == true { 2 } else { 0 });
        }
        "read_by_offset" => {
            let size = number("length")?;
            let offset = number("offset")?;
            if !(1..=LIMIT as i32 - 21).contains(&size) || offset < 0 {
                return None;
            }
            fd(&mut out)?;
            integer(&mut out, offset);
            // Output-only buffers carry their capacity but no bytes.
            out.push(0xc1);
            out.extend((size as u16).to_le_bytes());
            integer(&mut out, size);
        }
        "prefix_open" => {
            text(&mut out, "directory")?;
            text(&mut out, "cache")?;
            integer(&mut out, 578)
        }
        "suffix_close" => {
            fd(&mut out)?;
            text(&mut out, "cache")?;
            text(&mut out, "path")?
        }
        "write_by_offset" => {
            if data.is_empty() || data.len() > LIMIT - 58 {
                return None;
            }
            fd(&mut out)?;
            integer(&mut out, number("offset")?);
            field(&mut out, data)?;
            integer(&mut out, data.len() as i32)
        }
        "close" => fd(&mut out)?,
        "rename" => {
            text(&mut out, "from")?;
            text(&mut out, "path")?
        }
        "user_app_install" | "user_app_uninstall" | "app_launch" | "access" | "remove" => {
            text(&mut out, "path")?
        }
        _ => return None,
    }
    Some(out)
}
pub fn inventory(data: &[u8]) -> Option<V> {
    let list: V = serde_json::from_slice(data.strip_suffix(&[0]).unwrap_or(data)).ok()?;
    let mut apps = vec![];
    let mut ids = std::collections::BTreeSet::new();
    for entry in list.as_array()? {
        let id = entry["id"].as_str()?;
        if id.is_empty() || !ids.insert(id) {
            return None;
        }
        let name = entry["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id);
        apps.push(json!({"id":id,"version":entry["version"].as_str()?,"name":name}));
    }
    Some(V::Array(apps))
}
pub fn environment(data: &[u8]) -> Option<(u64, V)> {
    let env: V = serde_json::from_slice(data).ok()?;
    let directory = |name: &str, suffix: &str| {
        env[name]
            .as_str()
            .map(|p| p.strip_suffix('/').unwrap_or(p))
            .filter(|p| {
                p.ends_with(suffix)
                    && p.starts_with('/')
                    && p[1..].split('/').all(|s| {
                        !s.is_empty()
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    })
            })
    };
    Some((
        env["version"].as_u64()?,
        json!({"mass":directory("envMass","/mass"),"block":LIMIT-58,
        "files":directory("envFiles","/files"),"tmp":directory("envTemp","/temp"),
        "cache":directory("envCache","/cache")}),
    ))
}

pub fn cover(args: &V) -> Option<V> {
    let raw = args.get("params").unwrap_or(&args["appId"]);
    let p: V = match raw {
        V::String(s) => serde_json::from_str(s).ok()?,
        _ => serde_json::from_slice(&crate::ubjson::bytes(raw)?).ok()?,
    };
    let path = p["filepath"].as_str()?;
    let name = path.rsplit('/').next()?;
    if !name.ends_with(".png")
        || name.starts_with('.')
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    {
        return None;
    }
    let width = p["width"].as_u64()?;
    let height = p["height"].as_u64()?;
    if !(1..=2048).contains(&width) || !(1..=2048).contains(&height) {
        return None;
    }
    Some(json!({"url":p["url"].as_str()?,"file":path,"width":width,"height":height}))
}

pub fn read_chunk(body: &[u8]) -> Option<&[u8]> {
    let [4, n0, n1, n2, n3, 0x81 | 0xc1, lo, hi, data @ ..] = body else {
        return None;
    };
    let n = u32::from_le_bytes([*n0, *n1, *n2, *n3]) as usize;
    (data.len() == u16::from_le_bytes([*lo, *hi]) as usize).then_some(())?;
    data.get(..n)
}
