use super::{task, Outcome, Report, Task};
use crate::agents::state_machine::{ends_turn, Emitter, SubagentOperation};
use crate::agents::subagent_handler::ForegroundSubagentRunner;
use crate::agents::{AgentEvent, StateMachineServices};
use crate::config::Config;
use crate::conversation::message::{Message, MessageContent};
use crate::conversation::Conversation;
use crate::providers::base::ProviderUsage;
use crate::session::{Session, SessionManager, SessionType};
use crate::utils::safe_truncate;
use anyhow::{bail, ensure, Result};
use async_trait::async_trait;
use futures::{stream, stream::BoxStream, StreamExt};
use oi_kit_agent::subagent::{SubagentOutcome, SubagentRunner, SubagentUpdate};
use rmcp::model::CallToolRequestParams;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct Workers {
    live: Mutex<HashMap<String, Worker>>,
    turns: Mutex<HashMap<String, Weak<Mutex<Budget>>>>,
    changed: Notify,
}

struct Worker {
    parent: String,
    background: bool,
    external: bool,
    running: bool,
    claims: Vec<PathBuf>,
    cancel: CancellationToken,
    budget: Arc<Mutex<Budget>>,
    recent: VecDeque<Message>,
}

struct Budget {
    tokens: i64,
    cost: f64,
    question_used: bool,
    max_tokens: i64,
    max_cost: f64,
    children: usize,
    max_children: usize,
    parallelism: usize,
    exhausted: CancellationToken,
}

fn max_parallel() -> usize {
    Config::global()
        .get_param::<usize>("GOOSE_MAX_CONCURRENT_SUBAGENTS")
        .unwrap_or(5)
        .clamp(1, 256)
}

impl Budget {
    fn new() -> Self {
        let config = Config::global();
        Self {
            tokens: 0,
            question_used: false,
            cost: 0.0,
            children: 0,
            parallelism: max_parallel(),
            max_tokens: config.get_param("GOOSE_TEAM_MAX_TOKENS").unwrap_or(0),
            max_cost: config.get_param("GOOSE_TEAM_MAX_COST").unwrap_or(0.0),
            max_children: config
                .get_param::<usize>("GOOSE_TEAM_MAX_TASKS")
                .unwrap_or(32)
                .clamp(1, 256),
            exhausted: CancellationToken::new(),
        }
    }

    fn charge(&mut self, usage: &ProviderUsage) {
        self.tokens = self.tokens.saturating_add(
            usage
                .usage
                .total_tokens
                .unwrap_or_else(|| {
                    usage
                        .usage
                        .input_tokens
                        .unwrap_or_default()
                        .saturating_add(usage.usage.output_tokens.unwrap_or_default())
                })
                .max(0),
        );
        self.cost += usage.cost.unwrap_or_default().max(0.0);
        if (self.max_tokens > 0 && self.tokens >= self.max_tokens)
            || (self.max_cost > 0.0 && self.cost >= self.max_cost)
        {
            self.exhausted.cancel();
        }
    }
}

struct Registration {
    id: String,
    services: Arc<StateMachineServices>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let workers = &self.services.workers;
        if let Some(worker) = workers.live.lock().unwrap().remove(&self.id) {
            worker.cancel.cancel();
        }
        workers.changed.notify_waiters();
    }
}

impl StateMachineServices {
    pub(super) fn reserve_question(&self, session_id: &str) -> Result<()> {
        let budget = self
            .workers
            .turns
            .lock()
            .unwrap()
            .get(session_id)
            .and_then(Weak::upgrade)
            .ok_or_else(|| anyhow::anyhow!("No interactive turn"))?;
        let mut budget = budget.lock().unwrap();
        ensure!(!budget.question_used,"Team question limit reached. Use available evidence, do independent work or report the blocker. Never infer consent.");
        budget.question_used = true;
        Ok(())
    }

