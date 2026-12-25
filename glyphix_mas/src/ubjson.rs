use serde_json::{Map, Value as V};

struct Reader<'a> {
    data: &'a [u8],
    budget: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.data.split_at_checked(n)?;
        self.data = rest;
        Some(head)
    }
    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn int(&mut self, m: u8) -> Option<i64> {
        Some(match m {
            b'U' => self.byte()? as i64,
            b'i' => self.byte()? as i8 as i64,
            b'I' => i16::from_be_bytes(self.take(2)?.try_into().ok()?) as i64,
            b'l' => i32::from_be_bytes(self.take(4)?.try_into().ok()?) as i64,
            b'L' => i64::from_be_bytes(self.take(8)?.try_into().ok()?),
            _ => return None,
        })
    }
    fn size(&mut self) -> Option<usize> {
        let m = self.byte()?;
        self.int(m)?.try_into().ok()
    }
    fn text(&mut self) -> Option<String> {
        let n = self.size()?;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
    fn value(&mut self, m: u8, d: u8) -> Option<V> {
        if d > 32 || self.budget == 0 {
            return None;
        }
        self.budget -= 1;
        Some(match m {
            b'Z' => V::Null,
            b'T' => true.into(),
            b'F' => false.into(),
            b'S' => self.text()?.into(),
            b'{' | b'[' => {
                let ty = if self.data.starts_with(b"$") {
                    self.byte()?;
                    Some(self.byte()?)
                } else {
                    None
                };
                let count = if self.data.starts_with(b"#") {
                    self.byte()?;
                    Some(self.size()?)
                } else {
                    None
                };
                if ty.is_some() && count.is_none() {
                    return None;
                }
                if m == b'[' && ty == Some(b'U') {
                    return Some(self.take(count?)?.into());
                }
                let mut map = Map::new();
                let mut list = vec![];
                for i in 0.. {
                    if let Some(n) = count {
                        if i == n {
                            break;
                        }
                    } else if self.data.first() == Some(&if m == b'{' { b'}' } else { b']' }) {
                        self.byte()?;
                        break;
                    }
                    let key = if m == b'{' { Some(self.text()?) } else { None };
                    let marker = match ty {
                        Some(t) => t,
                        None => self.byte()?,
                    };
                    let value = self.value(marker, d + 1)?;
                    if let Some(k) = key {
                        map.insert(k, value);
                    } else {
                        list.push(value)
                    }
                }
                if m == b'{' {
                    V::Object(map)
                } else {
                    V::Array(list)
                }
            }
            _ => self.int(m)?.into(),
        })
    }
}
pub fn decode(data: &[u8]) -> Option<V> {
    let mut r = Reader {
        data,
        budget: 20000,
    };
    let m = r.byte()?;
    let v = r.value(m, 0)?;
    r.data.is_empty().then_some(v)
}
fn int(out: &mut Vec<u8>, n: i64) {
    match n {
        0..=255 => out.extend([b'U', n as u8]),
        -128..=-1 => out.extend([b'i', n as u8]),
        -32768..=32767 => {
            out.push(b'I');
            out.extend((n as i16).to_be_bytes())
        }
        -2147483648..=2147483647 => {
            out.push(b'l');
            out.extend((n as i32).to_be_bytes())
        }
        _ => {
            out.push(b'L');
            out.extend(n.to_be_bytes())
        }
    }
}
fn text(out: &mut Vec<u8>, s: &str) {
    int(out, s.len() as i64);
    out.extend(s.as_bytes())
}
pub fn object(fields: &[(&str, &V)], binary: Option<(&str, &[u8])>) -> Option<Vec<u8>> {
    let mut out = vec![b'{'];
    if let Some((k, b)) = binary {
        text(&mut out, k);
        out.extend(b"[$U#");
        int(&mut out, b.len() as i64);
        out.extend(b)
    }
    for (k, v) in fields {
        text(&mut out, k);
        match v {
            V::String(s) => {
                out.push(b'S');
                text(&mut out, s)
            }
            V::Bool(b) => out.push(if *b { b'T' } else { b'F' }),
            V::Object(o) => out.extend(object(
                &o.iter().map(|(k, v)| (k.as_str(), v)).collect::<Vec<_>>(),
                None,
            )?),
            _ => int(&mut out, v.as_i64()?),
        }
    }
    out.push(b'}');
    Some(out)
}
pub fn bytes(v: &V) -> Option<Vec<u8>> {
    v.as_array()?
        .iter()
        .map(|x| x.as_u64()?.try_into().ok())
        .collect()
}
pub fn message(
    from: &str,
    to: &str,
    task: &str,
    tag: &str,
    meta: &V,
    chunk: &[u8],
) -> Option<Vec<u8>> {
    let mut out = object(&[("from", &from.into()), ("to", &to.into())], None)?;
    out.pop();
    text(&mut out, "body");
    out.extend(object(&[("tag", &tag.into())], None)?);
    out.pop();
    text(&mut out, "content");
    out.extend(object(
        &[("app", &task.into()), ("compress", &meta["compress"])],
        None,
    )?);
    out.pop();
    let rest = object(
        &[
            ("timestamp", &meta["timestamp"]),
            ("index", &meta["index"]),
            ("total", &meta["total"]),
            ("origin_len", &meta["origin_len"]),
        ],
        Some(("msg", chunk)),
    )?;
    out.extend(&rest[1..]);
    out.extend(b"}}");
    Some(out)
}
