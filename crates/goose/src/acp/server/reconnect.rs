//! A prompt belongs to the server only when an HTTP client explicitly opts in.
//! No route is installed for stdio or roaming: revoking those connections must
//! still tear down their tasks. The run owns the route, never the other way round.
use super::*;
use std::sync::{Mutex as StdMutex, Weak};

pub(super) fn requested(meta: Option<&Meta>) -> bool {
    meta.and_then(|m| m.get("gooseKeepAlive"))
        .and_then(|v| v.as_bool())
        == Some(true)
}

// The task can outlive its originating AcpConnection handler. Release that
// transport's attachments promptly without closing the sessions themselves.
pub(super) struct HttpLease(pub(super) Arc<AcpConnection>);

impl Drop for HttpLease {
    fn drop(&mut self) {
        self.0.transport_closed.cancel();
        self.0.detach_client();
    }
}

pub(crate) struct HttpRuns {
    instance: String,
    routes: StdMutex<HashMap<String, Weak<LiveRun>>>,
}

impl Default for HttpRuns {
    fn default() -> Self {
        Self {
            instance: Uuid::new_v4().to_string(),
            routes: StdMutex::default(),
        }
    }
}

/// Only recovery metadata goes to storage. A stale marker is evidence of
/// interruption, never permission to replay a prompt or to execute a tool.
#[derive(Clone, PartialEq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PromptMarker {
    session_id: String,
    run_id: String,
    started_at: i64,
    instance: String,
    invocation: Option<String>,
}

impl ExtensionState for PromptMarker {
    const EXTENSION_NAME: &'static str = "goose_http_run";
    const VERSION: &'static str = "v1";
}

impl PromptMarker {
    pub(super) fn for_session(session: &Session) -> Option<Self> {
        Self::from_extension_data(&session.extension_data).filter(|m| m.session_id == session.id)
    }

    pub(super) async fn clear(&self, manager: &SessionManager) {
        if let Err(error) = manager
            .remove_extension_state_if(&self.session_id, self)
            .await
        {
            warn!(%error, "Failed to clear the completed ACP prompt marker");
        }
    }

    pub(super) async fn report(&self, server: Option<&Arc<HttpRuns>>) -> serde_json::Value {
        let reason = if server.is_some_and(|runs| runs.instance == self.instance) {
            "interrupted"
        } else if interruption::was_oom_killed(self.invocation.as_deref(), self.started_at).await {
            "out_of_memory"
        } else {
            "server_restarted"
        };
        serde_json::json!({
            "runId": self.run_id,
            "startedAt": self.started_at,
            "reason": reason,
        })
    }
}

impl HttpRuns {
    pub(super) fn start(
        self: &Arc<Self>,
        session: &str,
        id: &str,
        owner: &Arc<AcpConnection>,
    ) -> Arc<LiveRun> {
        let run = Arc::new(LiveRun {
            session: session.to_owned(),
            id: id.to_owned(),
            registry: self.clone(),
            state: Mutex::new(Delivery {
                client: Arc::downgrade(owner),
                ..Default::default()
            }),
        });
        self.routes
            .lock()
            .unwrap()
            .insert(session.to_owned(), Arc::downgrade(&run));
        run
    }

    fn find(&self, session: &str) -> Option<Arc<LiveRun>> {
        self.routes.lock().unwrap().get(session)?.upgrade()
    }
}

pub(super) struct LiveRun {
    session: String,
    pub(super) id: String,
    registry: Arc<HttpRuns>,
    pub(super) state: Mutex<Delivery>,
}

impl LiveRun {
    pub(super) fn marker(&self) -> PromptMarker {
        PromptMarker {
            session_id: self.session.clone(),
            run_id: self.id.clone(),
            started_at: chrono::Utc::now().timestamp(),
            instance: self.registry.instance.clone(),
            invocation: interruption::invocation_id(),
        }
    }
}

impl Drop for LiveRun {
    fn drop(&mut self) {
        let mut routes = self.registry.routes.lock().unwrap();
        if routes
            .get(&self.session)
            .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self))
        {
            routes.remove(&self.session);
        }
    }
}