    pub(super) fn team_budget(
        &self,
        root: &str,
        parallelism: Option<usize>,
    ) -> Result<serde_json::Value> {
        let budget = self
            .workers
            .turns
            .lock()
            .unwrap()
            .get(root)
            .and_then(Weak::upgrade)
            .ok_or_else(|| anyhow::anyhow!("No active team turn"))?;
        let mut budget = budget.lock().unwrap();
        if let Some(count) = parallelism {
            ensure!(
                (1..=max_parallel()).contains(&count),
                "Parallelism must be between 1 and {}",
                max_parallel()
            );
            budget.parallelism = count;
            self.workers.changed.notify_waiters();
        }
        Ok(serde_json::json!({
            "tasks":budget.children,"max_tasks":budget.max_children,"question_used":budget.question_used,
            "parallelism":budget.parallelism,"max_parallelism":max_parallel(),
            "tokens":budget.tokens,"max_tokens":budget.max_tokens,
            "reported_cost":budget.cost,"max_cost":budget.max_cost,
        }))
    }

    /// Check both at approval and dispatch. Claims may change while a
    /// user is deciding whether to approve an edit.
    pub(crate) fn check_worker_call(
        &self,
        session: &Session,
        call: &CallToolRequestParams,
    ) -> Result<()> {
        let plan = task(session);
        if let Some(plan) = &plan {
            ensure!(
                plan.permits(&call.name),
                "The {} role cannot use {}",
                plan.role,
                call.name
            );
        }
        if call.name == "tree" && plan.as_ref().is_some_and(Task::restricted) {
            let directory = call
                .arguments
                .as_ref()
                .and_then(|args| args.get("path"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Expected a project directory"))?;
            let root = session.working_dir.canonicalize()?;
            ensure!(
                root.join(directory).canonicalize()?.starts_with(&root),
                "Directory is outside this worker's project"
            );
        }
        if !matches!(call.name.as_ref(), "edit" | "write") {
            return Ok(());
        }
        let scoped = plan.as_ref().is_some_and(Task::restricted);
        if !scoped
            && self
                .workers
                .live
                .lock()
                .unwrap()
                .values()
                .all(|w| w.claims.is_empty())
        {
            return Ok(());
        }
        let path = call
            .arguments
            .as_ref()
            .and_then(|args| args.get("path"))
            .and_then(|value| value.as_str())
            .ok_or_else(|| anyhow::anyhow!("Expected a file path"))?;
        let destination = if scoped {
            super::normalized_path(&session.working_dir, path)?
        } else {
            let raw = session.working_dir.join(path);
            raw.canonicalize().unwrap_or_else(|_| {
                raw.parent()
                    .and_then(|parent| parent.canonicalize().ok())
                    .and_then(|dir| raw.file_name().map(|name| dir.join(name)))
                    .unwrap_or(raw)
            })
        };
        let live = self.workers.live.lock().unwrap();
        if scoped {
            ensure!(
                live.get(&session.id)
                    .is_some_and(|w| w.running && w.claims.contains(&destination)),
                "Worker has no active claim on this file"
            );
        }
        ensure!(
            !live
                .iter()
                .any(|(id, w)| id != &session.id && w.running && w.claims.contains(&destination)),
            "File is assigned to another worker"
        );
        Ok(())
    }

    // A stopped worker can still be persisting its terminal state or running
    // its SessionEnd hook. A resume must not race that last database write.
    pub(crate) async fn worker_ready_for_resume(&self, parent: &str, id: &str) -> bool {
        let cleanup = async {
            loop {
                let changed = self.workers.changed.notified();
                {
                    let live = self.workers.live.lock().unwrap();
                    let Some(worker) = live.get(id) else {
                        return true;
                    };
                    if worker.parent != parent || !worker.cancel.is_cancelled() {
                        return false;
                    }
                }
                changed.await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(4), cleanup)
            .await
            .unwrap_or(false)
    }

    pub(crate) fn worker_active(&self, id: &str) -> bool {
        self.workers.live.lock().unwrap().contains_key(id)
    }

    pub(crate) fn worker_messages(&self, id: &str) -> Vec<Message> {
        self.workers
            .live
            .lock()
            .unwrap()
            .get(id)
            .map(|worker| worker.recent.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub(crate) fn observe_worker(&self, id: &str, message: &Message) {
        if !message.is_user_visible() || message.is_turn_context() {
            return;
        }
        // Keep a lightweight preview only. Large artifacts and model-specific
        // reasoning belong to session storage, never to the live dashboard.
        let mut visible = Message::new(message.role.clone(), message.created, Vec::new());
        visible.id.clone_from(&message.id);
        for block in message.content.iter().take(32) {
            if matches!(
                block,
                MessageContent::Image(_)
                    | MessageContent::Document(_)
                    | MessageContent::Thinking(_)
                    | MessageContent::RedactedThinking(_)
            ) {
                continue;
            }
            let Some(mut block) = block.user_visible_content() else {
                continue;
            };
            match &mut block {
                MessageContent::Text(t) => t.text = safe_truncate(&t.text, 16384),
                MessageContent::ToolRequest(r) => {
                    r.metadata = None;
                    r.tool_meta = None;
                    if let Ok(call) = &mut r.tool_call {
                        if let Some(args) = &mut call.arguments {
                            args.retain(|key, value| {
                                matches!(
                                    key.as_str(),
                                    "path" | "file" | "command" | "query" | "summary"
                                ) && value.is_string()
                            });
                            for value in args.values_mut() {
                                if let Some(text) = value.as_str() {
                                    *value = safe_truncate(text, 1024).into();
                                }
                            }
                        }
                    }
                }
                MessageContent::ToolResponse(r) => {
                    r.metadata = None;
                    if let Ok(result) = &mut r.tool_result {
                        result.meta = None;
                        result.structured_content = None;
                        result.content = result
                            .content
                            .iter()
                            .filter_map(|block| block.as_text())
                            .take(4)
                            .map(|text| {
                                rmcp::model::ContentBlock::text(safe_truncate(&text.text, 1024))
                            })
                            .collect();
                    }
                }
                _ => {}
            }
            visible.content.push(block);
        }
        if visible.content.is_empty() {
            return;
        }
        let mut workers = self.workers.live.lock().unwrap();
        let Some(worker) = workers.get_mut(id) else {
            return;
        };
        let tail = &mut worker.recent;
        if let Some(last) = tail.back_mut() {
            if last.id.is_some()
                && last.id == visible.id
                && last.has_only_text_content()
                && visible.has_only_text_content()
            {
                let mut text = last.as_concat_text();
                text.push_str(&visible.as_concat_text());
                last.content = vec![MessageContent::text(safe_truncate(&text, 16384))];
                return;
            }
        }
        if tail.len() == 48 {
            tail.pop_front();
        }
        tail.push_back(visible);
    }

    pub(crate) fn record_worker_usage(&self, id: &str, usage: &ProviderUsage) {
        if let Some(worker) = self.workers.live.lock().unwrap().get(id) {
            worker.budget.lock().unwrap().charge(usage);
        }
    }

    pub(crate) async fn control_worker(
        &self,
        parent_id: &str,
        child_id: &str,
        action: &str,
        instruction: Option<String>,
    ) -> Result<()> {
        {
            let workers = self.workers.live.lock().unwrap();
            let worker = workers
                .get(child_id)
                .filter(|worker| worker.parent == parent_id)
                .ok_or_else(|| anyhow::anyhow!("No active worker for this coordinator"))?;
            match action {
                "cancel" => {
                    worker.cancel.cancel();
                    return Ok(());
                }
                "steer" => ensure!(
                    worker.running && !worker.external && !worker.cancel.is_cancelled(),
                    "Worker is not running or does not support steering"
                ),
                _ => bail!("Unknown worker action"),
            }
        }
        let text = instruction.as_deref().unwrap_or_default().trim();
        ensure!(
            !text.is_empty() && text.len() <= 8192,
            "Provide guidance of 1 to 8192 bytes"
        );
        self.steer(child_id, Message::user().with_text(text)).await
    }
}

pub(crate) type Team = Arc<SubagentOperation<Session>>;

pub(crate) fn team(
    services: &Arc<StateMachineServices>,
    session_id: &str,
    events: Option<mpsc::UnboundedSender<AgentEvent>>,
) -> Team {
    let budget = services
        .workers
        .live
        .lock()
        .unwrap()
        .get(session_id)
        .map(|worker| worker.budget.clone())
        .unwrap_or_else(|| Arc::new(Mutex::new(Budget::new())));
    if events.is_some() {
        let mut turns = services.workers.turns.lock().unwrap();
        turns.retain(|_, budget| budget.strong_count() > 0);
        turns.insert(session_id.to_owned(), Arc::downgrade(&budget));
    }
    let runner = ManagedRunner {
        services: services.clone(),
        inner: ForegroundSubagentRunner::new(services.clone()),
        events,
        budget,
        max_parallel: max_parallel(),
    };
    Arc::new(SubagentOperation::new(Arc::new(runner)))
}

#[derive(Clone)]
struct ManagedRunner {
    services: Arc<StateMachineServices>,
    inner: ForegroundSubagentRunner,
    events: Option<mpsc::UnboundedSender<AgentEvent>>,
    budget: Arc<Mutex<Budget>>,
    max_parallel: usize,
}

fn finished(outcome: SubagentOutcome) -> BoxStream<'static, SubagentUpdate> {
    Box::pin(stream::once(
        async move { SubagentUpdate::Finished(outcome) },
    ))
}

impl Task {
    // Use the same interpretation for a live report and one recovered from a
    // saved transcript after a restart. A returned report may describe a failure.
    fn record(&mut self, result: SubagentOutcome) -> SubagentOutcome {
        let (status, outcome, text) = match &result {
            SubagentOutcome::Completed(value) if self.report_required => {
                let Some(report) = Report::parse(value) else {
                    return self.record(SubagentOutcome::Failed(
                        "Invalid worker report. Resume with an outcome and nonempty summary."
                            .into(),
                    ));
                };
                ("completed", Some(report.outcome), Some(report.summary))
            }
            SubagentOutcome::Completed(value) => ("completed", None, Some(value.clone())),
            SubagentOutcome::Failed(err) => {
                let outcome = if self.outcome == Some(Outcome::Blocked) {
                    Outcome::Blocked
                } else {
                    Outcome::Failed
                };
                ("failed", Some(outcome), Some(err.clone()))
            }
            SubagentOutcome::Cancelled => ("cancelled", Some(Outcome::Cancelled), None),
        };
        self.status = status.into();
        self.outcome = outcome;
        self.result = text.map(|value| safe_truncate(&value, 16384));
        result
    }

    fn prerequisite_result(&self, id: &str) -> Result<&str> {
        ensure!(
            self.status == "completed",
            "Prerequisite {id} is {}. Resume it before retrying this task.",
            self.status
        );
        ensure!(
            self.report_required && self.outcome.is_some(),
            "Prerequisite {id} returned an unverified legacy or custom result. Request a fresh assignment using the default report before scheduling a dependent."
        );
        if let Some(outcome) = self.outcome.filter(|o| *o != Outcome::Succeeded) {
            bail!("Prerequisite {id} reported {outcome}. Resolve it and resume it before retrying this task.");
        }
        self.result
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Prerequisite {id} has no evidence. Resume it before retrying this task."
                )
            })
    }
}

impl ManagedRunner {
    fn register(
        &self,
        parent: &Session,
        child: &Session,
        plan: &Task,
        cancel: CancellationToken,
    ) -> Result<Registration> {
        let claims = plan
            .files
            .iter()
            .map(|path| super::normalized_path(&child.working_dir, path))
            .collect::<Result<Vec<_>>>()?;
        let mut workers = self.services.workers.live.lock().unwrap();
        ensure!(
            !workers.contains_key(&child.id),
            "Worker is already running"
        );
        let mut budget = self.budget.lock().unwrap();
        ensure!(
            budget.children < budget.max_children && !budget.exhausted.is_cancelled(),
            "Team budget exhausted"
        );
        budget.children += 1;
        workers.insert(
            child.id.clone(),
            Worker {
                parent: parent.id.clone(),
                background: plan.background,
                external: plan.external,
                running: false,
                claims,
                cancel,
                budget: self.budget.clone(),
                recent: VecDeque::new(),
            },
        );
        Ok(Registration {
            id: child.id.clone(),
            services: self.services.clone(),
        })
    }

