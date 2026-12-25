use super::*;
use crate::agents::orchestration::{task, Task};
use crate::session::session_manager::{message_timestamp_to_datetime, WorkerSummary};
use crate::utils::safe_truncate;
use agent_client_protocol::Error;
use oi_kit_agent::final_output::FinalOutputTool;

const MAX_WORKERS: usize = 96;
const MAX_ACTIVITY: usize = 96;

fn display(text: &str, limit: usize) -> String {
    sanitize_unicode_tags(&safe_truncate(text, limit))
}

impl AcpConnection {
    fn check_team_root(&self, id: &str) -> Result<(), Error> {
        if !self.has_session(id) {
            return Err(Error::resource_not_found(Some(id.to_owned())));
        }
        Ok(())
    }

    pub(super) async fn on_control_agent(
        &self,
        req: ControlAgentRequest,
    ) -> Result<EmptyResponse, Error> {
        self.check_team_root(&req.session_id)?;
        self.require_run_client(&req.session_id).await?;
        if req.session_id == req.worker_id {
            return Err(Error::invalid_params());
        }
        let action = match req.action {
            AgentControlAction::Cancel if req.instruction.is_some() => {
                return Err(Error::invalid_params())
            }
            AgentControlAction::Cancel => "cancel",
            AgentControlAction::Steer => "steer",
        };
        let parent_id = self
            .services
            .session_manager
            .worker_summaries(&req.session_id, Some(&req.worker_id), 1)
            .await
            .internal_err()?
            .into_iter()
            .find(|row| row.session.id == req.worker_id)
            .and_then(|row| row.session.parent_session_id)
            .ok_or_else(|| Error::resource_not_found(Some(req.worker_id.clone())))?;
        self.services
            .control_worker(&parent_id, &req.worker_id, action, req.instruction)
            .await
            .invalid_params_err()?;
        Ok(EmptyResponse {})
    }

    pub(super) async fn on_get_agent_team(
        &self,
        req: GetAgentTeamRequest,
    ) -> Result<GetAgentTeamResponse, Error> {
        self.check_team_root(&req.session_id)?;
        let selected = req.worker_id.as_deref();
        let mut rows = self
            .services
            .session_manager
            .worker_summaries(&req.session_id, selected, MAX_WORKERS as i64 + 1)
            .await
            .internal_err()?;
        if let Some(id) = selected {
            if !rows.iter().any(|row| row.session.id == id) {
                return Err(Error::resource_not_found(Some(id.to_owned())));
            }
        }
        let mut snapshot = GetAgentTeamResponse::default();
        if rows.len() > MAX_WORKERS {
            snapshot.truncated = true;
            let oldest_unselected = usize::from(Some(rows[0].session.id.as_str()) == selected);
            rows.remove(oldest_unselected);
        }
        for row in rows {
            let id = &row.session.id;
            let detail = Some(id.as_str()) == selected;
            let plan = task(&row.session);
            let mut messages = if detail || plan.is_none() {
                let limit = if detail { MAX_ACTIVITY + 1 } else { 8 };
                self.services
                    .session_manager
                    .recent_worker_messages(id, limit as i64)
                    .await
                    .internal_err()?
            } else {
                Vec::new()
            };
            let live = self.services.worker_messages(id);
            merge_live(&mut messages, live);
            if detail && messages.len() > MAX_ACTIVITY {
                snapshot.truncated = true;
                messages.drain(..messages.len() - MAX_ACTIVITY);
            }
            let activity = project_activity(&messages);
            let plan = plan.unwrap_or_else(|| legacy_task(&row.session, &messages, &activity));
            let active = self.services.worker_active(id);
            let controls = id != &req.session_id && active;
            snapshot
                .workers
                .push(worker(row, plan, &activity, active, controls));
            if detail {
                snapshot.activity = activity;
                if snapshot.activity.len() > MAX_ACTIVITY {
                    snapshot.truncated = true;
                    snapshot
                        .activity
                        .drain(..snapshot.activity.len() - MAX_ACTIVITY);
                }
            }
        }
        Ok(snapshot)
    }
}

