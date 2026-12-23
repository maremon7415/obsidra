//! The things a PDF is made of, as they are written.

use std::collections::BTreeMap;
use std::io::Write;

pub type Map = BTreeMap<Vec<u8>, Value>;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    Text(Vec<u8>),
    Name(Vec<u8>),
    List(Vec<Value>),
    Dict(Map),
    /// A thing that stands elsewhere, by its number.
    At(u32),
}

pub fn name(name: impl AsRef<[u8]>) -> Value {
    Value::Name(name.as_ref().into())
}

/// Words for people: plain when they are plain, else UTF-16 with its mark.
pub fn words(text: &str) -> Value {
    if text.bytes().all(|b| matches!(b, b' '..=b'~' | b'\n' | b'\r' | b'\t')) {
        return Value::Text(text.into());
    }
    let mut out = vec![0xFE, 0xFF];
    text.encode_utf16().for_each(|u| out.extend(u.to_be_bytes()));
    Value::Text(out)
}

pub fn numbers<N: Into<f64>>(list: impl IntoIterator<Item = N>) -> Value {
    Value::List(list.into_iter().map(|n| Value::Number(n.into())).collect())
}

#[macro_export]
macro_rules! dict {
    ($($key:literal: $value:expr),* $(,)?) => { $crate::pages::write::value::Map::from([$(($key.as_bytes().to_vec(), $value)),*]) };
}

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        Value::Number(n)
    }
}

impl Value {
    /// `lock` changes strings, for a file with a password.
    pub fn write(&self, out: &mut Vec<u8>, lock: &mut dyn FnMut(&[u8]) -> Option<Vec<u8>>) {
        match self {
            Value::Null => out.extend(b"null"),
            Value::Bool(b) => out.extend(if *b { &b"true"[..] } else { b"false" }),
            Value::Number(n) if !n.is_finite() => out.push(b'0'),
            // A real number has no exponent here, and nobody reads more digits than these.
            Value::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => _ = write!(out, "{}", *n as i64),
            Value::Number(n) => {
                let text = format!("{:.8}", n.clamp(-1e15, 1e15));
                let text = text.trim_end_matches('0').trim_end_matches('.');
                out.extend(if text == "-0" { b"0" } else { text.as_bytes() });
            }
            Value::Text(text) => {
                let locked = lock(text);
                let text = locked.as_ref().unwrap_or(text);
                if text.iter().filter(|b| !matches!(b, b' '..=b'~')).count() * 3 > text.len() {
                    out.push(b'<');
                    text.iter().for_each(|b| _ = write!(out, "{b:02x}"));
                    out.push(b'>');
                    return;
                }
                out.push(b'(');
                for b in text {
                    match b {
                        b'(' | b')' | b'\\' => out.extend([b'\\', *b]),
                        b' '..=b'~' => out.push(*b),
                        _ => _ = write!(out, "\\{b:03o}"),
                    }
                }
                out.push(b')');
            }
            Value::Name(name) => write_name(name, out),
            Value::List(list) => {
                out.push(b'[');
                for (i, value) in list.iter().enumerate() {
                    if i > 0 {
                        out.push(b' ');
                    }
                    value.write(out, lock);
                }
                out.push(b']');
            }
            Value::Dict(map) => {
                out.extend(b"<<");
                for (key, value) in map {
                    write_name(key, out);
                    out.push(b' ');
                    value.write(out, lock);
                }
                out.extend(b">>");
            }
            Value::At(id) => _ = write!(out, "{id} 0 R"),
        }
    }
}

fn write_name(name: &[u8], out: &mut Vec<u8>) {
    out.push(b'/');
    for b in name {
        match b {
            b'#' | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%' => _ = write!(out, "#{b:02x}"),
            b'!'..=b'~' => out.push(*b),
            _ => _ = write!(out, "#{b:02x}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written() {
        let say = |v: Value| { let mut out = vec![]; v.write(&mut out, &mut |_| None); String::from_utf8(out).unwrap() };
        assert_eq!(say(numbers([1.0, -0.5, 1e-9, 123456789.125, f64::NAN, -3.0])), "[1 -0.5 0 123456789.125 0 -3]");
        assert_eq!(say(Value::Dict(dict! { "A B": name("x/y"), "T": words("a (b) \\") })), "<</A#20B /x#2fy/T (a \\(b\\) \\\\)>>");
        assert_eq!(say(words("é")), "<feff00e9>");
        assert_eq!(say(Value::List(vec![Value::At(7), Value::Null, Value::Bool(true)])), "[7 0 R null true]");
    }
}