    async fn acquire(&self, child: &Session, plan: &mut Task) -> Result<()> {
        let pool = &self.services.workers;
        loop {
            let notified = pool.changed.notified();
            {
                let mut live = pool.live.lock().unwrap();
                let worker = &live[&child.id];
                let running = live.values().filter(|other| other.running);
                let team_running = running
                    .clone()
                    .filter(|other| Arc::ptr_eq(&other.budget, &self.budget))
                    .count();
                let available = running.count() < self.max_parallel
                    && team_running < self.budget.lock().unwrap().parallelism;
                let conflict = live.values().any(|other| {
                    other.running && other.claims.iter().any(|p| worker.claims.contains(p))
                });
                if available && !conflict {
                    live.get_mut(&child.id).unwrap().running = true;
                    return Ok(());
                }
                // A coordinator awaiting a child holds its own slot. Never wait
                // recursively for a slot that an ancestor would need to release.
                ensure!(
                    plan.depth <= 1 || available,
                    "Nested worker limit reached; finish another task first"
                );
            }
            notified.await;
        }
    }

    async fn execute(
        &self,
        parent: &Session,
        child: &Session,
        plan: &mut Task,
        cancel: CancellationToken,
        events: &mpsc::UnboundedSender<AgentEvent>,
    ) -> Result<SubagentOutcome> {
        let manager = self.services.session_manager.as_ref();
        let Some(context) = cancel
            .run_until_cancelled(async {
                self.dependencies(manager, parent, plan, true).await?;
                self.acquire(child, plan).await?;
                // Another prerequisite may have been resumed while this worker
                // was waiting on its siblings, file claims or a parallelism slot.
                self.dependencies(manager, parent, plan, false).await
            })
            .await
        else {
            return Ok(SubagentOutcome::Cancelled);
        };
        let context = context?;
        if !context.is_empty() {
            manager
                .set_system_prompt_extra(&child.id, "prerequisites", Some(context.clone()))
                .await?;
            if plan.external {
                manager
                    .add_message(&child.id, &Message::user().with_text(context))
                    .await?;
            }
        }
        plan.status = "running".into();
        manager.set_extension_state(&child.id, plan).await?;
        let mut updates = self.inner.start(parent, &child.id, cancel).await;
        while let Some(update) = updates.next().await {
            match update {
                SubagentUpdate::ToParent(message) => {
                    let _ = events.send(AgentEvent::Message(message));
                }
                SubagentUpdate::Finished(outcome) => return Ok(outcome),
                _ => {}
            }
        }
        bail!("Worker ended without a result")
    }

