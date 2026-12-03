//! Text form of a packet, e.g. `{out:Chat}{s:"hello"}{i:0}{i:0}`.
//!
//! Header: `{h:2580}`, `{out:2580}`, `{out:Chat}`, `{in:Chat}` (names resolve
//! through the header map).
//! Values: `{s:"text"}` string (escapes `\" \\ \n \r \t`), `{i:N}` int,
//! `{u:N}` short, `{l:N}` long, `{b:true|false}` bool, `{y:N}` byte.

use crate::headers::{Dir, HeaderMap};
use crate::packet::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    /// Direction if the header tag named one (`in`/`out`), else None (`h`).
    pub dir: Option<Dir>,
    pub header: u16,
    pub values: Vec<Value>,
}

pub fn parse(input: &str, headers: &HeaderMap, default_dir: Dir) -> Result<Expr, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut header: Option<(Option<Dir>, u16)> = None;
    let mut values = Vec::new();

    let skip_ws = |i: &mut usize| {
        while *i < chars.len() && chars[*i].is_whitespace() {
            *i += 1;
        }
    };

    loop {
        skip_ws(&mut i);
        if i >= chars.len() {
            break;
        }
        if chars[i] != '{' {
            return Err(format!("expected '{{' at position {i}"));
        }
        i += 1;
        let tag_start = i;
        while i < chars.len() && chars[i] != ':' && chars[i] != '}' {
            i += 1;
        }
        if i >= chars.len() || chars[i] != ':' {
            return Err(format!("expected ':' after tag at position {tag_start}"));
        }
        let tag: String = chars[tag_start..i].iter().collect::<String>().trim().to_ascii_lowercase();
        i += 1;
        skip_ws(&mut i);

        // Raw token value: quoted string or everything up to '}'.
        let raw: String;
        let mut quoted = false;
        if i < chars.len() && chars[i] == '"' {
            quoted = true;
            i += 1;
            let mut s = String::new();
            loop {
                if i >= chars.len() {
                    return Err("unterminated string".into());
                }
                match chars[i] {
                    '"' => {
                        i += 1;
                        break;
                    }
                    '\\' if i + 1 < chars.len() => {
                        i += 1;
                        s.push(match chars[i] {
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            c => c,
                        });
                        i += 1;
                    }
                    c => {
                        s.push(c);
                        i += 1;
                    }
                }
            }
            raw = s;
            skip_ws(&mut i);
        } else {
            let start = i;
            while i < chars.len() && chars[i] != '}' {
                i += 1;
            }
            raw = chars[start..i].iter().collect::<String>().trim().to_string();
        }
        if i >= chars.len() || chars[i] != '}' {
            return Err(format!("expected '}}' to close {{{tag}:...}}"));
        }
        i += 1;

        let num_err = |t: &str| format!("bad number in {{{tag}:{t}}}");
        match tag.as_str() {
            "h" | "in" | "out" => {
                if header.is_some() {
                    return Err("more than one header tag".into());
                }
                let dir = match tag.as_str() {
                    "in" => Some(Dir::In),
                    "out" => Some(Dir::Out),
                    _ => None,
                };
                let id = match raw.parse::<u16>() {
                    Ok(n) => n,
                    Err(_) => headers
                        .id(dir.unwrap_or(default_dir), &raw)
                        .ok_or_else(|| format!("unknown header name '{raw}'"))?,
                };
                header = Some((dir, id));
            }
            "s" => values.push(Value::Str(raw)),
            _ if quoted => return Err(format!("{{{tag}:...}} does not take a quoted value")),
            "i" => values.push(Value::Int(raw.parse().map_err(|_| num_err(&raw))?)),
            "u" => values.push(Value::Short(raw.parse().map_err(|_| num_err(&raw))?)),
            "l" => values.push(Value::Long(raw.parse().map_err(|_| num_err(&raw))?)),
            "y" => values.push(Value::Byte(raw.parse().map_err(|_| num_err(&raw))?)),
            "b" => values.push(Value::Bool(match raw.to_ascii_lowercase().as_str() {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => return Err(format!("bad bool '{raw}'")),
            })),
            other => return Err(format!("unknown tag '{other}'")),
        }
    }

    let (dir, header) = header.ok_or("missing header, e.g. {out:Chat} or {h:2580}")?;
    Ok(Expr { dir, header, values })
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o
}

pub fn format_values(values: &[Value]) -> String {
    let mut s = String::new();
    for v in values {
        match v {
            Value::Str(t) => s.push_str(&format!("{{s:\"{}\"}}", escape(t))),
            Value::Int(n) => s.push_str(&format!("{{i:{n}}}")),
            Value::Short(n) => s.push_str(&format!("{{u:{n}}}")),
            Value::Long(n) => s.push_str(&format!("{{l:{n}}}")),
            Value::Byte(n) => s.push_str(&format!("{{y:{n}}}")),
            Value::Bool(b) => s.push_str(&format!("{{b:{b}}}")),
        }
    }
    s
}

/// Header tag uses the name when known, so the text survives id changes
/// as long as the map is updated.
pub fn format(dir: Dir, header: u16, values: &[Value], headers: &HeaderMap) -> String {
    let tag = match headers.name(dir, header) {
        Some(n) => format!("{{{}:{}}}", dir.as_str(), n),
        None => format!("{{{}:{}}}", dir.as_str(), header),
    };
    tag + &format_values(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format() {
        let mut h = HeaderMap::default();
        h.set(Dir::Out, 2580, "Chat");
        let e = parse(r#"{out:Chat}{s:"he said \"hi\""} {i:0}{i:-1}{b:true}{u:3}"#, &h, Dir::Out).unwrap();
        assert_eq!(e.header, 2580);
        assert_eq!(e.dir, Some(Dir::Out));
        assert_eq!(
            e.values,
            vec![Value::Str("he said \"hi\"".into()), Value::Int(0), Value::Int(-1), Value::Bool(true), Value::Short(3)]
        );
        let text = format(Dir::Out, e.header, &e.values, &h);
        assert_eq!(parse(&text, &h, Dir::Out).unwrap(), e);
    }

    #[test]
    fn numeric_header_and_errors() {
        let h = HeaderMap::default();
        assert_eq!(parse("{h:42}", &h, Dir::Out).unwrap().header, 42);
        assert!(parse("{s:\"x\"}", &h, Dir::Out).is_err());
        assert!(parse("{out:Nope}", &h, Dir::Out).is_err());
        assert!(parse("{h:1}{i:abc}", &h, Dir::Out).is_err());
    }
}