fn merge_live(stored: &mut Vec<Message>, live: Vec<Message>) {
    let persisted: HashSet<_> = stored
        .iter()
        .filter_map(|message| message.id.clone())
        .collect();
    stored.extend(
        live.into_iter()
            .filter(|message| message.id.as_ref().is_none_or(|id| !persisted.contains(id))),
    );
}

fn legacy_task(session: &Session, messages: &[Message], activity: &[AgentActivity]) -> Task {
    let visible: Vec<_> = messages
        .iter()
        .filter(|message| message.is_user_visible() && !message.is_turn_context())
        .map(Message::user_visible_content)
        .collect();
    let start = visible
        .iter()
        .rposition(|message| message.role == Role::User && !message.is_tool_response())
        .unwrap_or_default();
    let result = FinalOutputTool::successful_output(&visible[start..]);
    let status = if result.is_some() {
        "completed"
    } else if activity
        .last()
        .is_some_and(|entry| entry.kind == AgentActivityKind::Error)
    {
        "failed"
    } else {
        "interrupted"
    };
    Task {
        title: session.name.clone(),
        role: "generalist".into(),
        result,
        status: status.into(),
        ..Default::default()
    }
}

fn worker(
    row: WorkerSummary,
    plan: Task,
    activity: &[AgentActivity],
    active: bool,
    controls: bool,
) -> AgentWorker {
    use AgentWorkerStatus as Status;
    let session = row.session;
    let status = match plan.status.as_str() {
        "completed" => Status::Completed,
        "cancelled" => Status::Cancelled,
        "failed" => Status::Failed,
        _ if !active => Status::Interrupted,
        "queued" => Status::Queued,
        "blocked" => Status::Blocked,
        "waiting" => Status::Waiting,
        _ if activity
            .last()
            .is_some_and(|e| e.kind == AgentActivityKind::Approval) =>
        {
            Status::Waiting
        }
        _ => Status::Running,
    };
    let running = matches!(status, Status::Running | Status::Waiting);
    let mut finished = HashSet::new();
    let mut active_tool = None;
    let mut tool_count = 0;
    for item in activity.iter().rev() {
        match item.kind {
            AgentActivityKind::Tool => {
                tool_count += 1;
                if running && active_tool.is_none() && !finished.contains(&item.tool_call_id) {
                    active_tool.clone_from(&item.tool_name);
                }
            }
            AgentActivityKind::Result | AgentActivityKind::Error => {
                finished.insert(item.tool_call_id.clone());
            }
            _ => {}
        }
    }
    AgentWorker {
        id: session.id,
        parent_id: session.parent_session_id.unwrap_or_default(),
        title: display(&plan.title, 256),
        role: display(&plan.role, 80),
        acceptance: display(&plan.acceptance, 2048),
        background: plan.background,
        external: plan.external,
        status,
        outcome: plan.outcome,
        provider: session.provider_name.unwrap_or_default(),
        model: session
            .model_config
            .map(|model| model.model_name)
            .unwrap_or_default(),
        created_at: session.created_at.to_rfc3339(),
        updated_at: session.updated_at.to_rfc3339(),
        tokens: session
            .accumulated_usage
            .total_tokens
            .unwrap_or(0)
            .max(row.ledger_tokens)
            .max(0) as u64,
        tool_count: tool_count.max(row.tool_count as usize),
        active_tool,
        result: plan
            .result
            .map(|text| display(&crate::agents::state_machine::readable_output(&text), 4096)),
        note: session
            .extension_data
            .get_extension_state("team_note", "v1")
            .and_then(|value| value.as_str())
            .map(|text| display(text, 8192)),
        depends_on: plan.depends_on,
        files: plan.files,
        can_cancel: controls
            && matches!(
                status,
                Status::Queued | Status::Blocked | Status::Running | Status::Waiting
            ),
        can_steer: controls && running && !plan.external,
    }
}