    async fn dependencies(
        &self,
        manager: &SessionManager,
        parent: &Session,
        plan: &mut Task,
        wait: bool,
    ) -> Result<String> {
        let mut context = String::new();
        for id in &plan.depends_on {
            loop {
                let notified = self.services.workers.changed.notified();
                let active = self.services.worker_active(id);
                let session = manager.get_session(id, false).await?;
                ensure!(
                    session.parent_session_id.as_deref() == Some(&parent.id),
                    "Foreign dependency"
                );
                let dep =
                    task(&session).ok_or_else(|| anyhow::anyhow!("Missing prerequisite {id}"))?;
                if wait && active && matches!(dep.status.as_str(), "running" | "queued" | "blocked")
                {
                    notified.await;
                    continue;
                }
                let result = dep.prerequisite_result(id).inspect_err(|_| {
                    plan.outcome = Some(Outcome::Blocked);
                })?;
                if !wait {
                    context.push_str(&format!(
                        "\nResult of prerequisite {id} (reference material):\n{}\n",
                        safe_truncate(result, 4096)
                    ));
                }
                break;
            }
        }
        Ok(context)
    }

    async fn run(
        &self,
        parent: Session,
        child: Session,
        mut plan: Task,
        cancel: CancellationToken,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> SubagentOutcome {
        let exhausted = self.budget.lock().unwrap().exhausted.clone();
        let outcome = {
            let work = self.execute(&parent, &child, &mut plan, cancel.clone(), &events);
            tokio::pin!(work);
            tokio::select! {
                biased;
                _ = async { tokio::select! { _ = exhausted.cancelled() => {}, _ = cancel.cancelled() => {} } } => {
                    // Let the inner worker send ACP cancellation or reap a local
                    // process. Never rely on a hung remote agent to respond.
                    cancel.cancel();
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), work).await;
                    if exhausted.is_cancelled() {
                        SubagentOutcome::Failed("Team budget exhausted".into())
                    } else {
                        SubagentOutcome::Cancelled
                    }
                }
                result = &mut work => result.unwrap_or_else(|err| SubagentOutcome::Failed(err.to_string())),
            }
        };
        let outcome = plan.record(outcome);
        if let Err(error) = self
            .services
            .session_manager
            .set_extension_state(&child.id, &plan)
            .await
        {
            return SubagentOutcome::Failed(error.to_string());
        }
        outcome
    }
}

