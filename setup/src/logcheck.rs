const EXPECTED_HOOKS: [&str; 5] = [
    "CompressRequest",
    "DecompressResponse",
    "Post",
    "get_bytes",
    "Dispose",
];

const LOAD_MARKER: &str = "loading (plugin API";
const READY_MARKER: &str = "career_capture: ready, every single-mode call will be recorded";

#[derive(Debug, Clone, PartialEq, Eq)]
enum FailureKind {
    AlreadyOwned,
    MethodNotFound,
    ClassMissing,
    EngineFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    Ready {
        line_number: usize,
        line: String,
    },
    Partial {
        line_number: usize,
        line: String,
        details: Vec<String>,
    },
    NotLoaded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenSignal {
    Working,
    Unavailable,
    NotReported,
}

fn hook_starting_after(line: &str, marker: &str) -> Option<&'static str> {
    let rest = line.split_once(marker)?.1;
    EXPECTED_HOOKS
        .iter()
        .copied()
        .find(|hook| rest.starts_with(hook))
}

fn is_plugin_line(line: &str) -> bool {
    if line.contains("] career_capture: ") {
        return true;
    }
    let trimmed = line.trim_start();
    trimmed.starts_with("career_capture: ") || trimmed.starts_with("career_capture ")
}

fn hook_failure_kind(line: &str, hook: &str) -> FailureKind {
    if line.contains("another loaded plugin already owns this hook address")
        || line.contains("another recorder plugin may already own it")
    {
        return FailureKind::AlreadyOwned;
    }
    let marker = format!("career_capture: could not hook {hook}");
    let reason = line
        .split_once(&marker)
        .map(|(_, rest)| rest.trim_start_matches(':').trim().to_owned())
        .unwrap_or_default();
    FailureKind::EngineFailed(reason)
}

fn latest_load(lines: &[&str]) -> Option<usize> {
    lines
        .iter()
        .rposition(|line| is_plugin_line(line) && line.contains(LOAD_MARKER))
}

pub fn screen_signal(text: &str) -> ScreenSignal {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = latest_load(&lines) else {
        return ScreenSignal::NotReported;
    };
    let mut signal = ScreenSignal::NotReported;
    for raw in &lines[start..] {
        let line = raw.trim_end();
        if !is_plugin_line(line) {
            continue;
        }
        if line.contains("career_capture: screen signal working") {
            signal = ScreenSignal::Working;
        } else if line.contains("career_capture: screen signal unavailable") {
            signal = ScreenSignal::Unavailable;
        }
    }
    signal
}

