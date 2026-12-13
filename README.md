# Career capture

A Hachimi Edge plugin that records every single-mode API call in a career. Each JSONL line holds the request the game sent (the action and, for an event, `choice_number`) and the response it received (the state). The records come from HTTP hooks, not from polling game memory, so a turn is not missed while the game runs.

Before a line is written, client-identifying values are redacted and the request URL is reduced to its path. The JSON shape stays, so keys and array lengths remain usable.

## What it records

The plugin hooks five methods:

- `Gallop.HttpHelper.CompressRequest` in `umamusume.dll`: the request body before compression.
- `Cute.Http.WWWRequest.Post` in `Cute.Http.Assembly.dll`: the request URL and the compressed body identity.
- `Cute.Http.WWWRequest.get_bytes`: the compressed response body.
- `Gallop.HttpHelper.DecompressResponse`: the response body after decompression.
- `Cute.Http.WWWRequest.Dispose`: a request that ended without a response.

The request and response are MessagePack. The plugin decodes both to JSON with `rmpv` and writes one line per call. The request side carries the decision: `command_type`, `command_id`, `command_group_id`, `select_id` and `current_turn` for `exec_command`, and `event_id`, `chara_id`, `choice_number` and `current_turn` for `check_event`. The response side carries the state, including `chara_info`, `home_info` and `unchecked_event_array`.

Only URLs that contain `/umamusume/` and `single_mode` are recorded. Set `capture_all` to true to record every `/umamusume/` call.

## Install

1. Build the DLL:
   ```powershell
   cargo build --release
   ```
   The output is `target\release\career_capture.dll`.
2. Copy `career_capture.dll` into the game folder, next to `UmamusumePrettyDerby.exe`.
3. Add the file name to `load_libraries` in `hachimi\config.json`:
   ```json
   "load_libraries": [
     "career_capture.dll"
   ]
   ```
   Keep the existing entries in the list.
4. Start the game. The plugin logs `career_capture ... ready` in `hachimi.log`.

The plugin loads with Hachimi. It does not need a server, a proxy or a separate process.

## Configuration

The optional file is `hachimi\career_capture.json`. Missing fields use the defaults:

```json
{
  "enabled": true,
  "output_dir": "career_capture",
  "capture_all": false
}
```

| Field | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Set to `false` to load the plugin without hooks. |
| `output_dir` | `career_capture` | Directory under `hachimi`. An absolute path is used as is. |
| `capture_all` | `false` | Record every `/umamusume/` call, not only `single_mode`. |

Restart the game after changing the file. The plugin reads it once at load.

The old `keep_raw` key is ignored. Raw request and response bodies are never written.

## Output

A career is written under its start time and ids:

```text
hachimi\career_capture\<start_time>-card<card_id>-scenario<scenario_id>\
  manifest.json
  api.jsonl
```

`start_time` comes from `chara_info.start_time` in the first response that contains it, usually `single_mode/load` or `single_mode/start`. The folder name replaces characters outside `A-Z`, `a-z`, `0-9`, `-`, `_` and `.` with `_`. If no response names a career after 128 calls, records go to `unknown-<epoch_ms>`.

Each line in `api.jsonl` is one call:

```json
{"v":1,"seq":12,"at":1765500000000,"endpoint":"exec_command","url":"/umamusume/single_mode/exec_command","turn":42,"request":{"command_type":1,"command_id":101,"select_id":0,"current_turn":42},"response":{"data":{"chara_info":{"turn":43}}},"career":{"card_id":100101,"scenario_id":1,"start_time":"2026-12-12T00:00:00"}}
```

The example is shortened. `request` and `response` keep the game's shape, with identifying values redacted. `turn` is `request.current_turn`, else `response.data.chara_info.turn`. `seq` increases with each record. `at` is Unix time in milliseconds. A request without a response gets `"response": null` and an `error`.

If MessagePack decoding fails, the record keeps `request_error` or `response_error`. The body is not written.

## Privacy

The plugin does not capture or write HTTP headers. A session ticket in a header such as `X-Hachimi-sid` was never in the file. It writes only the decoded request and response bodies and the request path.

Before writing a record, it keeps the JSON shape but replaces client-identifying values:

- Account and viewer ids: `viewer_id`, `owner_viewer_id`, `partner_viewer_id`, `user_id`, `account_id`, `player_id`, `trainer_id`, `owner_id`.
- Session and auth values: `sid`, `session_id`, `session_ticket`, `ticket`, `token`, `auth_token`, `access_token`, `refresh_token`, `authorization`, `cookie`, `bearer`.
- Names and profile text: `viewer_name`, `owner_name`, `user_name`, `trainer_name`, `nickname`, `comment`, `profile`, `deck_name`, `plan_name`, `plan_description`, `team_name`, and `name` when the same object holds an account id.
- Device values: `device_id`, `device_name`, `device_subtype`, `steam_id`, `install_id`, `mac_address`, `advertising_id`, `imei`, `android_id`, `oaid`, `user_agent`.
- Network values: `ip`, `ip_address`, `remote_addr`, `client_ip`.
- Personal details: `birthday`, `birth`, `age`, `gender`.

A redacted scalar becomes `null` or `[redacted]`. An object or array under one of those keys keeps its keys and length, with `null` values. Any string that is an IP address, an IP with a port, or a URL whose host is an IP becomes `[redacted-ip]`.

The record's `url` is the path only. The scheme, host, query and fragment are dropped, so a private server address or a query token is not saved.

Game ids needed for training remain: `card_id`, `support_card_id`, `chara_id`, `skill_id`, `scenario_id`, `route_id`, `single_mode_chara_id`, `trained_chara_id`, `succession_trained_chara_id_1`, `succession_trained_chara_id_2` and similar. Timestamps and the career folder name also remain.

Binary MessagePack values become `[binary omitted]`. Extension values become `[ext omitted: <kind>]`.

The redaction matches key names, a `name` beside an account id, and IP strings. It does not detect a `name` that is not beside an account id, an id embedded in free text, or a map keyed by an account id. Do not treat the output as formally anonymous.

Files written by an earlier build are not rewritten. Delete the old output directory if those files may hold identifiers.

## Initial career state

The `single_mode/start` record holds the initial state in `response.data`:

- `chara_info.support_card_array`: the six deck entries, each with `position`, `support_card_id`, `limit_break_count`, `exp`, `rental_type` and `is_rental`. `owner_viewer_id` is present but redacted to `null`.
- `chara_info.succession_trained_chara_id_1` and `chara_info.succession_trained_chara_id_2`: the legacy parent ids.
- `chara_info`: turn 1 stats, skills, skill tips, aptitudes, scenario, route and `start_time`.
- `home_info` and `unchecked_event_array`: the first commands and pending events.

`pre_single_mode/index` is also captured because its URL contains `single_mode`. Its response carries `succession_trained_chara_data` with the parent factors, skills and race results when present, and `friend_support_card_data` with the support card collection. Its account ids and player names are redacted. Its `endpoint` is only `index`, so filter on `url` when you need it.

The `single_mode/start` request was `{}` in the captured official traffic I checked. Read the deck and legacy from the response, not from `request`.

If the plugin loads mid-career, the `single_mode/load` response still has `chara_info.support_card_array` and the two parent ids. It holds the current state, not the turn 1 state, so start the career with the plugin loaded when the initial stats matter.

## Limits

- Calls made before the plugin loads are not recorded. The game does not replay them.
- If another plugin already hooks `CompressRequest` or `DecompressResponse`, Hachimi rejects this plugin's hook on that method. Remove the other recorder or turn off its turn recording. The response side can still work without the request side, but `request` is then null.
- A request that never gets a response is written on `Dispose` or when a retry replaces it, with `error`. A request that is still open when the game exits is lost.
- Redaction is best effort by key name and IP value. It does not inspect free text, map keys or binary data for identifiers.
- The plugin does not upload anything.

## Build and test

```powershell
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
```

The plugin is MPL-2.0, like Hachimi Edge.

## Verification

The plugin has not been run against the live game in this checkout. To verify a build, start the game and check `hachimi.log` for `career_capture: ready`. Start a career, play one training turn and one event choice, then check `api.jsonl` for an `exec_command` record and a `check_event` record with `choice_number`. A record with `"response": null` and an `error` that starts with `disposed` means the game sent the request but did not receive a response.
