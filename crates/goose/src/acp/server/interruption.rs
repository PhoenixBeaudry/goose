//! Attribute a dead HTTP run only to a verified failure of the exact systemd
//! service invocation that accepted it. Never read or forward arbitrary logs.
fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn invocation_id() -> Option<String> {
    std::env::var("INVOCATION_ID")
        .ok()
        .filter(|id| valid_id(id))
}

pub(super) async fn was_oom_killed(invocation: Option<&str>, since_unix_secs: i64) -> bool {
    if !cfg!(target_os = "linux") || since_unix_secs <= 0 {
        return false;
    }
    let Some(id) = invocation.filter(|id| valid_id(id)) else {
        return false;
    };
    // Use trusted journal metadata from the service manager. Avoid inferring
    // OOM from an arbitrary process exiting with status 137 or a lost socket.
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        for (scope, field) in [
            ("--user", "USER_INVOCATION_ID"),
            ("--system", "INVOCATION_ID"),
        ] {
            let output = tokio::process::Command::new("/usr/bin/journalctl")
                .args([
                    scope,
                    "--no-pager",
                    "--quiet",
                    "--lines=1",
                    "--output=cat",
                    r"--grep=: Failed with result 'oom-kill'\.$",
                ])
                .arg(format!("--since=@{since_unix_secs}"))
                .arg(format!("{field}={id}"))
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .output()
                .await;
            if output.is_ok_and(|out| out.status.success() && is_oom_message(&out.stdout)) {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false)
}

fn is_oom_message(line: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(line) else {
        return false;
    };
    let Some(unit) = text
        .trim_end()
        .strip_suffix(".service: Failed with result 'oom-kill'.")
    else {
        return false;
    };
    !unit.is_empty() && !unit.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_exact_invocation_and_service_failure() {
        assert!(valid_id("abcd1234abcd1234abcd1234abcd1234"));
        assert!(!valid_id(""));
        assert!(!valid_id("--system"));
        assert!(is_oom_message(
            b"goose-server.service: Failed with result 'oom-kill'.\n"
        ));
        assert!(!is_oom_message(
            b"goose-server.service: Main process exited, code=killed, status=9/KILL"
        ));
        assert!(!is_oom_message(b"Out of memory"));
        assert!(!is_oom_message(
            b"Subprocess said goose.service: Failed with result 'oom-kill'."
        ));
    }

    #[tokio::test]
    async fn no_invocation_has_no_known_cause() {
        assert!(!was_oom_killed(None, 1234).await);
        assert!(!was_oom_killed(Some("untrusted"), 1234).await);
    }
}
