mod apps;
mod digest;
mod frame;
mod messages;
mod network;
mod rsa_service;
mod ubjson;
use frame::*;
use serde_json::{json, Value as V};
use std::cell::RefCell;
type Output = (V, Vec<u8>);

#[derive(Default)]
struct Session {
    link: Link,
    inbox: messages::Inbox,
    version: u64,
    online: bool,
    alternate: bool,
    stalled: bool,
    outgoing: Option<network::Outgoing>,
    time: u64,
}
impl Session {
    fn queue(&self, other: bool) -> u8 {
        if self.alternate ^ other {
            ALTERNATE
        } else {
            NORMAL
        }
    }
    fn receive(&mut self, data: &[u8], options: &V) -> Option<Output> {
        let f = parse(data)?;
        if f.flag != REPLY {
            return network::incoming(
                &mut self.inbox,
                &mut self.link,
                f,
                self.online,
                self.version,
                options,
            );
        }
        let t = self.link.pending.remove(&f.id)?;
        if t.op == "read_by_offset" {
            let chunk = apps::read_chunk(f.body);
            return Some((
                json!({"token":t.token,"binary":true,"result":chunk.map(<[u8]>::len)}),
                chunk.unwrap_or_default().to_vec(),
            ));
        }
        let result = self.result(&t, f.body);
        if t.op == "inventory" {
            if result.is_none() && self.link.pending.values().any(|r| r.token == t.token) {
                return None;
            }
            self.link.finish(t.token);
        }
        Some((json!({"token":t.token,"result":result}), vec![]))
    }
    fn result(&mut self, t: &Ticket, b: &[u8]) -> Option<V> {
        match t.op.as_str() {
            "_link_up2" => {
                let (version, env) = apps::environment(b)?;
                self.version = version;
                Some(env)
            }
            "inventory" => {
                let apps = apps::inventory(b)?;
                self.alternate = t.flag == ALTERNATE;
                self.stalled = false;
                Some(apps)
            }
            "_dev_info" | "time_sync_svc" => Some(true.into()),
            "control" | "installed" | "channel" | "websocket" | "route" | "fetch" | "next" => {
                (b == [0xec, 0xcd]).then_some(true.into())
            }
            "start" | "chunk" | "end" | "status" => {
                let reply: V = serde_json::from_slice(b).ok()?;
                Some((!reply["canceled"].as_bool()?).into())
            }
            _ => {
                if b.len() != 5 || b[0] != 4 {
                    return None;
                }
                if t.op == "svc_update_net_status" && t.flag == self.queue(false) {
                    self.stalled = false
                }
                Some(i32::from_le_bytes(b[1..].try_into().ok()?).into())
            }
        }
    }
    fn run(&mut self, v: V, data: &[u8]) -> Option<Output> {
        let op = v["op"].as_str()?;
        let token = u32::try_from(v["token"].as_u64().unwrap_or_default()).ok()?;
        let mut flag = self.queue(false);
        let mut done = true;
        let mut retry = false;
        let (method, body) = match op {
            "receive" => return Some(self.receive(data, &v).unwrap_or((json!({}), vec![]))),
            "finish" => {
                if v["timeout"] == true
                    && self.link.pending.values().any(|t| {
                        t.token == token && t.op == "svc_update_net_status" && t.flag == flag
                    })
                {
                    self.stalled = true
                }
                self.link.finish(token);
                return Some((json!({}), vec![]));
            }
            "rsa" => return rsa_service::execute(&v, data),
            "digest" => return digest::execute(&v, data),
            "plugin" => {
                let id = u8::try_from(v["id"].as_u64()?).ok()?;
                return Some((
                    json!({}),
                    self.link
                        .reply(id, &serde_json::to_vec(&v["result"]).ok()?)?,
                ));
            }
            "sdk" => {
                let info = json!({"code":200,"manu":v["manufacturer"],"model":v["model"],"sdlVersion":"2.6.6","sdkHash":v["hash"]});
                return Some((
                    json!({}),
                    self.link.reply(
                        u8::try_from(v["id"].as_u64()?).ok()?,
                        info.to_string().as_bytes(),
                    )?,
                ));
            }
            "cover" => {
                let msg = match v["stage"].as_str()? {
                    "ok" => br#"{"code":200,"msg":"imageforge image success"}"#.as_slice(),
                    "download" => br#"{"code":500,"msg":"download file failed"}"#,
                    "resize" => br#"{"code":500,"msg":"zoom image file failed"}"#,
                    _ => br#"{"code":500,"msg":"imageforge image failed"}"#,
                };
                return Some((
                    json!({}),
                    self.link
                        .reply(u8::try_from(v["id"].as_u64()?).ok()?, msg)?,
                ));
            }
            "http" => {
                return Some((
                    json!({}),
                    self.link.reply(
                        u8::try_from(v["id"].as_u64()?).ok()?,
                        &network::http(&v, data)?,
                    )?,
                ))
            }
            "_link_up2" => {
                self.online = v["online"].as_bool()?;
                (
                    op,
                    format!(
                        r#"{{"version":2006006,"max_pkg":{LIMIT},"net_status":{}}}"#,
                        self.online as u8
                    )
                    .into_bytes(),
                )
            }
            "_dev_info" => (op, vec![]),
            "time_sync_svc" => {
                let m = v["minutes"].as_i64()?;
                (
                    op,
                    format!(
                        r#"{{"timestamp":{},"timezone":{},"minute_offset":{}}}"#,
                        v["seconds"],
                        m / 60,
                        m % 60
                    )
                    .into_bytes(),
                )
            }
            "inventory" => {
                if v["retry"] == true {
                    let old = self
                        .link
                        .pending
                        .values()
                        .find(|t| t.token == token && t.op == op)?;
                    flag = if old.flag == NORMAL {
                        ALTERNATE
                    } else {
                        NORMAL
                    };
                } else {
                    retry = self.version > 2006001;
                    flag = self.queue(retry && self.stalled)
                }
                ("svc_user_app_installed_info", vec![])
            }
            "control" | "installed" => {
                self.time = self.time.checked_add(1)?.max(v["timestamp"].as_u64()?);
                flag = ALTERNATE;
                ("exec_recv_message", messages::control(&v, self.time)?)
            }
            "channel" | "websocket" | "route" | "fetch" | "next" => {
                if op != "next" {
                    self.time = self.time.checked_add(1)?.max(v["timestamp"].as_u64()?);
                    self.outgoing = Some(network::Outgoing::new(&v, data, self.version, self.time)?)
                }
                let (msg, last) = self.outgoing.as_mut()?.next()?;
                done = last;
                if last {
                    self.outgoing = None
                }
                flag = ALTERNATE;
                ("exec_recv_message", msg)
            }
            "start" | "chunk" | "end" | "status" => {
                let (msg, f) = network::download(&v, data)?;
                flag = f;
                ("mas_fetch_download_file", msg)
            }
            _ => {
                if op == "svc_update_net_status" {
                    self.online = v["online"].as_bool()?
                }
                ("ffi", apps::ffi(op, &v, data)?)
            }
        };
        let bytes = self.link.request(token, op, method, flag, &body)?;
        Some((json!({"wait":flag!=4,"retry":retry,"done":done}), bytes))
    }
}