pub fn check_log(text: &str) -> CheckOutcome {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = latest_load(&lines) else {
        return CheckOutcome::NotLoaded;
    };

    let mut ready: Option<(usize, String)> = None;
    let mut hooked: Vec<&'static str> = Vec::new();
    let mut failures: Vec<(&'static str, FailureKind)> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut last_line_number = start + 1;
    let mut last_line = lines[start].trim().to_owned();

    for (offset, raw) in lines[start..].iter().enumerate() {
        let line_number = start + offset + 1;
        let line = raw.trim_end();
        if !is_plugin_line(line) {
            continue;
        }
        last_line_number = line_number;
        last_line = line.to_owned();

        if line.contains(READY_MARKER) {
            ready = Some((line_number, line.to_owned()));
        }
        if let Some(hook) = hook_starting_after(line, "career_capture: hooked ") {
            if !hooked.contains(&hook) {
                hooked.push(hook);
            }
        }
        if let Some(hook) = hook_starting_after(line, "career_capture: could not hook ") {
            failures.push((hook, hook_failure_kind(line, hook)));
        }
        if let Some(hook) = hook_starting_after(line, "career_capture: class missing for ") {
            failures.push((hook, FailureKind::ClassMissing));
        }
        for hook in EXPECTED_HOOKS {
            if line.contains(&format!("career_capture: {hook} not found")) {
                failures.push((hook, FailureKind::MethodNotFound));
            }
        }
        if line.contains("career_capture: disabled by config") {
            push_note(
                &mut notes,
                "Cause: career_capture is disabled by its config.",
            );
        }
        if line.contains("career_capture: writer did not start") {
            push_note(&mut notes, "Cause: the writer thread could not be started.");
        }
        if line.contains("career_capture: il2cpp GCHandle entries missing") {
            push_note(
                &mut notes,
                "Cause: the il2cpp GC handle helpers were missing, so capture stopped before any hook was attempted.",
            );
        }
        if line.contains("career_capture: game assemblies not loaded yet, hooks deferred") {
            push_note(
                &mut notes,
                "The plugin deferred hook installation until the game assemblies load.",
            );
        } else if line.contains("career_capture: game assemblies not loaded yet") {
            push_note(
                &mut notes,
                "The plugin logged that the game assemblies were not loaded yet.",
            );
        }
        if line.contains("career_capture: game assemblies missing and no game-init callback") {
            push_note(
                &mut notes,
                "Cause: the game assemblies were missing and no game-init callback was available.",
            );
        }
        if line.contains("career_capture: panic:") || line.contains("career_capture: init panicked")
        {
            push_note(&mut notes, "The plugin logged a panic after loading.");
        }
    }

    if let Some((line_number, line)) = ready {
        return CheckOutcome::Ready { line_number, line };
    }

    let mut details = Vec::new();
    let mut missing_without_result = Vec::new();
    for hook in EXPECTED_HOOKS {
        if hooked.contains(&hook) {
            continue;
        }
        match failures
            .iter()
            .rev()
            .find(|(failed, _)| *failed == hook)
            .map(|(_, kind)| kind.clone())
        {
            Some(FailureKind::AlreadyOwned) => details.push(format!(
                "{hook} is missing: another loaded plugin already owns that hook address (Hachimi allows one hook per address)."
            )),
            Some(FailureKind::MethodNotFound) => details.push(format!(
                "{hook} is missing: the method was not found in the game assembly. Likely cause: a game update or a changed method signature."
            )),
            Some(FailureKind::ClassMissing) => details.push(format!(
                "{hook} is missing: its game class was not found. Likely cause: a game update or an unexpected game assembly."
            )),
            Some(FailureKind::EngineFailed(reason)) if reason.is_empty() => details.push(format!(
                "{hook} is missing: the plugin's own hook engine failed. The other hooks can still install."
            )),
            Some(FailureKind::EngineFailed(reason)) => details.push(format!(
                "{hook} is missing: the plugin's own hook engine failed ({reason}). The other hooks can still install."
            )),
            None => missing_without_result.push(hook),
        }
    }
    if !missing_without_result.is_empty() {
        details.push(format!(
            "No hook result was logged for: {}. Likely cause: hook installation stopped early or the game exited before hooks finished.",
            missing_without_result.join(", ")
        ));
    }
    if details.is_empty() {
        details.push(
            "All 5 hooks were logged as hooked, but no ready line followed. Likely cause: the game exited or the log was cut off before the ready line."
                .to_owned(),
        );
    }
    details.extend(notes);

    CheckOutcome::Partial {
        line_number: last_line_number,
        line: last_line,
        details,
    }
}

fn push_note(notes: &mut Vec<String>, note: &str) {
    let owned = note.to_owned();
    if !notes.contains(&owned) {
        notes.push(owned);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL_PARTIAL_LOG: &str = "\
2026-12-20T21:10:00.0000000Z [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
2026-12-20T21:10:00.1000000Z [INFO] career_capture: career_capture: base=C:\\Game\\hachimi, output=career_capture, capture_all=false, enabled=true
2026-12-20T21:10:01.0000000Z [WARN] career_capture: career_capture: could not hook CompressRequest (another recorder plugin may already own it)
2026-12-20T21:10:01.1000000Z [INFO] career_capture: career_capture: hooked DecompressResponse
2026-12-20T21:10:01.2000000Z [INFO] career_capture: career_capture: hooked Post
2026-12-20T21:10:01.3000000Z [INFO] career_capture: career_capture: hooked get_bytes
2026-12-20T21:10:01.4000000Z [INFO] career_capture: career_capture: hooked Dispose
2026-12-20T21:10:01.5000000Z [WARN] career_capture: career_capture: 4 of 5 HTTP hooks installed, capture is partial
2026-12-20T21:10:01.6000000Z [WARN] career_capture: career_capture: hooks are incomplete, capture may be partial
";

    #[test]
    fn real_partial_log_is_not_ready_even_though_already_contains_ready() {
        match check_log(REAL_PARTIAL_LOG) {
            CheckOutcome::Partial {
                line_number,
                line,
                details,
            } => {
                assert_eq!(line_number, 9);
                assert!(line.contains("hooks are incomplete"));
                let joined = details.join("\n");
                assert!(joined.contains("CompressRequest is missing"));
                assert!(joined.contains("another loaded plugin already owns"));
                assert!(!joined.contains("Request bodies"));
                assert!(!joined.contains("DecompressResponse is missing"));
                assert!(!joined.contains("No hook result was logged"));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn ready_log_returns_ready_line() {
        let log = "\
12:00:00 [INFO] Hachimi Edge v0.34.3
12:00:01 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
12:00:02 [INFO] career_capture: career_capture: hooked CompressRequest
12:00:02 [INFO] career_capture: career_capture: hooked DecompressResponse
12:00:02 [INFO] career_capture: career_capture: hooked Post
12:00:02 [INFO] career_capture: career_capture: hooked get_bytes
12:00:02 [INFO] career_capture: career_capture: hooked Dispose
12:00:02 [INFO] career_capture: career_capture: HTTP hooks installed
12:00:02 [INFO] career_capture: career_capture: ready, every single-mode call will be recorded
12:00:03 [INFO] other_plugin: loaded next to career_capture and ready to mention it
";
        match check_log(log) {
            CheckOutcome::Ready { line_number, line } => {
                assert_eq!(line_number, 9);
                assert!(line.contains(READY_MARKER));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn only_the_latest_load_counts() {
        let old_ready = "\
12:00:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
12:00:01 [INFO] career_capture: career_capture: ready, every single-mode call will be recorded
";
        let new_partial = "\
12:05:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
12:05:01 [WARN] career_capture: career_capture: could not hook CompressRequest (another recorder plugin may already own it)
";
        let combined = format!("{old_ready}{new_partial}");
        assert!(matches!(check_log(&combined), CheckOutcome::Partial { .. }));

        let new_ready = format!(
            "{new_partial}{old_ready}12:06:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)\n"
        );
        assert!(matches!(
            check_log(&new_ready),
            CheckOutcome::Partial { .. }
        ));

        let partial_then_ready = format!(
            "{new_partial}12:06:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)\n12:06:01 [INFO] career_capture: career_capture: ready, every single-mode call will be recorded\n"
        );
        match check_log(&partial_then_ready) {
            CheckOutcome::Ready { line_number, .. } => assert_eq!(line_number, 4),
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn missing_load_line_is_not_loaded_even_with_other_ready_lines() {
        let log = "\
12:00:00 [INFO] Hachimi Edge v0.34.3
12:00:01 [INFO] another_plugin: ready to record
";
        assert_eq!(check_log(log), CheckOutcome::NotLoaded);
        assert_eq!(check_log(""), CheckOutcome::NotLoaded);
    }

    #[test]
    fn reports_screen_signal_from_latest_load() {
        let working = "\
12:00:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
12:00:01 [INFO] career_capture: career_capture: screen signal working
";
        assert_eq!(screen_signal(working), ScreenSignal::Working);

        let unavailable = "\
12:00:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
12:00:01 [WARN] career_capture: career_capture: screen signal unavailable: present callback registration failed
";
        assert_eq!(screen_signal(unavailable), ScreenSignal::Unavailable);
        assert_eq!(
            screen_signal(&format!("{working}{unavailable}")),
            ScreenSignal::Unavailable
        );

        let older = "\
12:00:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
12:00:01 [INFO] career_capture: career_capture: ready, every single-mode call will be recorded
";
        assert_eq!(screen_signal(older), ScreenSignal::NotReported);
        assert_eq!(screen_signal(""), ScreenSignal::NotReported);
    }

    #[test]
    fn reports_own_hook_engine_failure_and_keeps_other_hook_results() {
        let log = "\
12:00:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
12:00:01 [WARN] career_capture: career_capture: could not hook CompressRequest: MinHook create failed: MH_ERROR_UNSUPPORTED_FUNCTION
12:00:01 [INFO] career_capture: career_capture: hooked DecompressResponse
12:00:01 [INFO] career_capture: career_capture: hooked Post
12:00:01 [INFO] career_capture: career_capture: hooked get_bytes
12:00:01 [INFO] career_capture: career_capture: hooked Dispose
12:00:01 [WARN] career_capture: career_capture: 4 of 5 HTTP hooks installed, capture is partial
";
        match check_log(log) {
            CheckOutcome::Partial { details, .. } => {
                let joined = details.join("\n");
                assert!(joined.contains("CompressRequest is missing"));
                assert!(joined.contains("own hook engine failed"));
                assert!(joined.contains("MinHook create failed: MH_ERROR_UNSUPPORTED_FUNCTION"));
                assert!(!joined.contains("another loaded plugin"));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn reports_method_and_class_failures_with_causes() {
        let log = "\
12:00:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
12:00:01 [WARN] career_capture: career_capture: class missing for CompressRequest
12:00:01 [WARN] career_capture: career_capture: DecompressResponse not found
12:00:01 [WARN] career_capture: career_capture: 3 of 5 HTTP hooks installed, capture is partial
";
        match check_log(log) {
            CheckOutcome::Partial { details, .. } => {
                let joined = details.join("\n");
                assert!(joined.contains("CompressRequest is missing: its game class was not found"));
                assert!(joined.contains("DecompressResponse is missing: the method was not found"));
                assert!(joined.contains("game update"));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn reports_early_disabled_and_missing_gchandle_causes() {
        let disabled = "\
12:00:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
12:00:01 [INFO] career_capture: career_capture: disabled by config
";
        match check_log(disabled) {
            CheckOutcome::Partial { details, .. } => {
                let joined = details.join("\n");
                assert!(joined.contains("disabled by its config"));
                assert!(joined
                    .contains("CompressRequest, DecompressResponse, Post, get_bytes, Dispose"));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        let gchandle = "\
12:47:00 [INFO] career_capture: career_capture 0.2.0: loading (plugin API v3, built for v3)
12:47:01 [ERROR] career_capture: career_capture: il2cpp GCHandle entries missing, capture disabled
12:47:01 [WARN] career_capture: career_capture: hooks are incomplete, capture may be partial
";
        match check_log(gchandle) {
            CheckOutcome::Partial { details, .. } => {
                let joined = details.join("\n");
                assert!(joined.contains("GC handle helpers were missing"));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }
}
