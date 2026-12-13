//! Redact client-identifying values while keeping the shape of the game's JSON.
//!
//! Keys stay in place and arrays keep their length. Sensitive scalars become `null` or `[redacted]`,
//! IP strings become `[redacted-ip]`, and game ids used for training are left alone.

use std::net::IpAddr;

use serde_json::{Map, Value};

pub fn scrub(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let account = map.keys().any(|key| account_key(key));
            for (key, child) in map.iter_mut() {
                if sensitive_key(key) || (account && normalize(key) == "name") {
                    *child = redacted(child);
                } else {
                    scrub(child);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                scrub(item);
            }
        }
        Value::String(text) => {
            if let Some(replacement) = ip_replacement(text) {
                *text = replacement;
            }
        }
        _ => {}
    }
}

fn account_key(key: &str) -> bool {
    let key = normalize(key);
    key.contains("viewerid")
        || key.contains("userid")
        || key.contains("accountid")
        || key.contains("playerid")
        || key == "ownerid"
        || key == "trainerid"
        || key == "friendid"
}

fn redacted(value: &Value) -> Value {
    match value {
        Value::String(text) => {
            Value::String(ip_replacement(text).unwrap_or_else(|| "[redacted]".to_owned()))
        }
        Value::Array(items) => Value::Array(items.iter().map(|_| Value::Null).collect()),
        Value::Object(map) => {
            let shape: Map<String, Value> =
                map.keys().map(|key| (key.clone(), Value::Null)).collect();
            Value::Object(shape)
        }
        _ => Value::Null,
    }
}

/// The request path only: no scheme, host, query or fragment.
pub fn safe_url(url: &str) -> String {
    let trimmed = url.split(['?', '#']).next().unwrap_or(url);
    if let Some((_, rest)) = trimmed.split_once("://") {
        return match rest.find('/') {
            Some(index) => rest[index..].to_owned(),
            None => "/".to_owned(),
        };
    }
    if trimmed.starts_with('/') {
        return trimmed.to_owned();
    }
    match trimmed.find('/') {
        Some(index) => trimmed[index..].to_owned(),
        None => "/".to_owned(),
    }
}

