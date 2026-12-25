mod acp_worker;

pub(crate) use acp_worker::configure_acp_worker;

use crate::{
    agents::{
        orchestration::external_allowed, state_machine::messages_since_kickoff, AgentEvent,
        SessionConfig, StateMachineServices,
    },
    conversation::message::{ActionRequiredData, Message, MessageContent},
    prompt_template::render_template,
    session::extension_data::{EnabledExtensionsState, ExtensionState},
    session::{Session, SessionManager, SessionType},
};
use anyhow::{anyhow, ensure, Result};
use futures::stream::BoxStream;
use futures::StreamExt;
use oi_kit_agent::final_output::FinalOutputTool;
use oi_kit_agent::subagent::{SubagentOutcome, SubagentUpdate};
use serde::Serialize;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;
use tracing::Instrument;

#[derive(Serialize)]
pub struct SubagentPromptContext {
    pub max_turns: usize,
    pub tool_count: usize,
    pub available_tools: String,
}

pub(crate) async fn prepare_subagent(
    services: &StateMachineServices,
    session: &Session,
) -> Result<SessionConfig> {
    let session_id = &session.id;
    if session.session_type != SessionType::SubAgent {
        return Err(anyhow!("Session {session_id} is not a subagent"));
    }
    let recipe = session
        .recipe
        .as_ref()
        .ok_or_else(|| anyhow!("Subagent {session_id} has no saved recipe"))?;
    let provider_name = session
        .provider_name
        .as_deref()
        .ok_or_else(|| anyhow!("Subagent {session_id} has no saved provider"))?;
    let selection =
        <EnabledExtensionsState as ExtensionState>::from_extension_data(&session.extension_data)
            .ok_or_else(|| anyhow!("Subagent {session_id} has no saved extension selection"))?;
    let is_acp = acp_worker::schema(&session.extension_data).is_some();
    let max_turns = if is_acp {
        ensure!(
            external_allowed(provider_name),
            "ACP worker provider {provider_name} is not enabled in GOOSE_TEAM_ACP_PROVIDERS"
        );
        ensure!(
            selection.extensions.is_empty(),
            "ACP workers cannot use Goose extensions"
        );
        None
    } else {
        let limit = recipe
            .settings
            .as_ref()
            .and_then(|settings| settings.max_turns)
            .ok_or_else(|| anyhow!("Subagent {session_id} has no saved turn limit"))?;
        Some(u32::try_from(limit)?)
    };
    let model_config = session
        .model_config
        .as_ref()
        .ok_or_else(|| anyhow!("Subagent {session_id} has no saved model"))?;
    ensure!(
        services.runs_on_agent(session).await == is_acp,
        "Saved worker type does not match the backend for {provider_name}"
    );
    services
        .switch_provider(session_id, provider_name, model_config.clone())
        .await?;
    if let Some(limit) = max_turns {
        let subagent_prompt = build_subagent_prompt(services, limit as usize, session_id).await?;
        services
            .session_manager
            .update(session_id)
            .system_prompt_override(Some(subagent_prompt))
            .apply()
            .await?;
    }
    Ok(SessionConfig {
        id: session_id.to_string(),
        schedule_id: None,
        max_turns,
    })
}

#[derive(Clone)]
pub(crate) struct ForegroundSubagentRunner {
    services: Arc<StateMachineServices>,
}

impl ForegroundSubagentRunner {
    pub(crate) fn new(services: Arc<StateMachineServices>) -> Self {
        Self { services }
    }

    fn session_manager(&self) -> &SessionManager {
        &self.services.session_manager
    }

    pub(crate) async fn load(&self, subagent_id: &str) -> Result<Session> {
        self.session_manager().get_session(subagent_id, true).await
    }

    pub(crate) fn spawn(
        &self,
        subagent: Session,
        cancel: CancellationToken,
    ) -> BoxStream<'static, SubagentUpdate> {
        let (to_parent, from_subagent) = mpsc::unbounded_channel();
        spawn_run(self.clone().run(subagent, cancel, to_parent), from_subagent)
    }

    async fn run_to_end(
        &self,
        subagent: &Session,
        cancel: CancellationToken,
        to_parent: &mpsc::UnboundedSender<Message>,
    ) -> Result<()> {
        let parent_id = subagent
            .parent_session_id
            .as_deref()
            .ok_or_else(|| anyhow!("Subagent {} has no parent", subagent.id))?;
        let session_config = prepare_subagent(&self.services, subagent).await?;
        let mut events = self
            .services
            .run_subagent_turn(session_config, cancel)
            .await?;
        while let Some(event) = events.next().await {
            match event? {
                AgentEvent::Message(message) => {
                    self.services.observe_worker(&subagent.id, &message);
                    if asks_for_a_decision(&message) {
                        let card =
                            forwarded(message, parent_id, &subagent.id, self.session_manager())?;
                        to_parent.send(card).map_err(|_| {
                            anyhow!("Coordinator disconnected while awaiting a decision")
                        })?;
                    }
                }
                AgentEvent::Usage(usage) => self.services.record_worker_usage(&subagent.id, &usage),
                _ => {}
            }
        }
        Ok(())
    }

    async fn run(
        self,
        subagent: Session,
        cancel: CancellationToken,
        to_parent: mpsc::UnboundedSender<Message>,
    ) -> SubagentOutcome {
        let ending = SubagentEnding {
            services: Arc::clone(&self.services),
            subagent_id: subagent.id.clone(),
            ended: false,
        };
        let run_result = self.run_to_end(&subagent, cancel.clone(), &to_parent).await;
        ending.end().await;
        let stopped = cancel.is_cancelled();
        let subagent = match self.session_manager().get_session(&subagent.id, true).await {
            Ok(subagent) => subagent,
            Err(error) => return SubagentOutcome::Failed(error.to_string()),
        };
        let outcome = worker_outcome(&subagent);
        if matches!(outcome, SubagentOutcome::Completed(_)) {
            return outcome;
        }
        if stopped {
            return SubagentOutcome::Cancelled;
        }
        if let Err(error) = run_result {
            return SubagentOutcome::Failed(error.to_string());
        }
        outcome
    }
}

