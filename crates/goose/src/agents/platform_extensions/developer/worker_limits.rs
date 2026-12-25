//! Resource limits for delegated Developer commands. A worker can issue
//! several shell calls together, so a limit on model sessions isn't enough.
use crate::config::Config;
use std::sync::LazyLock;
use tokio::sync::{Semaphore, SemaphorePermit};

static SHELLS: LazyLock<Option<Semaphore>> = LazyLock::new(|| {
    Config::global()
        .get_param::<usize>("GOOSE_TEAM_MAX_SHELLS")
        .ok()
        .filter(|n| *n > 0)
        .map(|parallel| Semaphore::new(parallel.min(Semaphore::MAX_PERMITS)))
});

pub(super) async fn slot() -> Option<SemaphorePermit<'static>> {
    let slots = SHELLS.as_ref()?;
    slots.acquire().await.ok()
}

#[cfg(target_os = "linux")]
pub(super) async fn over_budget(group: u32) -> String {
    let Some(limit) = *linux::LIMIT_KIB else {
        return std::future::pending().await;
    };
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let used = tokio::task::spawn_blocking(move || {
            linux::group_kib(std::path::Path::new("/proc"), group)
        })
        .await
        .unwrap_or_default();
        if used > limit {
            return format!("Stopped worker shell. Its process group used about {} MiB of resident memory and swap (limit {} MiB). Reduce build parallelism or batch size before retrying.", used / 1024, limit / 1024);
        }
    }
}

#[cfg(any(target_os = "linux", test))]
mod linux {
    use std::fs;
    use std::path::Path;

    #[cfg(target_os = "linux")]
    pub(super) static LIMIT_KIB: super::LazyLock<Option<u64>> = super::LazyLock::new(|| {
        super::Config::global()
            .get_param::<u64>("GOOSE_TEAM_SHELL_MEMORY_MB")
            .ok()
            .filter(|n| *n > 0)
            .map(|mb| mb.saturating_mul(1024))
    });

    fn kib(status: &str, key: &str) -> Option<u64> {
        status
            .lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    }

    // Linux stat field 2 (comm) can contain spaces and closing parentheses.
    // Only sample the group created for this call by ShellProcess. This is a
    // watchdog, not an accounting boundary. RSS can include shared mappings.
    pub(super) fn group_kib(root: &Path, group: u32) -> u64 {
        let mut total = 0u64;
        for entry in fs::read_dir(root).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
                continue;
            }
            let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let pgid = stat
                .rsplit_once(')')
                .and_then(|(_, fields)| fields.split_whitespace().nth(2))
                .and_then(|v| v.parse::<u32>().ok());
            if pgid != Some(group) {
                continue;
            }
            if let Ok(status) = fs::read_to_string(entry.path().join("status")) {
                for key in ["VmRSS:", "VmSwap:"] {
                    total = total.saturating_add(kib(&status, key).unwrap_or_default());
                }
            }
        }
        total
    }

    #[test]
    fn worker_shell_counts_group_children_and_swap_only() {
        let root = tempfile::tempdir().unwrap();
        for (pid, group) in [(42, 42), (43, 42), (44, 99)] {
            let dir = root.path().join(pid.to_string());
            fs::create_dir(&dir).unwrap();
            fs::write(
                dir.join("stat"),
                format!("{pid} (my ) build) R 1 {group} 18 100"),
            )
            .unwrap();
            fs::write(
                dir.join("status"),
                "VmSize:   90000 kB\nVmRSS:\t3000 kB\nVmSwap:\t400 kB\n",
            )
            .unwrap();
        }
        assert_eq!(group_kib(root.path(), 42), 6800);
        assert_eq!(group_kib(root.path(), 123), 0);
    }
}
