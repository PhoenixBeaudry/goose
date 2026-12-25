//! A task lives with its child session. Only running processes, budgets and the
//! tail of the live transcript are kept in memory.
mod question;
mod runner;
mod tools;
pub(crate) use question::{ask_user, question_tool};
pub(crate) use runner::{team, Team, Workers};
pub(crate) use tools::{team_call, team_tool};

use crate::config::Config;
use crate::session::extension_data::ExtensionState;
use crate::session::{Session, SessionManager, SessionType};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Task {
    pub title: String,
    pub role: String,
    pub depends_on: Vec<String>,
    pub files: Vec<String>,
    pub acceptance: String,
    pub status: String,
    pub result: Option<String>,
    pub depth: usize,
    pub background: bool,
    pub external: bool,
}

impl ExtensionState for Task {
    const EXTENSION_NAME: &'static str = "agent_task";
    const VERSION: &'static str = "v1";
}

pub(crate) fn task(session: &Session) -> Option<Task> {
    (session.session_type == SessionType::SubAgent)
        .then(|| Task::from_extension_data(&session.extension_data))
        .flatten()
}

pub(crate) fn can_delegate(parent: &Session) -> bool {
    if parent.session_type != SessionType::SubAgent {
        return true;
    }
    task(parent).is_some_and(|t| t.role == "coordinator" && !t.external && t.depth < max_depth())
}

pub(crate) fn external_allowed(provider_name: &str) -> bool {
    Config::global()
        .get_param::<String>("GOOSE_TEAM_ACP_PROVIDERS")
        .is_ok_and(|list| list.split(',').any(|name| name.trim() == provider_name))
}

fn max_depth() -> usize {
    Config::global()
        .get_param::<usize>("GOOSE_MAX_AGENT_DEPTH")
        .unwrap_or(1)
        .clamp(1, 8)
}

pub(super) fn normalized_path(root: &Path, path: &str) -> Result<PathBuf> {
    let root = root.canonicalize()?;
    let destination = root.join(path);
    ensure!(
        destination.starts_with(&root) && destination != root,
        "Expected a file in the task directory"
    );
    let mut current = root.clone();
    for part in destination.strip_prefix(&root)?.components() {
        let Component::Normal(name) = part else {
            anyhow::bail!("Invalid file path")
        };
        current.push(name);
        if let Ok(meta) = current.symlink_metadata() {
            ensure!(!meta.is_symlink(), "Symlinks are not allowed in task paths");
        }
    }
    ensure!(!current.is_dir(), "Expected a file path");
    Ok(current)
}

impl Task {
    pub fn restricted(&self) -> bool {
        self.role != "generalist" || !self.files.is_empty()
    }

    pub fn permits(&self, name: &str) -> bool {
        if !self.restricted() {
            return true;
        }
        match name {
            "tree" | "team" | "ask_user" | "final_output" => true,
            "delegate" => self.role == "coordinator",
            "shell" => self.role == "tester",
            "edit" | "write" => !self.files.is_empty(),
            _ => false,
        }
    }

    pub fn instructions(&self) -> String {
        let brief = match self.role.as_str() {
            "architect" => "Plan the implementation and dependencies. Report trade-offs and risks.",
            "reviewer" => "Independently check the work. Report concrete findings with paths and evidence.",
            "researcher" => "Investigate the question and report evidence with sources.",
            "engineer" => "Implement the requested change and report modified files and verification.",
            "tester" => "Verify the changes with focused tests. Report exact failures and reproduction steps.",
            "coordinator" => "Break the assignment into independent tasks. Delegate, reconcile results and verify completion.",
            _ => "",
        };
        let mut parts = vec![brief.to_string()];
        if self.restricted() {
            parts.push(
                "Use team(action=read, path=...) to inspect project text files if available."
                    .into(),
            );
        }
        if !self.files.is_empty() {
            parts.push(format!("Only edit these files: {}", self.files.join(", ")));
        }
        if !self.acceptance.is_empty() {
            parts.push(format!("Acceptance criteria: {}", self.acceptance));
        }
        parts.retain(|s| !s.is_empty());
        parts.join("\n")
    }

    pub async fn validate(
        &mut self,
        manager: &SessionManager,
        parent: &Session,
        directory: &Path,
    ) -> Result<()> {
        ensure!(
            can_delegate(parent),
            "Delegation is unavailable for this role or depth"
        );
        self.depth = task(parent).map_or(1, |p| p.depth + 1);
        ensure!(self.depth <= max_depth(), "Delegation depth exceeded");
        ensure!(
            matches!(
                self.role.as_str(),
                "generalist"
                    | "coordinator"
                    | "engineer"
                    | "architect"
                    | "reviewer"
                    | "researcher"
                    | "tester"
            ),
            "Unknown worker role"
        );
        ensure!(
            self.role != "engineer" || !self.files.is_empty(),
            "Supply files for an engineer"
        );
        ensure!(
            self.files.is_empty() || matches!(self.role.as_str(), "generalist" | "engineer"),
            "Only engineers or generalists can own files"
        );
        ensure!(
            self.files.len() <= 64 && self.depends_on.len() <= 32 && self.acceptance.len() <= 4096,
            "Task definition too large"
        );
        for file in &mut self.files {
            let canonical = normalized_path(directory, file)?;
            *file = canonical
                .strip_prefix(directory.canonicalize()?)?
                .to_string_lossy()
                .into_owned();
        }
        self.files.sort();
        self.files.dedup();
        self.depends_on.sort();
        self.depends_on.dedup();
        for id in &self.depends_on {
            let other = manager.get_session(id, false).await?;
            ensure!(
                other.parent_session_id.as_deref() == Some(&parent.id) && task(&other).is_some(),
                "Dependencies must be existing tasks of the same coordinator"
            );
        }
        self.status = if self.depends_on.is_empty() {
            "queued"
        } else {
            "blocked"
        }
        .into();
        Ok(())
    }
}