fn project_activity(messages: &[Message]) -> Vec<AgentActivity> {
    use AgentActivityKind as Kind;
    let mut activity = Vec::new();
    let mut tools = HashMap::new();
    let mut offsets = HashMap::new();
    for message in messages
        .iter()
        .filter(|message| message.is_user_visible() && !message.is_turn_context())
    {
        let Some(timestamp) = message_timestamp_to_datetime(message.created) else {
            continue;
        };
        // A single live reply can emit text and tool calls in separate events with one id.
        let base_id = message
            .id
            .clone()
            .unwrap_or_else(|| message.created.to_string());
        let offset = offsets.entry(base_id.clone()).or_insert(0);
        for block in &message.content {
            let index = *offset;
            *offset += 1;
            if matches!(
                block,
                MessageContent::Image(_)
                    | MessageContent::Document(_)
                    | MessageContent::Thinking(_)
                    | MessageContent::RedactedThinking(_)
            ) {
                continue;
            }
            let Some(content) = block.user_visible_content() else {
                continue;
            };
            let mut tool_call_id = None;
            let mut tool_name = None;
            let (kind, text) = match &content {
                MessageContent::Text(text) if !text.text.trim().is_empty() => (
                    if message.role == Role::User {
                        Kind::User
                    } else {
                        Kind::Assistant
                    },
                    display(&text.text, 4096),
                ),
                MessageContent::Error(err) => (Kind::Error, display(&err.message, 4096)),
                MessageContent::ToolRequest(request) => {
                    let Ok(call) = &request.tool_call else {
                        continue;
                    };
                    let name = display(&call.name, 128);
                    tools.insert(request.id.clone(), name.clone());
                    tool_call_id = Some(request.id.clone());
                    tool_name = Some(name);
                    let summary = call.arguments.as_ref().and_then(|args| {
                        ["command", "path", "file", "query", "summary"]
                            .iter()
                            .find_map(|key| args.get(*key)?.as_str())
                    });
                    (Kind::Tool, display(summary.unwrap_or(&call.name), 1024))
                }
                MessageContent::ToolResponse(response) => {
                    tool_name = tools.get(&response.id).cloned();
                    tool_call_id = Some(response.id.clone());
                    match &response.tool_result {
                        Ok(result) => {
                            let text = result
                                .content
                                .iter()
                                .filter_map(|c| c.as_text())
                                .take(8)
                                .map(|t| safe_truncate(&t.text, 4096))
                                .collect::<Vec<_>>()
                                .join("\n");
                            (
                                if result.is_error == Some(true) {
                                    Kind::Error
                                } else {
                                    Kind::Result
                                },
                                display(&text, 4096),
                            )
                        }
                        Err(error) => (Kind::Error, display(&error.message, 4096)),
                    }
                }
                MessageContent::ActionRequired(request) => match &request.data {
                    ActionRequiredData::ToolConfirmation {
                        id,
                        tool_name: name,
                        prompt,
                        ..
                    } => {
                        tool_call_id = Some(id.clone());
                        tool_name = Some(display(name, 128));
                        (
                            Kind::Approval,
                            display(prompt.as_deref().unwrap_or(name), 1024),
                        )
                    }
                    ActionRequiredData::Elicitation { message, .. } => {
                        (Kind::Approval, display(message, 1024))
                    }
                    _ => continue,
                },
                _ => continue,
            };
            activity.push(AgentActivity {
                id: format!("{base_id}:{index}"),
                kind,
                text,
                timestamp: timestamp.to_rfc3339(),
                tool_name,
                tool_call_id,
            });
        }
    }
    activity
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock as McpContent};

    async fn create_child(
        manager: &SessionManager,
        parent: &Session,
        kind: SessionType,
    ) -> Session {
        let child = manager
            .create_session(
                parent.working_dir.clone(),
                "Child".into(),
                kind,
                GooseMode::Auto,
            )
            .await
            .unwrap();
        manager
            .update(&child.id)
            .parent_session_id(Some(parent.id.clone()))
            .apply()
            .await
            .unwrap();
        child
    }

    async fn attach(server: &AcpConnection, id: &str) {
        server
            .services
            .attach_session(
                id,
                server.connection_id,
                Attachment {
                    client: client_context(&GoosePlatform::GooseCli, None),
                    session_names: None,
                },
            )
            .await;
    }

    #[tokio::test]
    async fn team_snapshot_is_scoped_to_attached_tree_without_loading_workers() {
        let root = tempfile::tempdir().unwrap();
        let (server, parent) = super::super::tests::isolated_server(root.path()).await;
        let manager = &server.services.session_manager;
        let child = create_child(manager, &parent, SessionType::SubAgent).await;
        let nested = create_child(manager, &child, SessionType::SubAgent).await;
        let unrelated = create_child(manager, &parent, SessionType::Acp).await;
        let outside = create_child(manager, &unrelated, SessionType::SubAgent).await;
        manager
            .set_extension_state(
                &nested.id,
                &Task {
                    role: "engineer".into(),
                    title: "Greeting".into(),
                    status: "running".into(),
                    files: vec!["hello.rs".into()],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        for message in [
            Message::assistant().with_text("hidden").agent_only(),
            Message::assistant()
                .with_text("visible")
                .with_thinking("secret", "signature"),
            Message::assistant().with_tool_request("call", Ok(CallToolRequestParams::new("shell"))),
            Message::user().with_tool_response(
                "call",
                Ok(CallToolResult::success(vec![McpContent::text("hello")])),
            ),
        ] {
            manager.add_message(&nested.id, &message).await.unwrap();
        }
        let req = GetAgentTeamRequest {
            session_id: parent.id.clone(),
            worker_id: Some(nested.id.clone()),
        };
        assert!(server.on_get_agent_team(req.clone()).await.is_err());
        attach(&server, &parent.id).await;
        let snapshot = server.on_get_agent_team(req.clone()).await.unwrap();
        assert_eq!(snapshot.workers.len(), 2);
        let worker = snapshot.workers.iter().find(|w| w.id == nested.id).unwrap();
        assert_eq!(worker.parent_id, child.id);
        assert_eq!(worker.title, "Greeting");
        assert_eq!(worker.status, AgentWorkerStatus::Interrupted);
        assert!(!worker.can_steer && !worker.can_cancel);
        assert_eq!(worker.tool_count, 1);
        assert_eq!(
            snapshot
                .activity
                .iter()
                .map(|a| a.text.as_str())
                .collect::<Vec<_>>(),
            ["visible", "shell", "hello"]
        );
        assert_eq!(snapshot.activity[2].tool_name.as_deref(), Some("shell"));
        assert!(!server.has_session(&nested.id));
        assert!(!server.has_session(&child.id));
        assert!(server
            .on_get_agent_team(GetAgentTeamRequest {
                worker_id: None,
                ..req.clone()
            })
            .await
            .unwrap()
            .activity
            .is_empty());
        assert!(server
            .on_get_agent_team(GetAgentTeamRequest {
                worker_id: Some(outside.id.clone()),
                ..req.clone()
            })
            .await
            .is_err());
        assert!(server
            .on_control_agent(ControlAgentRequest {
                session_id: parent.id.clone(),
                worker_id: outside.id,
                action: AgentControlAction::Cancel,
                instruction: None
            })
            .await
            .is_err());
        assert_eq!(manager.child_sessions(&parent.id).await.unwrap().len(), 1);
        attach(&server, &nested.id).await;
        let direct = server
            .on_get_agent_team(GetAgentTeamRequest {
                session_id: nested.id.clone(),
                ..req
            })
            .await
            .unwrap();
        assert_eq!(direct.workers.len(), 1);
        assert_eq!(direct.workers[0].id, nested.id);
    }

    #[test]
    fn live_activity_merges_without_duplicate_text_or_private_content() {
        let mut messages = vec![Message::assistant().with_id("m").with_text("stored")];
        merge_live(
            &mut messages,
            vec![
                Message::assistant().with_id("m").with_text("partial"),
                Message::assistant()
                    .with_id("n")
                    .with_text("🙂".repeat(6000))
                    .with_image("private", "image/png"),
                Message::assistant()
                    .with_id("p")
                    .with_redacted_thinking("secret"),
            ],
        );
        let activity = project_activity(&messages);
        assert_eq!(activity.len(), 2);
        assert_eq!(activity[0].text, "stored");
        assert_eq!(activity[1].id, "n:0");
        assert_eq!(activity[1].text.chars().count(), 4096);
    }

    #[test]
    fn legacy_status_requires_success_in_the_latest_task() {
        use oi_kit_agent::final_output::{FINAL_OUTPUT_SUCCESS_MESSAGE, FINAL_OUTPUT_TOOL_NAME};
        let session = Session::default();
        let mut messages = vec![
            Message::user().with_text("First"),
            Message::assistant().with_tool_request(
                "call",
                Ok(CallToolRequestParams::new(FINAL_OUTPUT_TOOL_NAME)),
            ),
            Message::user().with_tool_response(
                "call",
                Ok(CallToolResult::success(vec![McpContent::text(
                    FINAL_OUTPUT_SUCCESS_MESSAGE,
                )])),
            ),
        ];
        let status = |messages: &[Message]| {
            legacy_task(&session, messages, &project_activity(messages)).status
        };
        assert_eq!(status(&messages), "completed");
        messages.push(Message::user().with_text("Again"));
        assert_eq!(status(&messages), "interrupted");
    }

    #[test]
    fn worker_snapshot_keeps_execution_status_separate_from_outcome() {
        use AgentWorkerOutcome as Outcome;
        for (status, outcome) in [
            ("completed", Some(Outcome::Succeeded)),
            ("completed", Some(Outcome::Partial)),
            ("completed", Some(Outcome::Blocked)),
            ("completed", Some(Outcome::Failed)),
            ("failed", Some(Outcome::Blocked)),
            ("cancelled", Some(Outcome::Cancelled)),
            ("completed", None),
            ("blocked", None),
        ] {
            let row = WorkerSummary {
                session: Session::default(),
                tool_count: 0,
                ledger_tokens: 0,
            };
            let plan = Task {
                status: status.into(),
                outcome,
                result: outcome.map(|_| "Details for coordinator".to_owned()),
                ..Default::default()
            };
            let pending = status == "blocked";
            let snapshot = worker(row, plan, &[], pending, pending);
            let wire = serde_json::to_value(&snapshot).unwrap();
            assert_eq!(wire["status"], status);
            assert_eq!(snapshot.can_cancel, pending);
            assert!(!snapshot.can_steer);
            if let Some(outcome) = outcome {
                assert_eq!(wire["outcome"], outcome.to_string());
                assert_eq!(wire["result"], "Details for coordinator");
            } else {
                assert!(wire.get("outcome").is_none());
            }
        }
    }

    #[test]
    fn worker_progress_tracks_pending_tool_and_hides_controls_for_self() {
        let row = || WorkerSummary {
            session: Session::default(),
            tool_count: 0,
            ledger_tokens: 14,
        };
        let plan = Task {
            status: "running".into(),
            ..Default::default()
        };
        let mut messages = vec![
            Message::assistant().with_id("reply").with_text("Checking"),
            Message::assistant()
                .with_id("reply")
                .with_tool_request("call", Ok(CallToolRequestParams::new("shell"))),
            Message::assistant().with_action_required(
                "call",
                "shell".into(),
                Default::default(),
                None,
            ),
        ];
        let activity = project_activity(&messages);
        assert_ne!(activity[0].id, activity[1].id);
        let pending = worker(row(), plan.clone(), &activity, true, true);
        assert_eq!(pending.status, AgentWorkerStatus::Waiting);
        assert_eq!(pending.active_tool.as_deref(), Some("shell"));
        assert!(pending.can_cancel && pending.can_steer);
        assert_eq!(pending.tokens, 14);
        messages
            .push(Message::user().with_tool_response("call", Ok(CallToolResult::success(vec![]))));
        let resumed = worker(row(), plan, &project_activity(&messages), true, false);
        assert_eq!(resumed.status, AgentWorkerStatus::Running);
        assert!(resumed.active_tool.is_none());
        assert!(!resumed.can_cancel && !resumed.can_steer);
    }
}
