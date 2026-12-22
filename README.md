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

### Setup exe (Windows Steam Global)

Run `career_capture_setup.exe`. It is one file and carries the plugin DLL. It finds the game folder from Steam, accepts `--game-dir <folder>` to override that lookup, and refuses to change anything while a process is running from that folder.

What the setup does:

- Detects an existing Hachimi install in the game root as `cri_mana_vpx.dll`, `winhttp.dll` or `UnityPlayer.dll`, confirmed by its version resource or Hachimi strings. A real game DLL is ignored. It reports whether the file is official Hachimi Edge, a fork or an unrecognized Hachimi build, with its version when readable.
- When Hachimi is absent, asks before downloading (skip with `--yes`), fetches the latest official release from `kairusds/Hachimi-Edge` through the GitHub API, checks the downloaded files against the release `sha256.json` and `blake3.json` manifests, and runs the official `hachimi_installer.exe` in its CLI mode to place `cri_mana_vpx.dll` in the game folder. When the official installer cannot complete, it copies the verified `hachimi.dll` as `cri_mana_vpx.dll`, the Steam file name in the Hachimi Windows guide.
- Copies `career_capture.dll` into the game folder, replacing it when the bundled DLL differs. An existing `hachimi\career_capture.json` is left unchanged, so plugin settings survive an update.
- Backs up `hachimi\config.json` to `hachimi\config.json.bak-<timestamp>` before editing it and adds `career_capture.dll` to the top-level `load_libraries` list, keeping every other key, value and key order. When `hachimi\config.json` is absent, it writes a minimal file containing only `load_libraries`, which Hachimi accepts because every other config field has a default.
- Writes `hachimi\career_capture.json` with the defaults from Configuration only when the file is absent.
- Leaves everything untouched on a second run and prints that nothing was changed.

Options:

| Option | Effect |
|---|---|
| `--game-dir <folder>` | Use this folder instead of Steam lookup. It must contain `UmamusumePrettyDerby.exe`. |
| `--yes` | Do not ask before downloading Hachimi Edge. |
| `--uninstall` | Remove `career_capture.dll` from `load_libraries` and delete `career_capture.dll`. Hachimi, `config.json` and the plugin settings and recordings stay. |
| `--check` | Read `hachimi.log` from the last career_capture load line and report ready (exit 0), loaded but partial (exit 2, naming the missing hooks and likely cause) or not loaded (exit 1). It also prints one screen signal line saying working, unavailable or not reported, without changing the exit code. Hachimi writes `hachimi.log` only when `enable_file_logging` is true in `hachimi\config.json`. |

Build the setup exe:

```powershell
cargo build --release -p career-capture-setup
```

The output is `target\release\career_capture_setup.exe`. The setup package's build script builds the plugin cdylib for the current target into `target\setup-plugin` and embeds `career_capture.dll` from that build.

### Manual install

1. Build the DLL:
   ```powershell
   cargo build --release
   ```
   The output is `target\release\career_capture.dll`.