fn normalize(key: &str) -> String {
    key.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn sensitive_key(key: &str) -> bool {
    let key = normalize(key);
    if key.is_empty() {
        return false;
    }
    const EXACT: &[&str] = &[
        "viewerid",
        "ownerviewerid",
        "partnerviewerid",
        "viewerids",
        "userid",
        "accountid",
        "playerid",
        "ownerid",
        "trainerid",
        "friendid",
        "sid",
        "xsid",
        "xhachimisid",
        "cookie",
        "cookies",
        "setcookie",
        "bearer",
        "session",
        "sessionid",
        "sessionticket",
        "ticket",
        "token",
        "authtoken",
        "accesstoken",
        "refreshtoken",
        "authorization",
        "ip",
        "ipaddress",
        "remoteaddr",
        "clientip",
        "device",
        "deviceid",
        "devicename",
        "devicesubtype",
        "steamid",
        "installid",
        "macaddress",
        "advertisingid",
        "idfa",
        "idfv",
        "imei",
        "androidid",
        "oaid",
        "openudid",
        "useragent",
        "viewername",
        "ownername",
        "username",
        "trainername",
        "nickname",
        "comment",
        "profilecomment",
        "profile",
        "deckname",
        "planname",
        "plandescription",
        "teamname",
        "birthday",
        "birth",
        "birthyear",
        "birthmonth",
        "age",
        "gender",
    ];
    if EXACT.contains(&key.as_str()) {
        return true;
    }
    if key.starts_with("device")
        || key.starts_with("steam")
        || key.starts_with("install")
        || key.starts_with("birth")
    {
        return true;
    }
    if key.contains("hachimi")
        || key.contains("session")
        || key.contains("token")
        || key.contains("ticket")
        || key.contains("authorization")
        || key.contains("cookie")
        || key.contains("bearer")
    {
        return true;
    }
    if key.contains("viewerid")
        || key.contains("userid")
        || key.contains("accountid")
        || key.contains("playerid")
    {
        return true;
    }
    if key.contains("deviceid")
        || key.contains("steamid")
        || key.contains("installid")
        || key.contains("macaddress")
    {
        return true;
    }
    if key.contains("ipaddress") || key.contains("clientip") || key.contains("remoteaddr") {
        return true;
    }
    key.contains("comment")
}

fn ip_replacement(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.parse::<IpAddr>().is_ok() {
        return Some("[redacted-ip]".to_owned());
    }
    if let Some((host, port)) = trimmed.rsplit_once(':') {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.parse::<IpAddr>().is_ok() && port.parse::<u16>().is_ok() {
            return Some("[redacted-ip]".to_owned());
        }
    }
    if let Some((_, rest)) = trimmed.split_once("://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        let host = host.rsplit('@').next().unwrap_or(host);
        let host = host.split(':').next().unwrap_or(host);
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.parse::<IpAddr>().is_ok() {
            return Some("[redacted-ip]".to_owned());
        }
    }
    for token in trimmed.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '.' || ch == ':')) {
        if token.parse::<IpAddr>().is_ok() {
            return Some("[redacted-ip]".to_owned());
        }
        if let Some((host, port)) = token.rsplit_once(':') {
            let host = host.trim_start_matches('[').trim_end_matches(']');
            if host.parse::<IpAddr>().is_ok() && port.parse::<u16>().is_ok() {
                return Some("[redacted-ip]".to_owned());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redacts_values_and_keeps_shape() {
        let mut value = json!({
            "viewer_id": 123,
            "owner_name": "someone",
            "support_card_array": [
                {"support_card_id": 30289, "owner_viewer_id": 0, "is_rental": false}
            ],
            "summary": [{"viewer_id": 7, "name": "player", "card_id": 100101}],
            "trained_chara_id": 42,
            "succession_trained_chara_id_1": 1120,
            "succession_trained_chara_data": {
                "succession_trained_chara_array": [
                    {
                        "name": "parent",
                        "owner_viewer_id": 9,
                        "trained_chara_id": 42,
                        "nickname_id": 1
                    }
                ]
            },
            "succession_deck_last_used": [
                {"user_info_at_friend": {"name": "friend", "viewer_id": 9}}
            ],
            "chara_info": {"name": "game text"},
            "ip": "1.2.3.4",
            "note": "client 1.2.3.4",
            "client_port": "at 1.2.3.4:443 now",
            "X-Hachimi-sid": "secret",
            "cookie": "session=abc",
            "nested": {"viewer_id": 1, "keep": 2}
        });
        scrub(&mut value);

        assert_eq!(value["viewer_id"], Value::Null);
        assert_eq!(value["owner_name"], json!("[redacted]"));
        assert_eq!(
            value["support_card_array"][0]["support_card_id"],
            json!(30289)
        );
        assert_eq!(
            value["support_card_array"][0]["owner_viewer_id"],
            Value::Null
        );
        assert_eq!(value["support_card_array"][0]["is_rental"], json!(false));
        assert_eq!(value["summary"][0]["viewer_id"], Value::Null);
        assert_eq!(value["summary"][0]["name"], json!("[redacted]"));
        assert_eq!(value["summary"][0]["card_id"], json!(100101));
        assert_eq!(value["trained_chara_id"], json!(42));
        assert_eq!(value["succession_trained_chara_id_1"], json!(1120));
        assert_eq!(
            value["succession_trained_chara_data"]["succession_trained_chara_array"][0]["name"],
            json!("[redacted]")
        );
        assert_eq!(
            value["succession_trained_chara_data"]["succession_trained_chara_array"][0]
                ["owner_viewer_id"],
            Value::Null
        );
        assert_eq!(
            value["succession_trained_chara_data"]["succession_trained_chara_array"][0]
                ["trained_chara_id"],
            json!(42)
        );
        assert_eq!(
            value["succession_trained_chara_data"]["succession_trained_chara_array"][0]
                ["nickname_id"],
            json!(1)
        );
        assert_eq!(
            value["succession_deck_last_used"][0]["user_info_at_friend"]["name"],
            json!("[redacted]")
        );
        assert_eq!(
            value["succession_deck_last_used"][0]["user_info_at_friend"]["viewer_id"],
            Value::Null
        );
        assert_eq!(value["chara_info"]["name"], json!("game text"));
        assert_eq!(value["ip"], json!("[redacted-ip]"));
        assert_eq!(value["note"], json!("[redacted-ip]"));
        assert_eq!(value["client_port"], json!("[redacted-ip]"));
        assert_eq!(value["X-Hachimi-sid"], json!("[redacted]"));
        assert_eq!(value["cookie"], json!("[redacted]"));
        assert_eq!(value["nested"]["viewer_id"], Value::Null);
        assert_eq!(value["nested"]["keep"], json!(2));
    }

    #[test]
    fn keeps_the_shape_of_a_sensitive_container() {
        let mut value = json!({"device": {"id": 1, "name": "phone"}});
        scrub(&mut value);
        assert_eq!(value["device"]["id"], Value::Null);
        assert_eq!(value["device"]["name"], Value::Null);
    }

    #[test]
    fn safe_url_drops_scheme_host_query_and_fragment() {
        assert_eq!(
            safe_url("https://api.example/umamusume/single_mode/start?viewer_id=1#x"),
            "/umamusume/single_mode/start"
        );
        assert_eq!(
            safe_url("http://192.168.1.5:8080/umamusume/single_mode/start"),
            "/umamusume/single_mode/start"
        );
        assert_eq!(
            safe_url("/umamusume/single_mode/start?x=1"),
            "/umamusume/single_mode/start"
        );
        assert_eq!(safe_url("https://api.example"), "/");
    }
}