#[derive(Default)]
pub(super) struct Delivery {
    client: Weak<AcpConnection>,
    pending: HashMap<String, Message>,
    partial: Option<Message>,
    replayed: HashSet<String>,
}

impl Delivery {
    pub(super) fn client(&self) -> Option<Arc<AcpConnection>> {
        self.client
            .upgrade()
            .filter(|client| !client.transport_closed.is_cancelled())
    }

    // The model may have already persisted some messages still in its event
    // queue. Replay owns those ids. Keep at most the in-progress text reply
    // between database writes, never an unbounded offline notification queue.
    pub(super) fn observe(&mut self, message: &Message) -> bool {
        for content in &message.content {
            match content {
                MessageContent::ActionRequired(action) => match &action.data {
                    ActionRequiredData::ToolConfirmation { id, .. }
                    | ActionRequiredData::Elicitation { id, .. } => {
                        let mut request = message.clone();
                        request.content = vec![content.clone()];
                        self.pending.insert(id.clone(), request);
                    }
                    ActionRequiredData::ToolConfirmationResponse { id, .. }
                    | ActionRequiredData::ElicitationResponse { id, .. } => {
                        self.pending.remove(id);
                    }
                },
                MessageContent::ToolResponse(response) => {
                    self.pending.remove(&response.id);
                }
                _ => {}
            }
        }
        if message
            .id
            .as_ref()
            .is_some_and(|id| self.replayed.contains(id))
            && !message
                .content
                .iter()
                .any(|block| matches!(block, MessageContent::ActionRequired(_)))
        {
            return false;
        }
        // A new tool result ends the replay overlap. Some providers reuse
        // completion IDs across inference steps. Their next reply must not
        // be discarded just because an earlier call had the same ID.
        if message.is_tool_response() {
            self.replayed.clear();
            self.partial = None;
        }
        if message.role == Role::Assistant
            && message.is_user_visible()
            && message.has_only_text_content()
        {
            if self.partial.as_ref().is_none_or(|old| old.id != message.id) {
                let mut partial = message.clone();
                partial.content = vec![MessageContent::text("")];
                self.partial = Some(partial);
            }
            if let Some(MessageContent::Text(text)) = self
                .partial
                .as_mut()
                .and_then(|partial| partial.content.first_mut())
            {
                let mut chunk = message.user_visible_content().as_concat_text();
                let left = (128 * 1024usize).saturating_sub(text.text.len());
                chunk.truncate(chunk.floor_char_boundary(left));
                text.text.push_str(&chunk);
            }
        } else if message.role == Role::Assistant
            && message
                .content
                .iter()
                .any(|c| matches!(c, MessageContent::ToolRequest(_)))
        {
            self.partial = None;
        }
        true
    }

    pub(super) fn rebind(&mut self, connection: &Arc<AcpConnection>, session: &mut Session) {
        self.client = Arc::downgrade(connection);
        let Some(conversation) = session.conversation.as_mut() else {
            return;
        };
        self.replayed = conversation
            .messages()
            .iter()
            .rev()
            .take(128)
            .filter_map(|m| m.id.clone())
            .collect();
        if let Some(partial) = &self.partial {
            if !partial
                .id
                .as_ref()
                .is_some_and(|id| self.replayed.contains(id))
            {
                conversation.push(partial.clone());
            }
        }
    }

    pub(super) fn pending(&self) -> impl Iterator<Item = &Message> {
        self.pending.values()
    }
}

// Transport failure is not an approval decision. Responses on a superseded
// connection must not answer the request reissued on its replacement.
pub(super) struct Decision {
    run: Weak<LiveRun>,
    connection: u64,
}

impl Decision {
    pub(super) async fn claim(&self, id: &str) -> bool {
        let Some(run) = self.run.upgrade() else {
            return false;
        };
        let mut delivery = run.state.lock().await;
        delivery.client().is_some_and(|cx| {
            cx.connection_id == self.connection
                && cx.runs().agent_run_id(&run.session).as_deref() == Some(&run.id)
        }) && delivery.pending.remove(id).is_some()
    }
}

