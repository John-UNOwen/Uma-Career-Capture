//! MessagePack bodies to JSON, plus the small amount of structure the writer needs to name a
//! career: endpoint, turn and the identity found in the first `load` or `start` response.

use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub card_id: i64,
    pub scenario_id: i64,
    pub start_time: String,
}

impl Identity {
    pub fn folder(&self) -> String {
        let start = sanitize(&self.start_time);
        let start = if start.is_empty() {
            "unknown-start".to_owned()
        } else {
            start
        };
        format!("{start}-card{}-scenario{}", self.card_id, self.scenario_id)
    }
}

pub fn sanitize(value: &str) -> String {
    let mut out = String::with_capacity(value.len().min(80));
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
        if out.len() >= 80 {
            break;
        }
    }
    out.trim_matches('_').to_owned()
}

pub fn endpoint(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or("unknown")
        .to_owned()
}

pub fn is_career_url(url: &str, capture_all: bool) -> bool {
    if capture_all {
        return url.contains("/umamusume/");
    }
    url.contains("/umamusume/") && url.contains("single_mode")
}

pub fn decode(body: &[u8]) -> Result<Value, String> {
    if body.is_empty() {
        return Err("empty body".to_owned());
    }
    let mut cursor = body;
    let value = rmpv::decode::read_value(&mut cursor).map_err(|error| error.to_string())?;
    Ok(convert(&value, 0))
}

fn convert(value: &rmpv::Value, depth: usize) -> Value {
    if depth > 64 {
        return Value::Null;
    }
    match value {
        rmpv::Value::Nil => Value::Null,
        rmpv::Value::Boolean(value) => Value::Bool(*value),
        rmpv::Value::Integer(value) => {
            if let Some(number) = value.as_i64() {
                Value::from(number)
            } else if let Some(number) = value.as_u64() {
                Value::from(number)
            } else {
                Value::Null
            }
        }
        rmpv::Value::F32(value) => number(*value as f64),
        rmpv::Value::F64(value) => number(*value),
        rmpv::Value::String(value) => {
            Value::String(String::from_utf8_lossy(value.as_bytes()).into_owned())
        }
        rmpv::Value::Binary(_) => Value::String("[binary omitted]".to_owned()),
        rmpv::Value::Array(values) => Value::Array(
            values
                .iter()
                .map(|value| convert(value, depth + 1))
                .collect(),
        ),
        rmpv::Value::Map(entries) => {
            let mut map = Map::new();
            for (key, value) in entries {
                let key = match key {
                    rmpv::Value::String(text) => {
                        String::from_utf8_lossy(text.as_bytes()).into_owned()
                    }
                    rmpv::Value::Integer(integer) => integer
                        .as_i64()
                        .map(|number| number.to_string())
                        .or_else(|| integer.as_u64().map(|number| number.to_string()))
                        .unwrap_or_else(|| "key".to_owned()),
                    other => format!("{other:?}"),
                };
                map.insert(key, convert(value, depth + 1));
            }
            Value::Object(map)
        }
        rmpv::Value::Ext(kind, _) => Value::String(format!("[ext omitted: {kind}]")),
    }
}

fn number(value: f64) -> Value {
    if value.is_finite() {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    }
}

fn payload(value: &Value) -> Option<&Value> {
    value.get("data").or(Some(value))
}

pub fn extract_identity(value: &Value) -> Option<Identity> {
    let data = payload(value)?;
    let chara = data.get("chara_info")?;
    let card_id = chara.get("card_id")?.as_i64()?;
    let scenario_id = chara
        .get("scenario_id")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let start_time = chara
        .get("start_time")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Some(Identity {
        card_id,
        scenario_id,
        start_time,
    })
}

pub fn extract_turn(request: &Value, response: &Value) -> Option<i64> {
    request
        .get("current_turn")
        .and_then(Value::as_i64)
        .or_else(|| {
            let data = payload(response)?;
            let chara = data.get("chara_info")?;
            chara.get("turn").and_then(Value::as_i64)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn endpoint_is_the_last_path_segment() {
        assert_eq!(
            endpoint("https://api.example/umamusume/single_mode/exec_command?x=1"),
            "exec_command"
        );
        assert_eq!(
            endpoint("https://api.example/umamusume/single_mode/start/"),
            "start"
        );
        assert_eq!(endpoint(""), "unknown");
    }

    #[test]
    fn career_url_filter_is_narrow_unless_capture_all() {
        assert!(is_career_url(
            "https://api.example/umamusume/single_mode/exec_command",
            false
        ));
        assert!(!is_career_url(
            "https://api.example/umamusume/gacha/draw",
            false
        ));
        assert!(is_career_url(
            "https://api.example/umamusume/gacha/draw",
            true
        ));
        assert!(!is_career_url(
            "https://api.example/other/single_mode",
            false
        ));
    }

    #[test]
    fn sanitize_replaces_path_separators_and_colons() {
        assert_eq!(sanitize("2026-12-12T00:00:00"), "2026-12-12T00_00_00");
        assert_eq!(sanitize("a/b\\c"), "a_b_c");
    }

    #[test]
    fn decodes_a_response_and_reads_identity_and_turn() {
        let value = rmpv::Value::Map(vec![(
            rmpv::Value::from("data"),
            rmpv::Value::Map(vec![(
                rmpv::Value::from("chara_info"),
                rmpv::Value::Map(vec![
                    (rmpv::Value::from("card_id"), rmpv::Value::from(100101i64)),
                    (rmpv::Value::from("scenario_id"), rmpv::Value::from(1i64)),
                    (
                        rmpv::Value::from("start_time"),
                        rmpv::Value::from("2026-12-12T00:00:00"),
                    ),
                    (rmpv::Value::from("turn"), rmpv::Value::from(42i64)),
                ]),
            )]),
        )]);
        let mut body = Vec::new();
        rmpv::encode::write_value(&mut body, &value).unwrap();
        let decoded = decode(&body).unwrap();
        let identity = extract_identity(&decoded).unwrap();
        assert_eq!(identity.card_id, 100101);
        assert_eq!(identity.scenario_id, 1);
        assert_eq!(identity.start_time, "2026-12-12T00:00:00");
        assert_eq!(extract_turn(&Value::Null, &decoded), Some(42));
        assert_eq!(
            extract_turn(&json!({"current_turn": 41}), &decoded),
            Some(41)
        );
        assert_eq!(
            identity.folder(),
            "2026-12-12T00_00_00-card100101-scenario1"
        );
    }

    #[test]
    fn binary_values_are_omitted() {
        let value = rmpv::Value::Binary(vec![0, 1, 2]);
        let mut body = Vec::new();
        rmpv::encode::write_value(&mut body, &value).unwrap();
        assert_eq!(
            decode(&body).unwrap(),
            Value::String("[binary omitted]".to_owned())
        );
    }

    #[test]
    fn empty_and_garbage_bodies_are_errors() {
        assert!(decode(&[]).is_err());
        assert!(decode(&[0x81]).is_err());
        assert!(decode(&[0x92]).is_err());
    }
}