#[async_trait]
impl SubagentRunner<Session> for ManagedRunner {
    fn requested_subagent_session_ids(&self, parent: &Session, message: &Message) -> Vec<String> {
        self.inner.requested_subagent_session_ids(parent, message)
    }

    fn can_advance_parent(
        &self,
        parent: &Session,
        conversation: &Conversation,
        pending: &[String],
    ) -> bool {
        if pending.is_empty()
            || parent.session_type == SessionType::SubAgent
            || parent.recipe.as_ref().is_some_and(|r| r.response.is_some())
            || ends_turn(conversation.messages())
        {
            return false;
        }
        let wait = conversation.last().is_some_and(|last| last.content.iter().any(|c| {
            matches!(c, MessageContent::ToolResponse(r) if r.tool_result.as_ref().ok()
                .and_then(|result| result.meta.as_ref()).is_some_and(|meta|meta.0.contains_key("team_wait")))
        }));
        let live = self.services.workers.live.lock().unwrap();
        !wait
            && pending
                .iter()
                .all(|id| live.get(id).is_some_and(|w| w.background))
    }

    async fn start(
        &self,
        parent: &Session,
        id: &str,
        cancel: CancellationToken,
    ) -> BoxStream<'static, SubagentUpdate> {
        let Ok(child) = self.inner.load(id).await else {
            return finished(SubagentOutcome::Failed("Missing worker".into()));
        };
        if child.session_type != SessionType::SubAgent
            || child.parent_session_id.as_deref() != Some(&parent.id)
        {
            return finished(SubagentOutcome::Failed("Invalid worker ownership".into()));
        }
        let mut plan = task(&child).unwrap_or_else(|| Task {
            role: "generalist".into(),
            depth: 1,
            ..Task::default()
        });
        // A late final_output may have raced cancellation or a budget cutoff.
        // Never let replay promote that stale report to a successful worker.
        match plan.status.as_str() {
            "cancelled" => return finished(SubagentOutcome::Cancelled),
            "failed" => return finished(SubagentOutcome::Failed(plan.result.unwrap_or_default())),
            _ => {}
        }
        if let Some(output) = crate::agents::subagent_handler::worker_output(&child) {
            let recovered = plan.status != "completed";
            let outcome = plan.record(SubagentOutcome::Completed(output));
            if recovered || plan.status != "completed" {
                if let Err(error) = self
                    .services
                    .session_manager
                    .set_extension_state(id, &plan)
                    .await
                {
                    return finished(SubagentOutcome::Failed(error.to_string()));
                }
            }
            return finished(outcome);
        }
        if matches!(
            plan.status.as_str(),
            "running" | "interrupted" | "completed"
        ) {
            return finished(SubagentOutcome::Failed(
                "The previous run was interrupted. Check saved progress and explicitly resume this worker.".into()
            ));
        }
        let cancel = cancel.child_token();
        let handle = match self.register(parent, &child, &plan, cancel.clone()) {
            Ok(handle) => handle,
            Err(error) => {
                if !self.services.worker_active(&child.id) {
                    plan.record(SubagentOutcome::Failed(error.to_string()));
                    let _ = self
                        .services
                        .session_manager
                        .set_extension_state(&child.id, &plan)
                        .await;
                }
                return finished(SubagentOutcome::Failed(error.to_string()));
            }
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let events = self.events.clone().unwrap_or(tx);
        // Don't copy the parent's transcript for every queued task.
        let Ok(parent) = self
            .services
            .session_manager
            .get_session(&parent.id, false)
            .await
        else {
            return finished(SubagentOutcome::Failed("Missing parent".into()));
        };
        let mut child = child;
        child.conversation = None;
        let this = self.clone();
        let guard = cancel.clone().drop_guard();
        let task = tokio::spawn(async move {
            let _handle = handle;
            this.run(parent, child, plan, cancel, events).await
        });
        Box::pin(async_stream::stream! {
            // Dropping the parent stream cancels this task even before its
            // first poll, but still permits bounded cleanup and persistence.
            let _guard = guard;
            while let Some(event) = rx.recv().await {
                if let AgentEvent::Message(message) = event {
                    yield SubagentUpdate::ToParent(message);
                }
            }
            yield SubagentUpdate::Finished(task.await.unwrap_or_else(|e|SubagentOutcome::Failed(e.to_string())));
        })
    }

