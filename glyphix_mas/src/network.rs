use crate::{frame::*, ubjson, Output};
use flate2::{write::GzEncoder, Compression};
use serde_json::{json, Value as V};
use std::io::Write;

fn message(header: String, data: &[u8]) -> Option<Vec<u8>> {
    let size = u16::try_from(header.len()).ok()?;
    Some([&size.to_be_bytes()[..], header.as_bytes(), data].concat())
}
fn status(v: &V) -> Option<(i64, i64)> {
    let n = v["status"].as_i64()?;
    Some(if n < 100 { (n, 0) } else { (0, n) })
}
pub struct Outgoing {
    service: String,
    topic: String,
    local: bool,
    task: String,
    bytes: Vec<u8>,
    original: usize,
    offset: usize,
    time: u64,
}
impl Outgoing {
    pub fn new(v: &V, data: &[u8], version: u64, time: u64) -> Option<Self> {
        let task = v["task"].as_str()?.to_owned();
        if task.len() > 255 {
            return None;
        }
        let op = v["op"].as_str()?;
        let service = match op {
            "websocket" => "service.webclient",
            "route" => "aa",
            "fetch" => "gx.fetch",
            "channel" => v["app"].as_str()?,
            _ => return None,
        };
        let topic = match op {
            "channel" => v["topic"].as_str()?,
            "fetch" => "fetch.topic",
            _ => "topic",
        };
        if topic.len() > 255 || service.len() > 255 {
            return None;
        }
        let mut bytes = if op == "channel" {
            data.to_vec()
        } else if op == "route" {
            serde_json::to_vec(&v["result"]).ok()?
        } else if op == "websocket" {
            let mut out = ubjson::object(
                &[
                    ("event", &v["event"]),
                    ("code", &v["code"]),
                    ("opcode", &v["opcode"]),
                ],
                None,
            )?;
            out.pop();
            let tail = ubjson::object(&[], Some(("in", data)))?;
            out.extend(&tail[1..]);
            out
        } else {
            let (e, s) = status(v)?;
            message(
                format!(
                    r#"{{"error":{e},"status":{s},"headers":{}}}"#,
                    v["headers"].as_str()?
                ),
                data,
            )?
        };
        let original = bytes.len();
        if original > 1024 && version >= 2002000 {
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&bytes).ok()?;
            let compressed = enc.finish().ok()?;
            if compressed.len() * 2 < original {
                bytes = compressed
            }
        }
        Some(Self {
            service: service.to_owned(),
            topic: topic.to_owned(),
            local: matches!(op, "websocket" | "route"),
            task,
            bytes,
            original,
            offset: 0,
            time,
        })
    }
    pub fn next(&mut self) -> Option<(Vec<u8>, bool)> {
        let total = self.bytes.len();
        let overhead = if self.local || self.service == "gx.fetch" {
            0
        } else {
            self.service.len() + self.topic.len()
        };
        let end = total.min(self.offset + LIMIT - 252 - 2 * self.task.len() - overhead);
        let msg = ubjson::message(
            &self.service,
            if self.local {
                "local.control"
            } else {
                &self.task
            },
            &self.task,
            &self.topic,
            &json!({"timestamp":self.time,"index":end,"total":total,"origin_len":self.original,"compress":total!=self.original}),
            &self.bytes[self.offset..end],
        )?;
        self.offset = end;
        Some((msg, end == total))
    }
}
pub fn download(v: &V, data: &[u8]) -> Option<(Vec<u8>, u8)> {
    let task = &v["task"];
    let mut wait = true;
    let header = match v["op"].as_str()? {
        "start" => format!(r#"{{"taskId":{task},"event":4}}"#),
        "chunk" => {
            let offset = v["offset"].as_u64()?;
            let size = data.len();
            if size == 0 || size > 4096 {
                return None;
            }
            let last = v["last"].as_bool()?;
            wait = last || (offset / 4096 + 1).is_multiple_of(10);
            let total = v["length"].as_u64().unwrap_or(if last {
                offset.checked_add(size as u64)?
            } else {
                0
            });
            format!(
                r#"{{"current":{offset},"total":{total},"size":{size},"taskId":{task},"event":0,"needRes":{wait}}}"#
            )
        }
        "end" => format!(
            r#"{{"event":2,"taskId":{task},"size":0,"total":{}}}"#,
            v["offset"]
        ),
        "status" => {
            let (e, s) = status(v)?;
            format!(
                r#"{{"error":{e},"status":{s},"content":"\u0000","headers":{},"event":3,"taskId":{task},"size":0}}"#,
                v["headers"]
            )
        }
        _ => return None,
    };
    Some((message(header, data)?, if wait { NORMAL } else { 4 }))
}
pub fn incoming(
    inbox: &mut crate::messages::Inbox,
    link: &mut Link,
    f: Frame,
    online: bool,
    version: u64,
    options: &V,
) -> Option<Output> {
    if !matches!(f.flag, 4 | NORMAL | ALTERNATE) {
        return None;
    }
    let n = f.body.iter().position(|x| *x == 0)?;
    let method = std::str::from_utf8(&f.body[..n]).ok()?;
    let raw = f.body[n..].strip_prefix(&[0, 1])?;
    let ack = f.flag != 4;
    // Both Android handlers serialize a constant reply without opening a listener.
    if matches!(method, "start_web_server" | "stop_web_server") && ack {
        return Some((
            json!({}),
            link.reply(f.id, br#"{"code":200,"msg":"success"}"#)?,
        ));
    }
    if matches!(
        method,
        "mas_cipher_sign" | "mas_hmac" | "mas_sign_rsa" | "mas_cipher_rsa"
    ) {
        if !ack {
            return None;
        }
        let needs_seed = method != "mas_hmac";
        if version != 0 && needs_seed && options["seed"].is_null() {
            return Some((json!({"needsEntropy":true}), vec![]));
        }
        let decoded;
        let input = match version {
            0 => None,
            1..2_005_005 => Some(raw),
            _ => {
                decoded = crate::digest::unwrap_args(raw);
                decoded.as_deref()
            }
        };
        let reply = input.and_then(|args| {
            if needs_seed {
                crate::rsa_service::plaintext_reply(method, args, options["seed"].as_str()?)
            } else {
                crate::digest::hmac_reply(args)
            }
        });
        if let Some(body) = reply {
            return Some((json!({}), link.reply(f.id, &body)?));
        }
        let reason = match version {
            0 => "unnegotiated",
            1..2_005_005 => "unsupported_plaintext",
            _ => "invalid_wrapped_arguments",
        };
        return Some((
            json!({"unsupported":method,"reason":reason,"version":version}),
            vec![],
        ));
    }
    let args = ubjson::decode(raw).unwrap_or(V::Null);
    if method == "mas_img_cover" {
        return Some((
            json!({"cover":crate::apps::cover(&args),"id":f.id,"ack":ack}),
            vec![],
        ));
    }
    if method == "exec_recv_message" {
        return inbox.accept(link, f.id, ack, &args);
    }
    if matches!(
        method,
        "mas_websocket_connect" | "mas_websocket_send" | "mas_websocket_close"
    ) {
        let mut args = args;
        let buf = ubjson::bytes(&args["buf"]).unwrap_or_default();
        args.as_object_mut()?.remove("buf");
        return Some((
            json!({"socket":method,"args":args,"id":f.id,"ack":ack}),
            buf,
        ));
    }
    if method.starts_with("udbd_http_") {
        let mut args = if args.is_object() { args } else { json!({}) };
        let data = ubjson::bytes(&args["data"]);
        args.as_object_mut()?.remove("data");
        return Some((
            json!({"http":method,"args":args,"binary":data.is_some(),"id":f.id,"ack":ack}),
            data.unwrap_or_default(),
        ));
    }
    let app = args["appId"].as_str()?;
    let raw = match &args["params"] {
        V::String(s) => s.as_bytes().to_vec(),
        p => ubjson::bytes(p)?,
    };
    let p: V = serde_json::from_slice(&raw).ok()?;
    if matches!(
        method,
        "start_js_plugin" | "stop_js_plugin" | "exec_plugin_route" | "exec_plugin_route_v2"
    ) {
        return crate::messages::plugin(link, f.id, ack, method, app, &p);
    }
    if method == "exec_rpc_native" && ack {
        if p["module"] == "sdk.info" {
            return Some((json!({"sdk":f.id}), vec![]));
        }
        let msg = crate::messages::native(&p, online);
        if p["module"] == "location" && p.get("useAsync").is_some() {
            let task = p["taskId"].as_str()?;
            if !task.is_empty() && task.len() <= 255 {
                return Some((
                    json!({"receiver":task,"message":msg}),
                    link.reply(f.id, br#"{"code":200,"msg":""}"#)?,
                ));
            }
        }
        let event = if p["module"] == "rpc.message" && p["topic"] == "check.app" {
            p["data"]
                .as_str()
                .and_then(|s| serde_json::from_str(s).ok())
                .map(|v| crate::messages::check(&v))
                .unwrap_or(json!({}))
        } else {
            json!({})
        };
        return Some((event, link.reply(f.id, msg.as_bytes())?));
    }
    let kind = match method {
        "mas_fetch_download" => "download",
        "mas_http_fetch" => "fetch",
        _ => return None,
    };
    let task = p["taskId"].as_str()?;
    if app.is_empty()
        || p["appId"] != app
        || task.len() > 255
        || !task.starts_with(&format!("{app}-{kind}-task-"))
    {
        return None;
    }
    Some((
        json!({"params":std::str::from_utf8(&raw).ok()?,"download":kind=="download"}),
        if ack {
            link.reply(f.id, br#"{"code":0}"#)?
        } else {
            vec![]
        },
    ))
}
pub fn http(v: &V, data: &[u8]) -> Option<Vec<u8>> {
    let r = &v["response"];
    match v["method"].as_str()? {
        "mas_websocket_connect" | "mas_websocket_send" | "mas_websocket_close" => {
            ubjson::object(&[("result", r)], None)
        }
        "udbd_http_send" => Some(i32::try_from(r.as_i64()?).ok()?.to_le_bytes().to_vec()),
        "udbd_http_close" | "udbd_http_read" => Some(data.to_vec()),
        "udbd_http_request" => ubjson::object(
            &[
                ("remote_socket", r),
                (
                    "result",
                    &if r.as_i64()? < 0 {
                        (-1).into()
                    } else {
                        0.into()
                    },
                ),
            ],
            None,
        ),
        "udbd_http_read_with_result" => ubjson::object(&[("result", r)], Some(("buffer", data))),
        _ => {
            let error = json!({"status":-1,"header_len":0,"header":"","content_length":0});
            let r = if r.is_object() { r } else { &error };
            let fields = [
                "status",
                "full_url",
                "header_len",
                "header",
                "content_length",
                "transfer_encoding",
            ];
            let out = ubjson::object(
                &fields
                    .iter()
                    .filter_map(|k| Some((*k, r.get(k)?)))
                    .collect::<Vec<_>>(),
                None,
            )?;
            if out.len() > LIMIT - 13 {
                return http(&json!({"method":"error"}), &[]);
            }
            Some(out)
        }
    }
}