fn worker_outcome(subagent: &Session) -> SubagentOutcome {
    let latest_turn = subagent
        .conversation
        .as_ref()
        .and_then(|conversation| messages_since_kickoff(conversation).ok())
        .unwrap_or_default();
    if let Some(schema) = acp_worker::schema(&subagent.extension_data) {
        return acp_worker::outcome(schema, latest_turn);
    }
    match FinalOutputTool::successful_output(latest_turn) {
        Some(output) => SubagentOutcome::Completed(output),
        None => SubagentOutcome::Failed(failure_reason(latest_turn)),
    }
}

pub(crate) fn worker_output(subagent: &Session) -> Option<String> {
    match worker_outcome(subagent) {
        SubagentOutcome::Completed(output) => Some(output),
        _ => None,
    }
}

fn spawn_run(
    run: impl Future<Output = SubagentOutcome> + Send + 'static,
    mut from_subagent: mpsc::UnboundedReceiver<Message>,
) -> BoxStream<'static, SubagentUpdate> {
    let task = AbortOnDropHandle::new(tokio::spawn(run.in_current_span()));
    Box::pin(async_stream::stream! {
        while let Some(message) = from_subagent.recv().await {
            yield SubagentUpdate::ToParent(message);
        }
        yield SubagentUpdate::Finished(
            task.await
                .unwrap_or_else(|error| SubagentOutcome::Failed(error.to_string())),
        );
    })
}

/// Aborting the parent's turn drops a running subagent's task, so the session is also ended
/// from `Drop`.
struct SubagentEnding {
    services: Arc<StateMachineServices>,
    subagent_id: String,
    ended: bool,
}

impl SubagentEnding {
    async fn end(mut self) {
        end_subagent(&self.services, &self.subagent_id).await;
        self.ended = true;
    }
}

impl Drop for SubagentEnding {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let services = Arc::clone(&self.services);
        let subagent_id = std::mem::take(&mut self.subagent_id);
        runtime.spawn(async move { end_subagent(&services, &subagent_id).await });
    }
}

async fn end_subagent(services: &StateMachineServices, subagent_id: &str) {
    services.release_session(subagent_id).await;
    services
        .emit_hook(crate::hooks::HookEvent::SessionEnd, subagent_id)
        .await;
}

fn forwarded(
    mut message: Message,
    parent_id: &str,
    subagent_id: &str,
    session_manager: &SessionManager,
) -> Result<Message> {
    let requests = session_manager.action_required();
    for content in &mut message.content {
        if let MessageContent::ActionRequired(action) = content {
            if let ActionRequiredData::ToolConfirmation { id, .. }
            | ActionRequiredData::Elicitation { id, .. } = &mut action.data
            {
                // A nested worker may already have forwarded this request. Route
                // every ancestor's answer directly to the originating session.
                let (origin, request) = requests.answered_request(subagent_id, id)?;
                *id = requests.forward(parent_id, &origin, &request);
            }
        }
    }
    Ok(message)
}

fn asks_for_a_decision(message: &Message) -> bool {
    message.content.iter().any(|content| {
        matches!(
            content,
            MessageContent::ActionRequired(action)
                if matches!(
                    action.data,
                    ActionRequiredData::ToolConfirmation { .. }
                        | ActionRequiredData::Elicitation { .. }
                )
        )
    })
}

fn failure_reason(messages: &[Message]) -> String {
    let Some(last) = messages.last() else {
        return "stopped without final output".to_string();
    };
    if let Some(error) = last.error() {
        return error.message.clone();
    }
    if let Some(error) = last.error_kind() {
        return format!("{error:?}");
    }
    let last_text = last.as_concat_text();
    if last_text.is_empty() {
        "stopped without final output".to_string()
    } else {
        last_text
    }
}

pub const SUBAGENT_TOOL_REQUEST_TYPE: &str = "subagent_tool_request";