    fn on_subagent_finished(
        &self,
        id: &str,
        outcome: &SubagentOutcome,
        remaining: usize,
        emit: &Emitter,
    ) {
        self.inner
            .on_subagent_finished(id, outcome, remaining, emit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{GoosePlatform, StateMachineServicesConfig};
    use crate::config::{permission::PermissionManager, GooseMode};
    use crate::session::extension_data::ExtensionState;
    use std::time::Duration;

    #[test]
    fn usage_cancels_the_shared_budget_including_missing_total_tokens() {
        let mut usage = ProviderUsage::new("test".into(), Default::default());
        usage.usage.input_tokens = Some(8);
        usage.usage.output_tokens = Some(4);
        usage.cost = Some(0.1);
        let mut budget = Budget {
            max_tokens: 24,
            max_cost: 0.0,
            ..Budget::new()
        };
        let exhausted = budget.exhausted.clone();
        budget.charge(&usage);
        assert!(!exhausted.is_cancelled());
        budget.charge(&usage);
        assert!(exhausted.is_cancelled());
        let mut budget = Budget {
            max_tokens: 0,
            max_cost: 0.1,
            ..Budget::new()
        };
        budget.charge(&usage);
        assert!(budget.exhausted.is_cancelled());
    }

    #[test]
    fn claims_reject_traversal_and_symlink_escape() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        assert!(super::super::normalized_path(root, "../outside").is_err());
        assert!(super::super::normalized_path(root, "folder/../outside").is_err());
        assert!(super::super::normalized_path(root, "folder/file").is_ok());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.parent().unwrap(), root.join("link"))?;
            assert!(super::super::normalized_path(root, "link/file").is_err());
        }
        Ok(())
    }

    async fn fixture() -> Result<(tempfile::TempDir, ManagedRunner, Session, Session)> {
        let dir = tempfile::tempdir()?;
        let manager = Arc::new(SessionManager::new(dir.path().to_path_buf()));
        let parent = manager
            .create_session(
                dir.path().to_owned(),
                "parent".into(),
                SessionType::User,
                GooseMode::Auto,
            )
            .await?;
        let child = manager
            .create_session(
                dir.path().to_owned(),
                "first".into(),
                SessionType::SubAgent,
                GooseMode::Auto,
            )
            .await?;
        manager
            .update(&child.id)
            .parent_session_id(Some(parent.id.clone()))
            .apply()
            .await?;
        let mut config = StateMachineServicesConfig::new(
            manager.clone(),
            Arc::new(PermissionManager::new(dir.path().join("permissions"))),
            None,
            true,
            GoosePlatform::GooseCli,
        );
        config.hooks = Some(crate::hooks::HookManager::default());
        let services = StateMachineServices::with_config(config);
        let runner = ManagedRunner {
            inner: ForegroundSubagentRunner::new(services.clone()),
            services,
            events: None,
            budget: Arc::new(Mutex::new(Budget {
                parallelism: 3,
                max_children: 3,
                ..Budget::new()
            })),
            max_parallel: 3,
        };
        Ok((
            dir,
            runner,
            parent,
            manager.get_session(&child.id, false).await?,
        ))
    }

    #[test]
    fn only_a_successful_managed_report_unlocks_a_dependency() {
        for outcome in [
            Outcome::Succeeded,
            Outcome::Partial,
            Outcome::Blocked,
            Outcome::Failed,
        ] {
            let mut plan = Task {
                report_required: true,
                ..Default::default()
            };
            let output =
                serde_json::json!({"outcome":outcome,"summary":"check result"}).to_string();
            plan.record(SubagentOutcome::Completed(output));
            assert_eq!(plan.status, "completed");
            assert_eq!(plan.outcome, Some(outcome));
            assert_eq!(plan.result.as_deref(), Some("check result"));
            assert_eq!(
                plan.prerequisite_result("id").is_ok(),
                outcome == Outcome::Succeeded
            );
        }
        for output in [
            r#"{"outcome":"succeeded","summary":"   "}"#,
            r#"{"summary":"missing outcome"}"#,
            r#"{"outcome":"cancelled","summary":"stopped"}"#,
            r#"{"outcome":"invented","summary":"unknown"}"#,
        ] {
            let mut plan = Task {
                report_required: true,
                ..Default::default()
            };
            let returned = plan.record(SubagentOutcome::Completed(output.into()));
            assert!(matches!(returned, SubagentOutcome::Failed(_)));
            assert_eq!(plan.outcome, Some(Outcome::Failed));
            assert!(plan.prerequisite_result("id").is_err());
        }
    }

    #[test]
    fn cancelled_failed_legacy_and_custom_results_do_not_release_dependents() -> Result<()> {
        let mut plan: Task = serde_json::from_value(serde_json::json!({
            "role":"generalist","status":"completed","result":"legacy report"
        }))?;
        assert!(plan.prerequisite_result("id").is_err());
        let custom = r#"{"outcome":"succeeded","summary":"application data"}"#;
        plan.record(SubagentOutcome::Completed(custom.into()));
        assert_eq!(plan.outcome, None);
        assert_eq!(plan.result.as_deref(), Some(custom));
        assert!(plan.prerequisite_result("id").is_err());
        plan.record(SubagentOutcome::Cancelled);
        assert_eq!(plan.outcome, Some(Outcome::Cancelled));
        assert!(plan.result.is_none());
        assert!(plan.prerequisite_result("id").is_err());
        plan.record(SubagentOutcome::Failed("provider failed".into()));
        assert_eq!(plan.outcome, Some(Outcome::Failed));
        assert!(plan.prerequisite_result("id").is_err());
        Ok(())
    }

    #[tokio::test]
    async fn dependency_waits_for_success_and_blocks_foreign_or_failed_prerequisites() -> Result<()>
    {
        let (_dir, runner, parent, child) = fixture().await?;
        let manager = &runner.services.session_manager;
        let mut prior = Task {
            role: "reviewer".into(),
            status: "running".into(),
            ..Default::default()
        };
        manager.set_extension_state(&child.id, &prior).await?;
        let registration = runner.register(&parent, &child, &prior, CancellationToken::new())?;
        let mut next = Task {
            role: "architect".into(),
            depends_on: vec![child.id.clone()],
            ..Default::default()
        };
        next.validate(manager, &parent, &child.working_dir).await?;
        assert_eq!(next.status, "blocked");
        {
            let result = runner.dependencies(manager, &parent, &mut next, true);
            tokio::pin!(result);
            assert!(futures::poll!(&mut result).is_pending());
            prior.report_required = true;
            prior.record(SubagentOutcome::Completed(
                r#"{"outcome":"succeeded","summary":"review passed"}"#.into(),
            ));
            manager.set_extension_state(&child.id, &prior).await?;
            drop(registration);
            tokio::time::timeout(Duration::from_secs(1), result).await??;
        }
        assert!(runner
            .dependencies(manager, &parent, &mut next, false)
            .await?
            .contains("review passed"));
        prior.status = "failed".into();
        manager.set_extension_state(&child.id, &prior).await?;
        assert!(runner
            .dependencies(manager, &parent, &mut next, false)
            .await
            .is_err());
        let mut foreign = parent.clone();
        foreign.id = "unrelated".into();
        assert!(next
            .clone()
            .validate(manager, &foreign, &child.working_dir)
            .await
            .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn file_claims_serialize_writers_and_release_on_cancel() -> Result<()> {
        let (_dir, runner, parent, mut first) = fixture().await?;
        let mut plan = Task {
            role: "engineer".into(),
            files: vec!["main.rs".into()],
            depth: 1,
            ..Default::default()
        };
        plan.to_extension_data(&mut first.extension_data)?;
        let mut second = first.clone();
        second.id = "another".into();
        let token = CancellationToken::new();
        let first_run = runner.register(&parent, &first, &plan, token.clone())?;
        let _second_run = runner.register(&parent, &second, &plan, CancellationToken::new())?;
        runner.acquire(&first, &mut plan).await?;
        let call = CallToolRequestParams::new("write").with_arguments(
            serde_json::json!({"path":"main.rs"})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert!(runner.services.check_worker_call(&first, &call).is_ok());
        assert!(runner.services.check_worker_call(&parent, &call).is_err());
        assert!(runner.services.check_worker_call(&second, &call).is_err());
        assert!(runner
            .services
            .check_worker_call(&first, &CallToolRequestParams::new("shell"))
            .is_err());
        let waiting = runner.acquire(&second, &mut plan);
        tokio::pin!(waiting);
        assert!(futures::poll!(&mut waiting).is_pending());
        assert!(runner
            .services
            .control_worker("unrelated", &first.id, "cancel", None)
            .await
            .is_err());
        runner
            .services
            .control_worker(&parent.id, &first.id, "cancel", None)
            .await?;
        assert!(token.is_cancelled());
        drop(first_run);
        tokio::time::timeout(Duration::from_secs(1), waiting).await??;
        assert!(runner.services.check_worker_call(&second, &call).is_ok());
        Ok(())
    }
}