#[derive(Default)]
struct Module {
    session: Session,
    input: Vec<u8>,
    output: Vec<u8>,
}
thread_local! {static MODULE:RefCell<Module>=RefCell::new(Module::default());}

#[no_mangle]
pub extern "C" fn mas_input(n: usize) -> *mut u8 {
    if n > 1024 * 1024 {
        return std::ptr::null_mut();
    }
    MODULE.with_borrow_mut(|m| {
        m.input.resize(n, 0);
        m.input.as_mut_ptr()
    })
}
#[no_mangle]
pub extern "C" fn mas_execute(meta: usize) -> usize {
    MODULE.with_borrow_mut(|m| {
        let Some((head, body)) = m.input.split_at_checked(meta) else {
            return 0;
        };
        let Some((value, data)) = serde_json::from_slice(head)
            .ok()
            .and_then(|v| m.session.run(v, body))
        else {
            return 0;
        };
        m.output.clear();
        if serde_json::to_writer(&mut m.output, &value).is_err() {
            return 0;
        }
        let size = m.output.len();
        m.output.extend(data);
        size
    })
}
#[no_mangle]
pub extern "C" fn mas_output() -> *const u8 {
    MODULE.with_borrow(|m| m.output.as_ptr())
}
#[no_mangle]
pub extern "C" fn mas_length() -> usize {
    MODULE.with_borrow(|m| m.output.len())
}

#[cfg(test)]
#[path = "../tests/protocol.rs"]
mod tests;
