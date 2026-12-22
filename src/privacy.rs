//! Redact client-identifying values while keeping the shape of the game's JSON.
//!
//! Keys stay in place and arrays keep their length. Sensitive scalars become `null` or `[redacted]`,
//! IP strings become `[redacted-ip]`, and game ids used for training are left alone.

use std::net::IpAddr;

use serde_json::{Map, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    Normal,
    OtherPlayer,
    Circle,
}

pub fn scrub(value: &mut Value) {
    scrub_with(value, Context::Normal);
}

fn scrub_with(value: &mut Value, context: Context) {
    if context == Context::Circle && matches!(value, Value::String(_)) {
        *value = redacted(value);
        return;
    }
    match value {
        Value::Object(map) => {
            let account = map.keys().any(|key| account_key(key));
            for (key, child) in map.iter_mut() {
                let norm = normalize(key);
                let circle_string = context == Context::Circle && matches!(child, Value::String(_));
                let profile_text = context != Context::Normal && free_text_key(&norm);
                let account_name = context == Context::Normal && account && norm == "name";
                if sensitive_key(key)
                    || (context == Context::Circle && circle_id_key(&norm))
                    || profile_text
                    || account_name
                    || circle_string
                {
                    *child = redacted(child);
                } else {
                    let child_context = child_context(&norm, context);
                    scrub_with(child, child_context);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                scrub_with(item, context);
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

fn child_context(key: &str, parent: Context) -> Context {
    if parent == Context::Circle {
        return Context::Circle;
    }
    if key.contains("circleinfo") || key.contains("clubinfo") {
        return Context::Circle;
    }
    if other_player_container(key) {
        return Context::OtherPlayer;
    }
    if parent == Context::OtherPlayer && !game_data_container(key) {
        return Context::OtherPlayer;
    }
    Context::Normal
}

fn other_player_container(key: &str) -> bool {
    key.contains("friend")
        || key.contains("follow")
        || key.contains("rental")
        || key.contains("circle")
        || key.contains("club")
        || key.contains("ranking")
        || key.contains("leaderboard")
        || key.contains("ranklist")
        || key.contains("rankdata")
        || key.contains("rankinfo")
        || key.contains("rankuser")
        || key.contains("userrank")
        || key.contains("userinfo")
        || key.contains("ownerinfo")
        || key.contains("partnerowner")
        || key.contains("practicepartner")
        || key.contains("recommendpartner")
}

fn game_data_container(key: &str) -> bool {
    const PARTS: &[&str] = &[
        "chara",
        "character",
        "card",
        "support",
        "skill",
        "factor",
        "race",
        "program",
        "scenario",
        "course",
        "track",
        "item",
        "event",
        "story",
        "preset",
        "master",
    ];
    PARTS.iter().any(|part| key.contains(part))
}

fn free_text_key(key: &str) -> bool {
    if game_data_name_key(key) {
        return false;
    }
    const EXACT: &[&str] = &[
        "name",
        "message",
        "introduction",
        "intro",
        "description",
        "desc",
        "greeting",
        "signature",
        "bio",
        "title",
        "text",
        "note",
        "memo",
        "about",
        "aboutme",
        "statusmessage",
    ];
    EXACT.contains(&key)
        || key.ends_with("name")
        || key.contains("comment")
        || key.contains("profile")
        || key.contains("introduction")
        || key.contains("description")
        || key.contains("message")
        || key.contains("greeting")
        || key.contains("signature")
        || key.contains("title")
}

fn game_data_name_key(key: &str) -> bool {
    const SUFFIXES: &[&str] = &[
        "cardname",
        "charaname",
        "charactername",
        "supportcardname",
        "scenarioname",
        "skillname",
        "racename",
        "programname",
        "trackname",
        "coursename",
        "factorname",
        "itemname",
        "eventname",
        "storyname",
        "talentname",
        "conditionname",
        "aptitudename",
    ];
    SUFFIXES.iter().any(|suffix| key.ends_with(suffix))
}

fn circle_id_key(key: &str) -> bool {
    key.ends_with("id") && !training_id_key(key)
}

fn training_id_key(key: &str) -> bool {
    const EXACT: &[&str] = &[
        "cardid",
        "supportcardid",
        "charaid",
        "singlemodecharaid",
        "scenarioid",
        "routeid",
        "routeraceid",
        "trainingpartnerid",
        "trainedcharaid",
        "successiontrainedcharaid1",
        "successiontrainedcharaid2",
        "skillid",
        "factorid",
        "programid",
        "raceid",
        "raceinstanceid",
        "raceprogramid",
        "itemid",
        "coursetrackid",
        "trackid",
        "difficultyid",
        "eventid",
        "storyid",
    ];
    EXACT.contains(&key)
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
        "graphicsdevicename",
        "platformosversion",
        "carrier",
        "buttoninfo",
        "steamid",
        "installid",
        "macaddress",
        "advertisingid",
        "adid",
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
        "ownertrainername",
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
        "sex",
    ];
    if EXACT.contains(&key.as_str()) {
        return true;
    }
    if key.starts_with("device")
        || key.starts_with("steam")
        || key.starts_with("install")
        || key.contains("birth")
    {
        return true;
    }
    // The game prefixes user_name with the object that owns it.
    if key.ends_with("username") {
        return true;
    }
    // Account auth keys and data-link passwords travel in request bodies.
    if key.contains("authkey") || key.contains("credential") || key.contains("password") {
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
    if (key.contains("circle") || key.contains("club") || key.contains("leader"))
        && key.ends_with("id")
    {
        return true;
    }
    if key == "partnerid" {
        return true;
    }
    if key.ends_with("trainedcharaid")
        && ["owner", "partner", "target", "friend", "leader", "rental"]
            .iter()
            .any(|prefix| key.starts_with(prefix))
    {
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
    fn redacts_account_auth_keys_and_data_link_passwords() {
        let mut value = json!({
            "auth_key": "account-auth-key",
            "authkey": "legacy-auth-key",
            "dmm_auth_key": "dmm-auth-key",
            "credential": "data-link-credential",
            "data_link_password": "data-link-password",
            "password": "account-password",
            "login": {
                "auth_key": "nested-auth-key",
                "credential": {"id": "credential-id", "secret": "credential-secret"},
                "password": ["first", "second"]
            },
            "chara_info": {"card_id": 100101}
        });
        scrub(&mut value);

        assert_eq!(value["auth_key"], json!("[redacted]"));
        assert_eq!(value["authkey"], json!("[redacted]"));
        assert_eq!(value["dmm_auth_key"], json!("[redacted]"));
        assert_eq!(value["credential"], json!("[redacted]"));
        assert_eq!(value["data_link_password"], json!("[redacted]"));
        assert_eq!(value["password"], json!("[redacted]"));
        assert_eq!(value["login"]["auth_key"], json!("[redacted]"));
        assert_eq!(value["login"]["credential"]["id"], Value::Null);
        assert_eq!(value["login"]["credential"]["secret"], Value::Null);
        assert_eq!(value["login"]["password"], json!([null, null]));
        assert_eq!(value["chara_info"]["card_id"], json!(100101));

        let line = value.to_string();
        for secret in [
            "account-auth-key",
            "legacy-auth-key",
            "dmm-auth-key",
            "data-link-credential",
            "data-link-password",
            "account-password",
            "nested-auth-key",
            "credential-id",
            "credential-secret",
        ] {
            assert!(
                !line.contains(secret),
                "{secret} reached the record: {line}"
            );
        }
    }

    #[test]
    fn redacts_device_fingerprint_fields() {
        // The common request block the game sends with every career call.
        let button_info = r#"{"ViewerId":123456789012,"DeviceId":4,"ScenarioId":5,"ClickPosX":9528888,"ClickPosY":1053333}"#;
        let mut value = json!({
            "button_info": button_info,
            "carrier": "Example Carrier",
            "graphics_device_name": "Example Graphics Device",
            "platform_os_version": "Example OS 15.0 (64bit)",
            "device": 4,
            "device_id": "0123456789abcdef0123456789abcdef01234567",
            "device_name": "Example Board (Example Vendor)",
            "ip_address": "192.0.2.10",
            "locale": "JPN",
            "current_turn": 42
        });
        scrub(&mut value);

        for key in [
            "button_info",
            "carrier",
            "graphics_device_name",
            "platform_os_version",
        ] {
            assert_eq!(value[key], json!("[redacted]"), "{key} is a fingerprint");
        }
        assert_eq!(value["device"], Value::Null);
        assert_eq!(value["device_id"], json!("[redacted]"));
        assert_eq!(value["device_name"], json!("[redacted]"));
        assert_eq!(value["ip_address"], json!("[redacted-ip]"));
        assert_eq!(value["locale"], json!("JPN"));
        assert_eq!(value["current_turn"], json!(42));

        let line = value.to_string();
        for leaked in [
            "123456789012",
            "Example Carrier",
            "Example Graphics",
            "Example OS",
            "9528888",
            "0123456789abcdef",
            "192.0.2",
        ] {
            assert!(
                !line.contains(leaked),
                "{leaked} reached the record: {line}"
            );
        }
    }

    #[test]
    fn redacts_owner_trainer_name_in_race_responses() {
        // RaceHorseData names the horse's trainer and its owner's trainer in two separate keys.
        let mut value = json!({
            "data": {
                "race_start_params_array": [{
                    "race_id": 1,
                    "race_horse_data_array": [{
                        "frame_order": 1,
                        "chara_id": 100101,
                        "card_id": 100101,
                        "trainer_name": "Trainer Alpha",
                        "owner_trainer_name": "Trainer Beta",
                        "owner_viewer_id": 123456789012i64
                    }]
                }]
            }
        });
        scrub(&mut value);

        let horse = &value["data"]["race_start_params_array"][0]["race_horse_data_array"][0];
        assert_eq!(horse["trainer_name"], json!("[redacted]"));
        assert_eq!(
            horse["owner_trainer_name"],
            json!("[redacted]"),
            "owner_trainer_name holds a player name"
        );
        assert_eq!(horse["owner_viewer_id"], Value::Null);
        assert_eq!(horse["frame_order"], json!(1));
        assert_eq!(horse["chara_id"], json!(100101));

        let line = value.to_string();
        for leaked in ["Trainer Alpha", "Trainer Beta"] {
            assert!(
                !line.contains(leaked),
                "{leaked} reached the record: {line}"
            );
        }
    }

    #[test]
    fn redacts_personal_fields_from_account_and_load_index_payloads() {
        // /umamusume/load/index and the account chain send these in plain snake_case keys.
        let mut value = json!({
            "adid": "example-ad-id",
            "user_birth": 19900102,
            "user_info": {"sex": 2, "viewer_id": 123456789012i64},
            "chained_user_name": "Chained Trainer",
            "request_user_name": "Requesting Trainer",
            "current_turn": 7
        });
        scrub(&mut value);

        assert_eq!(value["adid"], json!("[redacted]"));
        assert_eq!(value["user_birth"], Value::Null);
        assert_eq!(value["user_info"]["sex"], Value::Null);
        assert_eq!(value["chained_user_name"], json!("[redacted]"));
        assert_eq!(value["request_user_name"], json!("[redacted]"));
        assert_eq!(value["current_turn"], json!(7));

        let line = value.to_string();
        for leaked in [
            "example-ad-id",
            "19900102",
            "Chained Trainer",
            "Requesting Trainer",
        ] {
            assert!(
                !line.contains(leaked),
                "{leaked} reached the record: {line}"
            );
        }
    }

    #[test]
    fn redacts_other_player_free_text_and_ids_in_social_structures() {
        let mut value = json!({
            "training_partner_id": 123,
            "data": {
                "friend_support_card_data": {
                    "summary_user_info_array": [{
                        "viewer_id": 100000000001i64,
                        "name": "Friend Trainer Secret",
                        "user_support_card": {
                            "support_card_id": 30028,
                            "limit_break_count": 4,
                            "exp": 118185,
                            "name": "Kitasan Black"
                        },
                        "circle_info": {
                            "circle_id": 900001,
                            "name": "Secret Club Name",
                            "comment": "Secret Club Comment",
                            "introduction": "Secret Club Intro",
                            "leader_id": 900002,
                            "leader_viewer_id": 900003,
                            "leader_name": "Secret Leader",
                            "leader_trained_chara_id": 900004,
                            "leader_info": {
                                "name": "Nested Leader",
                                "leader_id": 900005
                            },
                            "circle_rank": 3,
                            "member_count": 30
                        }
                    }]
                },
                "friend_support_card_info": {
                    "viewer_id": 100000000002i64,
                    "support_card_id": 30028,
                    "name": "Friend Card Owner Secret"
                },
                "rental_succession_trained_chara": {
                    "viewer_id": 100000000003i64,
                    "trained_chara_id": 424242,
                    "is_circle_member": false,
                    "name": "Rental Owner Secret"
                },
                "follow_user_chara_array": [{
                    "viewer_id": 100000000004i64,
                    "trained_chara_id": 515151,
                    "owner_viewer_id": 100000000005i64,
                    "owner_trained_chara_id": 616161,
                    "name": "Follower Secret",
                    "comment": "Follower Comment",
                    "card_id": 100101,
                    "chara_id": 1001
                }],
                "practice_partner_owner_info_array": [{
                    "partner_trained_chara_id": 717171,
                    "owner_viewer_id": 100000000006i64,
                    "owner_name": "Partner Owner Secret",
                    "owner_trained_chara_id": 818181,
                    "friend_state": 1,
                    "owner_comment": "Partner Owner Comment"
                }],
                "circle_user_partner_chara_array": [{
                    "viewer_id": 100000000007i64,
                    "trained_chara_id": 919191,
                    "name": "Circle Partner Secret",
                    "card_id": 100201
                }],
                "ranking_user_array": [{
                    "viewer_id": 100000000008i64,
                    "name": "Ranking Trainer Secret",
                    "trainer_name": "Ranking Trainer Name",
                    "comment": "Ranking Comment",
                    "message": "Ranking Message",
                    "description": "Ranking Description",
                    "rank": 1,
                    "score": 12345,
                    "card_id": 100301,
                    "chara_name": "Special Week"
                }],
                "chara_info": {"name": "Plain Game Chara", "card_id": 100101}
            }
        });
        scrub(&mut value);

        assert_eq!(value["training_partner_id"], json!(123));

        let friend = &value["data"]["friend_support_card_data"]["summary_user_info_array"][0];
        assert_eq!(friend["viewer_id"], Value::Null);
        assert_eq!(friend["name"], json!("[redacted]"));
        assert_eq!(friend["user_support_card"]["support_card_id"], json!(30028));
        assert_eq!(friend["user_support_card"]["limit_break_count"], json!(4));
        assert_eq!(friend["user_support_card"]["exp"], json!(118185));
        assert_eq!(friend["user_support_card"]["name"], json!("Kitasan Black"));

        let circle = &friend["circle_info"];
        assert_eq!(circle["name"], json!("[redacted]"));
        assert_eq!(circle["comment"], json!("[redacted]"));
        assert_eq!(circle["introduction"], json!("[redacted]"));
        assert_eq!(circle["circle_id"], Value::Null);
        assert_eq!(circle["leader_id"], Value::Null);
        assert_eq!(circle["leader_viewer_id"], Value::Null);
        assert_eq!(circle["leader_name"], json!("[redacted]"));
        assert_eq!(circle["leader_trained_chara_id"], Value::Null);
        assert_eq!(circle["leader_info"]["name"], json!("[redacted]"));
        assert_eq!(circle["leader_info"]["leader_id"], Value::Null);
        assert_eq!(circle["circle_rank"], json!(3));
        assert_eq!(circle["member_count"], json!(30));

        let info = &value["data"]["friend_support_card_info"];
        assert_eq!(info["viewer_id"], Value::Null);
        assert_eq!(info["support_card_id"], json!(30028));
        assert_eq!(info["name"], json!("[redacted]"));

        let rental = &value["data"]["rental_succession_trained_chara"];
        assert_eq!(rental["viewer_id"], Value::Null);
        assert_eq!(rental["trained_chara_id"], json!(424242));
        assert_eq!(rental["is_circle_member"], json!(false));
        assert_eq!(rental["name"], json!("[redacted]"));

        let follower = &value["data"]["follow_user_chara_array"][0];
        assert_eq!(follower["viewer_id"], Value::Null);
        assert_eq!(follower["trained_chara_id"], json!(515151));
        assert_eq!(follower["owner_viewer_id"], Value::Null);
        assert_eq!(follower["owner_trained_chara_id"], Value::Null);
        assert_eq!(follower["name"], json!("[redacted]"));
        assert_eq!(follower["comment"], json!("[redacted]"));
        assert_eq!(follower["card_id"], json!(100101));
        assert_eq!(follower["chara_id"], json!(1001));

        let owner = &value["data"]["practice_partner_owner_info_array"][0];
        assert_eq!(owner["partner_trained_chara_id"], Value::Null);
        assert_eq!(owner["owner_viewer_id"], Value::Null);
        assert_eq!(owner["owner_name"], json!("[redacted]"));
        assert_eq!(owner["owner_trained_chara_id"], Value::Null);
        assert_eq!(owner["friend_state"], json!(1));
        assert_eq!(owner["owner_comment"], json!("[redacted]"));

        let partner = &value["data"]["circle_user_partner_chara_array"][0];
        assert_eq!(partner["viewer_id"], Value::Null);
        assert_eq!(partner["trained_chara_id"], json!(919191));
        assert_eq!(partner["name"], json!("[redacted]"));
        assert_eq!(partner["card_id"], json!(100201));

        let ranked = &value["data"]["ranking_user_array"][0];
        assert_eq!(ranked["viewer_id"], Value::Null);
        assert_eq!(ranked["name"], json!("[redacted]"));
        assert_eq!(ranked["trainer_name"], json!("[redacted]"));
        assert_eq!(ranked["comment"], json!("[redacted]"));
        assert_eq!(ranked["message"], json!("[redacted]"));
        assert_eq!(ranked["description"], json!("[redacted]"));
        assert_eq!(ranked["rank"], json!(1));
        assert_eq!(ranked["score"], json!(12345));
        assert_eq!(ranked["card_id"], json!(100301));
        assert_eq!(ranked["chara_name"], json!("Special Week"));

        assert_eq!(
            value["data"]["chara_info"]["name"],
            json!("Plain Game Chara")
        );
        assert_eq!(value["data"]["chara_info"]["card_id"], json!(100101));

        let line = value.to_string();
        for leaked in [
            "Friend Trainer Secret",
            "Secret Club Name",
            "Secret Club Comment",
            "Secret Club Intro",
            "Secret Leader",
            "Nested Leader",
            "Friend Card Owner Secret",
            "Rental Owner Secret",
            "Follower Secret",
            "Follower Comment",
            "Partner Owner Secret",
            "Partner Owner Comment",
            "Circle Partner Secret",
            "Ranking Trainer Secret",
            "Ranking Trainer Name",
            "Ranking Comment",
            "Ranking Message",
            "Ranking Description",
            "900001",
            "900002",
            "900003",
            "900004",
            "900005",
            "616161",
            "717171",
            "818181",
        ] {
            assert!(
                !line.contains(leaked),
                "{leaked} reached the record: {line}"
            );
        }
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