impl AcpConnection {
    pub(super) async fn require_run_client(
        &self,
        session: &str,
    ) -> Result<(), agent_client_protocol::Error> {
        let Some(run) = self.http_run(session) else {
            return Ok(());
        };
        let delivery = run.state.lock().await;
        if !self.has_session(session)
            || !delivery
                .client()
                .is_some_and(|owner| owner.connection_id == self.connection_id)
            || self.runs().agent_run_id(session).as_deref() != Some(&run.id)
        {
            return Err(agent_client_protocol::Error::invalid_params()
                .data("Reconnect to this session before controlling its active run"));
        }
        Ok(())
    }

    pub(super) fn http_run(&self, session: &str) -> Option<Arc<LiveRun>> {
        self.http_runs.get()?.find(session)
    }

    pub(super) fn http_decision(&self, session: &str) -> Option<Decision> {
        self.http_run(session).map(|run| Decision {
            run: Arc::downgrade(&run),
            connection: self.connection_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{isolated_server, with_client_notifications};
    use super::*;
    use crate::acp::{AgentConfig, AgentSession};
    use agent_client_protocol::schema::v1::ContentChunk;
    use oi_kit_acp::client::testing::{MockAgent, Step};
    use oi_kit_acp::client::AcpAgent;
    use tokio::time::{timeout, Duration};

    async fn another_client(first: &AcpConnection) -> Arc<AcpConnection> {
        let client = Arc::new(
            AcpConnection::new(AcpConnectionOptions {
                provider_factory: first.provider_factory.clone(),
                builtin_selection: AcpBuiltinSelection::default(),
                config_dir: first.config_dir.clone(),
                services: first.services.clone(),
                additional_source_roots: Vec::new(),
                session_cwd: None,
                live_voice: first.live_voice.clone(),
            })
            .await
            .unwrap(),
        );
        let _ = client
            .http_runs
            .set(first.http_runs.get_or_init(Arc::default).clone());
        client
    }

    fn opt_in() -> Meta {
        Meta::from_iter([("gooseKeepAlive".into(), true.into())])
    }

    #[tokio::test]
    async fn orphaned_marker_identifies_restart_without_replaying_or_overwriting_a_new_run() {
        let root = tempfile::tempdir().unwrap();
        let (origin, session) = isolated_server(root.path()).await;
        let manager = &origin.services.session_manager;
        let registry = Arc::new(HttpRuns::default());
        let mut marker = registry.start(&session.id, "old", &origin).marker();
        marker.invocation = None;
        manager
            .set_extension_state(&session.id, &marker)
            .await
            .unwrap();
        let saved = manager.get_session(&session.id, true).await.unwrap();
        assert!(saved.conversation.as_ref().unwrap().messages().is_empty());
        let recovered = PromptMarker::for_session(&saved).unwrap();
        let next_server = Arc::new(HttpRuns::default());
        assert_eq!(
            recovered.report(Some(&registry)).await["reason"],
            "interrupted"
        );
        let report = recovered.report(Some(&next_server)).await;
        assert_eq!(
            report,
            serde_json::json!({
                "reason": "server_restarted",
                "runId": "old",
                "startedAt": marker.started_at
            })
        );
        assert!(origin.runs().agent_run_id(&session.id).is_none());

        let next = next_server.start(&session.id, "next", &origin).marker();
        manager
            .set_extension_state(&session.id, &next)
            .await
            .unwrap();
        recovered.clear(manager).await;
        let saved = manager.get_session(&session.id, false).await.unwrap();
        assert_eq!(PromptMarker::for_session(&saved).unwrap().run_id, "next");
        next.clear(manager).await;
        let saved = manager.get_session(&session.id, false).await.unwrap();
        assert!(PromptMarker::for_session(&saved).is_none());
    }

    #[tokio::test]
    async fn reconnect_replays_and_completes_one_prompt_after_transport_loss() {
        let root = tempfile::tempdir().unwrap();
        let (first, session) = isolated_server(root.path()).await;
        let working_dir = root.path().to_path_buf();
        let second = another_client(&first).await;
        let (go_offline, offline_gate) = tokio::sync::oneshot::channel();
        let (release, gate) = tokio::sync::oneshot::channel();
        let (mock, outgoing, incoming) = MockAgent {
            prompts: vec![vec![
                Step::Update(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                    "before".into(),
                ))),
                Step::Gate(offline_gate),
                Step::Update(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                    "during".into(),
                ))),
                Step::Gate(gate),
                Step::Update(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                    "after".into(),
                ))),
            ]],
            ..Default::default()
        }
        .start();
        let agent = Arc::new(
            AgentSession::open(
                "claude-acp".to_string(),
                GooseMode::Auto,
                AgentConfig {
                    command: PathBuf::new(),
                    args: vec![],
                    env_remove: vec![],
                    work_dir: root.path().to_path_buf(),
                    mcp_servers: vec![],
                    session_config_options: vec![],
                    model_config_option_id: None,
                    mode_mapping: HashMap::new(),
                },
                AcpAgent::connect_with_streams(outgoing, incoming)
                    .await
                    .unwrap(),
                None,
            )
            .await
            .unwrap(),
        );
        first
            .services
            .providers
            .set_backend(&session.id, Backend::Agent(agent))
            .await;
        first
            .services
            .switch_provider(
                &session.id,
                "claude-acp",
                oi_kit_providers::model::ModelConfig::new(crate::acp::ACP_CURRENT_MODEL),
            )
            .await
            .unwrap();

        let id = &session.id;
        timeout(Duration::from_secs(15), async {
            let origin = first.clone();
            let prompt_session = id.clone();
            with_client_notifications(first.clone(), id, |mut notices| async move {
                let waiter = tokio::spawn(async move {
                    let request =
                        PromptRequest::new(SessionId::new(prompt_session), vec!["work".into()])
                            .meta(opt_in());
                    origin
                        .on_prompt(origin.client_cx.get().unwrap(), request)
                        .await
                });
                loop {
                    let notification = notices.recv().await.unwrap();
                    if matches!(notification.update, SessionUpdate::AgentMessageChunk(_)) {
                        break;
                    }
                }
                waiter.abort();
                let _ = waiter.await;
            })
            .await;
            drop(HttpLease(first.clone()));
            let old_run = first
                .runs()
                .agent_run_id(id)
                .expect("run survives the lost prompt waiter");
            go_offline.send(()).unwrap();
            let run = first.http_run(id).unwrap();
            while !run
                .state
                .lock()
                .await
                .partial
                .as_ref()
                .is_some_and(|m| m.as_concat_text().contains("during"))
            {
                tokio::task::yield_now().await;
            }
            let saved = first
                .services
                .session_manager
                .get_session(id, false)
                .await
                .unwrap();
            assert_eq!(PromptMarker::for_session(&saved).unwrap().run_id, old_run);
            let resumed = second.clone();
            with_client_notifications(second.clone(), id, |mut notices| async move {
                let request =
                    LoadSessionRequest::new(SessionId::new(id.clone()), working_dir).meta(opt_in());
                resumed
                    .on_load_session(resumed.client_cx.get().unwrap(), request)
                    .await
                    .unwrap();
                let mut chunks = String::new();
                let mut release = Some(release);
                loop {
                    let notification = notices.recv().await.unwrap();
                    match notification.update {
                        SessionUpdate::AgentMessageChunk(chunk) => {
                            if let ContentBlock::Text(text) = chunk.content {
                                chunks.push_str(&text.text);
                            }
                        }
                        SessionUpdate::SessionInfoUpdate(info) => {
                            let Some(meta) = info.meta else { continue };
                            let Some(run) = meta.get("goose").and_then(|m| m.get("activeRunId"))
                            else {
                                continue;
                            };
                            if run.is_null() {
                                break;
                            }
                            assert_eq!(run.as_str(), Some(old_run.as_str()));
                            assert_eq!(chunks, "beforeduring");
                            release.take().unwrap().send(()).unwrap();
                        }
                        _ => {}
                    }
                }
                assert_eq!(chunks, "beforeduringafter");
            })
            .await;
        })
        .await
        .unwrap();
        assert_eq!(mock.received("session/prompt").len(), 1);
        assert!(first.runs().agent_run_id(id).is_none());
        let saved = first
            .services
            .session_manager
            .get_session(id, false)
            .await
            .unwrap();
        assert!(PromptMarker::for_session(&saved).is_none());
        assert!(first
            .services
            .session_manager
            .get_session(id, true)
            .await
            .unwrap()
            .conversation
            .unwrap()
            .messages()
            .iter()
            .any(|message| message.as_concat_text().contains("after")));
    }

    #[tokio::test]
    async fn pending_decisions_follow_the_run_and_reject_old_connections() {
        let root = tempfile::tempdir().unwrap();
        let (first, mut session) = isolated_server(root.path()).await;
        let second = another_client(&first).await;
        let cancel = CancellationToken::new();
        assert!(first
            .services
            .start_prompt_run(
                &session.id,
                first.connection_id,
                Attachment {
                    client: client_context(&GoosePlatform::GooseCli, None),
                    session_names: None,
                },
                "run".into(),
                cancel.clone(),
            )
            .await
            .is_ok());
        let route = first
            .http_runs
            .get()
            .unwrap()
            .start(&session.id, "run", &first);
        let first_decision = first.http_decision(&session.id).unwrap();
        assert!(second
            .on_delete_session(DeleteSessionRequest::new(SessionId::new(
                session.id.clone()
            )))
            .await
            .is_err());
        {
            let mut delivery = route.state.lock().await;
            delivery.observe(&Message::assistant().with_action_required(
                "approval",
                "shell".into(),
                Default::default(),
                None,
            ));
            delivery.rebind(&second, &mut session);
            assert_eq!(delivery.pending().count(), 1);
        }
        assert!(second.http_run("another-session").is_none());
        assert!(!first_decision.claim("approval").await);
        let answer = second.http_decision(&session.id).unwrap();
        assert!(answer.claim("approval").await);
        assert!(!answer.claim("approval").await);
        assert!(!cancel.is_cancelled());
        assert!(first
            .on_cancel(CancelNotification::new(SessionId::new(session.id.clone())))
            .await
            .is_err());
        assert!(!cancel.is_cancelled());
        second
            .services
            .attach_session(
                &session.id,
                second.connection_id,
                Attachment {
                    client: client_context(&GoosePlatform::GooseCli, None),
                    session_names: None,
                },
            )
            .await;
        second
            .on_cancel(CancelNotification::new(SessionId::new(session.id.clone())))
            .await
            .unwrap();
        assert!(cancel.is_cancelled());
        first.clear_active_run(&session.id, "run").await;
        drop(route);
        assert!(second.http_run(&session.id).is_none());
    }

    #[test]
    fn new_tool_result_allows_reused_completion_id_after_reconnect() {
        let mut delivery = Delivery::default();
        delivery.replayed.insert("fixed-id".to_string());
        let reply = Message::assistant()
            .with_id("fixed-id")
            .with_text("after reply");
        assert!(!delivery.observe(&reply));
        let result = Message::user()
            .with_id("new-result")
            .with_tool_response("ask", Ok(rmcp::model::CallToolResult::success(Vec::new())));
        assert!(delivery.observe(&result));
        assert!(delivery.observe(&reply));
    }

    #[test]
    fn replay_deduplicates_queued_chunks_but_preserves_uncommitted_text() {
        let mut delivery = Delivery::default();
        let chunk = |text: &str| Message::assistant().with_id("reply").with_text(text);
        assert!(delivery.observe(&chunk("first")));
        assert!(delivery.observe(&chunk(" second")));
        assert_eq!(
            delivery.partial.as_ref().unwrap().as_concat_text(),
            "first second"
        );
        delivery.replayed.insert("reply".into());
        assert!(!delivery.observe(&chunk(" second")));
        assert!(delivery.observe(&Message::assistant().with_id("next").with_text("next")));
        assert_eq!(delivery.partial.unwrap().as_concat_text(), "next");
    }
}