async fn build_subagent_prompt(
    services: &StateMachineServices,
    max_turns: usize,
    session_id: &str,
) -> Result<String> {
    let mut tool_names: Vec<_> = services
        .list_tools(session_id, None)
        .await?
        .into_iter()
        .filter(super::reply_parts::is_tool_visible_to_model)
        .map(|t| t.name.to_string())
        .collect();
    tool_names.sort_unstable();
    render_template(
        "subagent_system.md",
        &SubagentPromptContext {
            max_turns,
            tool_count: tool_names.len(),
            available_tools: tool_names.join(", "),
        },
    )
    .map_err(|e| anyhow!("Failed to render subagent system prompt: {}", e))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures::StreamExt;

    use super::{failure_reason, forwarded, spawn_run};
    use crate::conversation::message::{
        ActionRequiredData, Message, MessageContent, MessageErrorKind,
    };
    use crate::session::SessionManager;
    use oi_kit_agent::subagent::{SubagentOutcome, SubagentUpdate};
    use tokio::sync::{mpsc, oneshot};

    #[test]
    fn nested_approval_ids_resolve_directly_to_the_originating_worker() {
        let data = tempfile::tempdir().unwrap();
        let sessions = SessionManager::new(data.path().to_path_buf());
        let requests = sessions.action_required();
        let nested = |leaf: &str| {
            let card = Message::assistant()
                .with_action_required("same-id", "read".into(), Default::default(), None)
                .with_content(MessageContent::action_required_elicitation(
                    "question",
                    "Which file?".into(),
                    serde_json::json!({"type": "object"}),
                ));
            let child = forwarded(card, "middle", leaf, &sessions).unwrap();
            let root = forwarded(child, "root", "middle", &sessions).unwrap();
            let ActionRequiredData::ToolConfirmation { id, .. } =
                &root.content[0].as_action_required().unwrap().data
            else {
                panic!("expected tool confirmation");
            };
            let ActionRequiredData::Elicitation { id: question, .. } =
                &root.content[1].as_action_required().unwrap().data
            else {
                panic!("expected elicitation");
            };
            assert_eq!(
                requests.answered_request("root", question).unwrap(),
                (leaf.to_owned(), "question".to_owned())
            );
            id.clone()
        };
        let first = nested("one");
        let second = nested("two");
        assert_ne!(first, second);
        assert!(requests.answered_request("unrelated", &first).is_err());
        for (id, leaf) in [(&first, "one"), (&second, "two")] {
            assert_eq!(
                requests.answered_request("root", id).unwrap(),
                (leaf.to_owned(), "same-id".to_owned())
            );
        }
        requests.forget_forwarded_from("one");
        assert!(!requests.is_forwarded(&first));
        assert!(requests.is_forwarded(&second));
    }

    #[tokio::test]
    async fn dropping_a_started_run_aborts_its_task() {
        let (alive, aborted) = oneshot::channel::<()>();
        let (to_parent, from_subagent) = mpsc::unbounded_channel();
        let run = spawn_run(
            async move {
                let _alive = alive;
                let _to_parent = to_parent;
                std::future::pending::<SubagentOutcome>().await
            },
            from_subagent,
        );

        drop(run);

        let ended = tokio::time::timeout(Duration::from_secs(5), aborted).await;
        assert!(ended.expect("the task was not aborted").is_err());
    }

    #[tokio::test]
    async fn a_run_reports_what_it_forwarded_then_its_outcome() {
        let (to_parent, from_subagent) = mpsc::unbounded_channel();
        let run = spawn_run(
            async move {
                to_parent
                    .send(Message::assistant().with_text("may I run cargo test?"))
                    .unwrap();
                SubagentOutcome::Completed("done".to_string())
            },
            from_subagent,
        );

        let updates: Vec<_> = run.collect().await;

        assert!(matches!(
            updates.as_slice(),
            [
                SubagentUpdate::ToParent(_),
                SubagentUpdate::Finished(SubagentOutcome::Completed(_))
            ]
        ));
    }

    #[tokio::test]
    async fn a_panicking_run_is_reported_as_failed() {
        let (to_parent, from_subagent) = mpsc::unbounded_channel::<Message>();
        let run = spawn_run(
            async move {
                let _to_parent = to_parent;
                panic!("subagent crashed")
            },
            from_subagent,
        );

        let updates: Vec<_> = run.collect().await;

        assert!(matches!(
            updates.as_slice(),
            [SubagentUpdate::Finished(SubagentOutcome::Failed(_))]
        ));
    }

    #[test]
    fn failure_reason_describes_how_the_subagent_stopped() {
        let cases = [
            (vec![], "stopped without final output".to_string()),
            (
                vec![Message::assistant().with_text("")],
                "stopped without final output".to_string(),
            ),
            (
                vec![Message::assistant().with_text("I gave up")],
                "I gave up".to_string(),
            ),
            (
                vec![Message::assistant()
                    .with_error(MessageErrorKind::ResourceExhausted, "turn budget exhausted")],
                "turn budget exhausted".to_string(),
            ),
        ];
        for (messages, expected) in cases {
            assert_eq!(failure_reason(&messages), expected);
        }
    }
}
