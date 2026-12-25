use crate::{frame::Link, ubjson, Output};
use flate2::read::GzDecoder;
use serde_json::{json, Value as V};
use std::io::Read;

const MAX: usize = 512 * 1024;
#[derive(Default)]
pub struct Inbox {
    stamp: u64,
    route: V,
    data: Vec<u8>,
}
impl Inbox {
    pub fn accept(&mut self, link: &mut Link, id: u8, ack: bool, args: &V) -> Option<Output> {
        let c = &args["body"]["content"];
        let stamp = c["timestamp"].as_u64()?;
        let total = usize::try_from(c["total"].as_u64()?).ok()?;
        let end = usize::try_from(c["index"].as_u64()?).ok()?;
        let origin = usize::try_from(c["origin_len"].as_u64()?).ok()?;
        let chunk = ubjson::bytes(&c["msg"])?;
        if total > MAX || origin > MAX || end > total || chunk.is_empty() || args["to"] != c["app"]
        {
            return None;
        }
        let route = json!([
            args["from"],
            args["to"],
            args["body"]["tag"],
            total,
            origin,
            c["compress"]
        ]);
        if chunk.len() == end {
            self.data.clear();
            self.stamp = stamp;
            self.route = route;
        } else if self.stamp != stamp || self.route != route || self.data.len() + chunk.len() != end
        {
            return None;
        }
        self.data.extend_from_slice(&chunk);
        let mut event = json!({});
        if end == total {
            let payload = std::mem::take(&mut self.data);
            let decoded = if c["compress"].as_bool()? {
                let mut bytes = vec![];
                GzDecoder::new(&payload[..])
                    .take(origin as u64 + 1)
                    .read_to_end(&mut bytes)
                    .ok()?;
                bytes
            } else {
                payload
            };
            if decoded.len() != origin {
                return None;
            }
            if args["to"] == "com.control.app" && args["body"]["tag"] == "check.app" {
                let p: V = serde_json::from_slice(&decoded).ok()?;
                event = check(&p);
            } else if args["from"] == args["to"] && args["to"].is_string() {
                event = json!({"channel":args["to"],"topic":args["body"]["tag"],"messageText":String::from_utf8(decoded).ok()?});
            }
        }
        Some((
            event,
            if ack {
                link.reply(id, &[0xec, 0xcd])?
            } else {
                vec![]
            },
        ))
    }
}

pub fn control(v: &V, stamp: u64) -> Option<Vec<u8>> {
    let data = if v["op"] == "installed" {
        serde_json::to_vec(&json!({"installed":v["installed"].as_bool()?})).ok()?
    } else {
        v["message"].as_str()?.as_bytes().to_vec()
    };
    let n = data.len();
    ubjson::message(
        "com.control.app",
        v["receiver"].as_str()?,
        v["receiver"].as_str()?,
        "",
        &json!({"timestamp":stamp,"compress":false,"index":n,"origin_len":n,"total":n}),
        &data,
    )
}

pub fn native(p: &V, online: bool) -> String {
    match p["module"].as_str() {
        Some("queryNetwork") => {
            format!(r#"{{"code":200,"msg":"","data":"{{\"netStatus\":{online}}}"}}"#)
        }
        Some("location") if p["type"] == "request" => {
            r#"{"code":"PROVIDER_DISABLE","msg":"Not set location provider"}"#.into()
        }
        Some("location") if matches!(p["type"].as_str(),Some("subscribe"|"unsubscribe")) =>
            json!({"code":1301,"msg":"Not set location provider","data":r#"{"longitude":0,"latitude":0,"coordType":""}"#}).to_string(),
        Some("mas.extra") => r#"{"code":500,"msg":"unknown request type"}"#.into(),
        Some("rpc.message") if p["topic"].is_string() && p["data"].is_string() => {
            let handled = i32::from(p["topic"] == "check.app");
            format!(r#"{{"code":200,"msg":"","data":{handled}}}"#)
        }
        Some("rpc.log" | "nativeLog") => r#"{"code":200,"msg":""}"#.into(),
        _ => r#"{"code":1101,"msg":"unknown request type"}"#.into(),
    }
}

pub fn check(p: &V) -> V {
    (|| {
        if p["module"] == "isInstalled" {
            let app = p["appId"].as_str()?;
            let receiver = p["receiver"].as_str()?;
            if !app.is_empty() && !receiver.is_empty() && receiver.len() <= 255 {
                return Some(json!({"check":app,"receiver":receiver}));
            }
        }
        None
    })()
    .unwrap_or(json!({}))
}

pub fn plugin(
    link: &mut Link,
    id: u8,
    ack: bool,
    method: &str,
    app: &str,
    p: &V,
) -> Option<Output> {
    if app.is_empty() || app.len() > 255 || p.get("pkgName").is_some_and(|name| name != app) {
        return None;
    }
    let mut event = json!({"plugin":method,"app":app,"id":id,"ack":ack});
    match method {
        "start_js_plugin" => {
            if p["pkgName"] != app || p["filepath"] != format!("pkg://{app}/assets/server.jsc") {
                return Some((
                    json!({}),
                    if ack {
                        link.reply(id, br#"{"code":9000}"#)?
                    } else {
                        vec![]
                    },
                ));
            }
        }
        "stop_js_plugin" => {}
        _ => {
            let route = p["route"].as_str()?;
            if route.is_empty() {
                return None;
            }
            event["route"] = route.into();
            event["args"] = p["args"].clone();
            if method == "exec_plugin_route_v2" {
                if p["options"]["needResponse"] != false {
                    let task = p["taskId"].as_str()?;
                    if task.is_empty() || task.len() > 255 {
                        return None;
                    }
                    event["task"] = task.into();
                }
                event["ack"] = false.into();
                return Some((
                    event,
                    if ack {
                        link.reply(id, br#"{"code":200}"#)?
                    } else {
                        vec![]
                    },
                ));
            }
        }
    }
    Some((event, vec![]))
}