2. Copy `career_capture.dll` into the game folder, next to `UmamusumePrettyDerby.exe`.
3. If Hachimi is not installed, follow the [Hachimi Edge Windows guide](https://hachimi.noccu.art/docs/hachimi/installing-windows.html). For Steam Global, the file is `cri_mana_vpx.dll` in the game folder.
4. Add the file name to `load_libraries` at the top level of `hachimi\config.json`:
   ```json
   "load_libraries": [
     "career_capture.dll"
   ]
   ```
   Keep the existing entries in the list.
5. Start the game. With file logging enabled, the plugin logs `career_capture: ready, every single-mode call will be recorded` in `hachimi.log`.

The plugin loads with Hachimi. It does not need a server, a proxy or a separate process.

## Configuration

The optional file is `hachimi\career_capture.json`. Missing fields use the defaults:

```json
{
  "enabled": true,
  "output_dir": "career_capture",
  "capture_all": false,
  "launch": []
}
```

| Field | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Set to `false` to load the plugin without hooks or launch entries. |
| `output_dir` | `career_capture` | Directory under `hachimi`. An absolute path is used as is. |
| `capture_all` | `false` | Record every `/umamusume/` call, not only `single_mode`. |
| `launch` | `[]` | Programs to start when the game starts. See [Start the advisor with the game](#start-the-advisor-with-the-game). |

Restart the game after changing the file. The plugin reads it once at load.

The old `keep_raw` key is ignored. Raw request and response bodies are never written.

## Start the advisor with the game

The optional `launch` list starts programs when the game starts. The plugin starts them in list order from a background thread at the end of init, so put the advisor before the overlay. It does not stop them. Pass `--exit-with-pid {game_pid}` so the advisor and the overlay stop when the game process ends.

The setup exe does not write `launch` entries. Add them to `hachimi\career_capture.json` by hand.

```json
{
  "launch": [
    {
      "name": "advisor",
      "exe": "E:\\Uma-Career-Advisor\\.venv\\Scripts\\python.exe",
      "args": [
        "-W", "ignore", "-m", "uma_advisor.overlay.live",
        "--capture", "{capture_dir}",
        "--feed", "127.0.0.1:8765",
        "--exit-with-pid", "{game_pid}"
      ],
      "cwd": "E:\\Uma-Career-Advisor-overlay",
      "env": {
        "PYTHONPATH": "E:\\Uma-Career-Advisor-overlay\\src",
        "PYTHONUTF8": "1"
      },
      "log": "E:\\Uma-Career-Advisor-overlay\\advisor.log",
      "window": false
    },
    {
      "name": "overlay",
      "exe": "E:\\Uma-Career-Advisor\\.venv\\Scripts\\python.exe",
      "args": [
        "-m", "uma_advisor.overlay.window",
        "--feed", "127.0.0.1:8765",
        "--exit-with-pid", "{game_pid}"
      ],
      "cwd": "E:\\Uma-Career-Advisor-overlay",
      "env": {
        "PYTHONPATH": "E:\\Uma-Career-Advisor-overlay\\src",
        "PYTHONUTF8": "1"
      },
      "window": false
    }
  ]
}
```

Replace the `E:\` paths with your install locations. Use `python.exe` with `"window": false`, not `pythonw.exe`: a Python 3.13 venv `pythonw.exe` starts the base `python.exe`, which opens a visible console window when `CREATE_NO_WINDOW` is inherited from the game. Entries use these fields:

| Field | Default | Meaning |
|---|---|---|
| `name` | required | Name used in the log line. |
| `exe` | required | Absolute path to an existing file. An entry whose `exe` fails this check is skipped with a log line. |
| `args` | `[]` | Arguments passed as an argv list without a shell. |
| `cwd` | none | Working directory for the program. |
| `env` | `{}` | Variables added to the environment the plugin inherits. A name that already exists is replaced. |
| `log` | none | File that receives the program's stdout and stderr, appended. Without it, the program's stdout and stderr are not redirected. |
| `window` | `false` | `false` passes `CREATE_NO_WINDOW`. `true` lets Windows create a console window for a console program. |

Placeholders are replaced in `args` only. `{game_pid}` is the game process id and `{capture_dir}` is the capture folder, the folder that holds `session.json` and the career folders. The command line is quoted with the Windows argv rules.

The plugin writes one line per entry to `hachimi.log` with the pid or the error, for example when `cwd` does not exist:

```text
career_capture: launch advisor pid 12345
career_capture: launch overlay failed: CreateProcessW: The directory name is invalid. (os error 267)
```

A skipped entry logs `career_capture: launch <name> skipped: <reason>`. A malformed entry logs `career_capture: launch entry <number> skipped: <reason>` at config load.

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

## Session

On load the plugin writes `<output_dir>\session.json` for the advisor, next to the career folders:

```json
{"schema":1,"pid":1234,"in_career":true,"view":1101,"at":1797824903147}
```

`in_career` is false on the title, home and every other screen outside a career, including `SingleModeStart` (the trainee and deck selection). It is true on the other `SingleMode...` career screens and keeps the last answer on shared race and story screens and on unknown `ViewId` values. `view` is the game's `ViewId` from `Gallop.SceneManager.GetCurrentViewId`. The file is written through `session.json.tmp` and renamed only when the answer changes. On plugin start it holds false and `Title` (2). If the screen reader cannot start or read, the plugin logs one warning, writes `in_career` as `null` once, and keeps the HTTP hooks working. It logs `screen signal working` once on the first successful reading. If no reading succeeds in the first 60 seconds, it logs the warning and writes `null`, then keeps polling and writes the real answer when a reading succeeds. The reader uses the Hachimi present callback to schedule a main-thread read at most four times a second through `il2cpp_schedule_on_thread`. Nothing personal is written.

## Privacy

The plugin does not capture or write HTTP headers. A session ticket in a header such as `X-Hachimi-sid` was never in the file. It writes only the decoded request and response bodies and the request path.

Before writing a record, it keeps the JSON shape but replaces client-identifying values:

- Account and viewer ids: `viewer_id`, `owner_viewer_id`, `partner_viewer_id`, `user_id`, `account_id`, `player_id`, `trainer_id`, `owner_id`.
- Session, auth, and credential values: `sid`, `session_id`, `session_ticket`, `ticket`, `token`, `auth_token`, `access_token`, `refresh_token`, `authorization`, `cookie`, `bearer`, `auth_key`, `credential`, `password`.
- Names and profile text: `viewer_name`, `owner_name`, `user_name`, any other key ending in `user_name` such as `chained_user_name` and `request_user_name`, `trainer_name`, `owner_trainer_name`, `nickname`, `comment`, `profile`, `deck_name`, `plan_name`, `plan_description`, `team_name`, and `name` when the same object holds an account id or sits inside a friend, support-rental, follower, circle or ranking structure. Other free text keys such as `message`, `introduction`, `description`, `title` and `note` are masked inside those structures too. Inside `circle_info` every string value is masked.
- Player, club and share identifiers: `viewer_id` variants, `trainer_id`, `owner_id`, `friend_id`, `circle_id`, `club_id`, leader ids, `partner_id`, and other-player-prefixed trained character ids (`owner_trained_chara_id`, `partner_trained_chara_id`, `target_trained_chara_id`). Inside `circle_info` every id-like key is masked except training ids.
- Device values: `device_id`, `device_name`, `device_subtype`, `graphics_device_name`, `platform_os_version`, `carrier`, `steam_id`, `install_id`, `mac_address`, `advertising_id`, `adid`, `imei`, `android_id`, `oaid`, `user_agent`.
- Click telemetry: `button_info`, a JSON string that carries click positions and a viewer id.
- Network values: `ip`, `ip_address`, `remote_addr`, `client_ip`.
- Personal details: `birthday`, `birth`, any other key containing `birth` such as `user_birth`, `age`, `gender`, `sex`.

A redacted scalar becomes `null` or `[redacted]`. An object or array under one of those keys keeps its keys and length, with `null` values. Any string that is an IP address, an IP with a port, or a URL whose host is an IP becomes `[redacted-ip]`.

The record's `url` is the path only. The scheme, host, query and fragment are dropped, so a private server address or a query token is not saved.

Game ids needed for training remain: `card_id`, `support_card_id`, `chara_id`, `skill_id`, `scenario_id`, `route_id`, `single_mode_chara_id`, `training_partner_id`, `trained_chara_id`, `succession_trained_chara_id_1`, `succession_trained_chara_id_2` and similar. Plain game data names such as `chara_info.name` or a card name inside `user_support_card` remain when their key and container mark them as game data. Timestamps and the career folder name also remain.

Binary MessagePack values become `[binary omitted]`. Extension values become `[ext omitted: <kind>]`.

The redaction matches key names, known friend, support-rental, follower, circle and ranking structures, a `name` beside an account id, and IP strings. It does not detect an identifier embedded in free text, or a map keyed by an account id. Do not treat the output as formally anonymous.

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
- `CompressRequest` uses this plugin's own MinHook instance, so another plugin that hooks the same method can load before or after this plugin and both detours run. If another plugin disables or removes the first-installed `CompressRequest` hook later, MinHook restores the bytes that hook saved, so the detour installed later stops running. Re-enabling the first hook restores only the first hook. Hachimi's interceptor allows one hook per method address for `DecompressResponse`, `Post`, `get_bytes` and `Dispose`, so another plugin that owns one of those methods prevents only that hook.
- A request that never gets a response is written on `Dispose` or when a retry replaces it, with `error`. A request that is still open when the game exits is lost.
- Redaction is best effort by key name and IP value. It does not inspect free text, map keys or binary data for identifiers.
- The plugin does not upload anything.

## Build and test

```powershell
cargo build --release
cargo build --release -p career-capture-setup
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

The plugin is MPL-2.0, like Hachimi Edge.

## Verification

The plugin has not been run against the live game in this checkout. To verify a build, start the game and check `hachimi.log` for `career_capture: ready`. Start a career, play one training turn and one event choice, then check `api.jsonl` for an `exec_command` record and a `check_event` record with `choice_number`. A record with `"response": null` and an `error` that starts with `disposed` means the game sent the request but did not receive a response.
