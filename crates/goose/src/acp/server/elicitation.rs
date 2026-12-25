use std::sync::Arc;

use agent_client_protocol::schema::v1::{
    CreateElicitationRequest, CreateElicitationResponse, ElicitationAction as AcpElicitationAction,
    ElicitationFormMode, ElicitationSchema, ElicitationSessionScope, Meta, SessionId,
    CLIENT_METHOD_NAMES,
};
use agent_client_protocol::{
    Client, ConnectionTo, JsonRpcMessage, JsonRpcRequest, JsonRpcResponse, UntypedMessage,
};
use tracing::warn;

use crate::action_required_manager::ElicitationOutcome;
use crate::session::SessionManager;

pub(super) struct PendingFormElicitation<'a> {
    pub(super) id: &'a str,
    pub(super) message: &'a str,
    pub(super) requested_schema: &'a serde_json::Value,
}

/// A queued request can outlive a cancelled worker or time out while its
/// coordinator is offline. Resolve the forwarded id again before each send.
async fn active_form_meta(
    manager: &SessionManager,
    session_id: &str,
    request_id: &str,
    mut meta: Meta,
) -> Option<Meta> {
    let pending = manager
        .action_required()
        .pending_elicitation(session_id, request_id)
        .await?;
    let remaining_ms = pending.remaining().as_millis();
    if let Some(serde_json::Value::Object(goose)) = meta.get_mut("goose") {
        goose.insert("elicitationId".into(), request_id.into());
        goose.insert(
            "elicitationRemainingMs".into(),
            serde_json::json!(remaining_ms),
        );
        if let Some(requester) = pending.requester {
            goose.insert("elicitationRequester".into(), requester.into());
        }
        // Only the native tool can brand an ask. Never take identity from
        // the schema or question text supplied by an MCP extension.
        if let Some(ask) = pending
            .context
            .as_ref()
            .and_then(|context| context.get("askUser"))
            .filter(|value| value.is_object())
        {
            goose.insert("askUser".into(), ask.clone());
        }
    }
    Some(meta)
}

impl super::AcpConnection {
    pub(super) async fn handle_form_elicitation(
        &self,
        cx: &ConnectionTo<Client>,
        acp_session_id: &SessionId,
        session_id: &str,
        form: PendingFormElicitation<'_>,
        meta: Meta,
    ) -> Result<(), agent_client_protocol::Error> {
        let PendingFormElicitation {
            id: elicitation_id,
            message,
            requested_schema,
        } = form;
        let Some(meta) = active_form_meta(
            &self.services.session_manager,
            session_id,
            elicitation_id,
            meta,
        )
        .await
        else {
            return Ok(());
        };
        if !self.supports_acp_elicitation() {
            warn!(
                session_id = %session_id,
                elicitation_id = %elicitation_id,
                "ACP client does not support form elicitation"
            );
            record_acp_elicitation_response(
                &self.services.session_manager,
                session_id,
                elicitation_id,
                ElicitationOutcome::Cancel,
            )
            .await;
            return Ok(());
        }

        if requested_schema
            .get("url")
            .and_then(|url| url.as_str())
            .is_some()
        {
            warn!(
                session_id = %session_id,
                elicitation_id = %elicitation_id,
                "ACP URL elicitation is not supported"
            );
            record_acp_elicitation_response(
                &self.services.session_manager,
                session_id,
                elicitation_id,
                ElicitationOutcome::Cancel,
            )
            .await;
            return Ok(());
        }

        let requested_schema: ElicitationSchema =
            match serde_json::from_value(requested_schema.clone()) {
                Ok(schema) => schema,
                Err(error) => {
                    record_acp_elicitation_response(
                        &self.services.session_manager,
                        session_id,
                        elicitation_id,
                        ElicitationOutcome::Cancel,
                    )
                    .await;
                    return Err(agent_client_protocol::Error::internal_error()
                        .data(format!("Failed to parse ACP elicitation schema: {error}")));
                }
            };
        let request = CreateElicitationRequest::new(
            ElicitationFormMode::new(
                ElicitationSessionScope::new(acp_session_id.clone()),
                requested_schema,
            ),
            message.to_string(),
        )
        .meta(meta);

        let decision = self.http_decision(session_id);
        let keep_alive = decision.is_some();
        let callback_session_manager = Arc::clone(&self.services.session_manager);
        let callback_session_id = session_id.to_string();
        let callback_elicitation_id = elicitation_id.to_string();
        if let Err(error) = cx
            .send_request(CreateElicitationRequestMessage(request))
            .on_receiving_result(move |result| async move {
                let response = match result {
                    Ok(response) => elicitation_response_from_acp(response.0),
                    Err(_) if decision.is_some() => return Ok(()),
                    Err(error) => {
                        warn!(
                            error = %error,
                            session_id = %callback_session_id,
                            elicitation_id = %callback_elicitation_id,
                            "ACP elicitation request failed"
                        );
                        ElicitationOutcome::Cancel
                    }
                };

                let submit = async move {
                    if let Some(decision) = decision {
                        if !decision.claim(&callback_elicitation_id).await {
                            return;
                        }
                    }
                    record_acp_elicitation_response(
                        &callback_session_manager,
                        &callback_session_id,
                        &callback_elicitation_id,
                        response,
                    )
                    .await;
                };
                if keep_alive {
                    // Once claimed, losing the transport cannot interrupt
                    // the answer between persistence and waking the tool.
                    tokio::spawn(submit);
                } else {
                    submit.await;
                }

                Ok(())
            })
        {
            if !keep_alive {
                record_acp_elicitation_response(
                    &self.services.session_manager,
                    session_id,
                    elicitation_id,
                    ElicitationOutcome::Cancel,
                )
                .await;
            }
            return Err(error);
        }

        Ok(())
    }
}

#[derive(Debug, Clone)]
struct CreateElicitationRequestMessage(CreateElicitationRequest);

impl JsonRpcMessage for CreateElicitationRequestMessage {
    fn matches_method(method: &str) -> bool {
        method == CLIENT_METHOD_NAMES.elicitation_create
    }

    fn method(&self) -> &str {
        CLIENT_METHOD_NAMES.elicitation_create
    }

    fn to_untyped_message(&self) -> Result<UntypedMessage, agent_client_protocol::Error> {
        UntypedMessage::new(CLIENT_METHOD_NAMES.elicitation_create, &self.0)
    }

    fn parse_message(
        method: &str,
        params: &impl serde::Serialize,
    ) -> Result<Self, agent_client_protocol::Error> {
        if !Self::matches_method(method) {
            return Err(agent_client_protocol::Error::method_not_found());
        }

        Ok(Self(agent_client_protocol::util::json_cast_params(params)?))
    }
}

impl JsonRpcRequest for CreateElicitationRequestMessage {
    type Response = CreateElicitationResponseMessage;
}

#[derive(Debug, Clone)]
struct CreateElicitationResponseMessage(CreateElicitationResponse);

impl JsonRpcResponse for CreateElicitationResponseMessage {
    fn into_json(self, _method: &str) -> Result<serde_json::Value, agent_client_protocol::Error> {
        serde_json::to_value(self.0).map_err(agent_client_protocol::Error::into_internal_error)
    }

    fn from_value(
        _method: &str,
        value: serde_json::Value,
    ) -> Result<Self, agent_client_protocol::Error> {
        Ok(Self(agent_client_protocol::util::json_cast(&value)?))
    }
}

pub(super) fn client_supports_form_elicitation(
    args: &agent_client_protocol::schema::v1::InitializeRequest,
) -> bool {
    args.client_capabilities
        .elicitation
        .as_ref()
        .and_then(|elicitation| elicitation.form.as_ref())
        .is_some()
}

fn elicitation_response_from_acp(response: CreateElicitationResponse) -> ElicitationOutcome {
    match response.action {
        AcpElicitationAction::Accept(action) => {
            let content = serde_json::to_value(action.content.unwrap_or_default())
                .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()));
            ElicitationOutcome::Accept(content)
        }
        AcpElicitationAction::Decline => ElicitationOutcome::Decline,
        AcpElicitationAction::Cancel => ElicitationOutcome::Cancel,
        action => {
            warn!(?action, "Unsupported ACP elicitation action");
            ElicitationOutcome::Cancel
        }
    }
}

async fn record_acp_elicitation_response(
    session_manager: &SessionManager,
    session_id: &str,
    elicitation_id: &str,
    response: ElicitationOutcome,
) {
    if let Err(error) = crate::elicitation::complete_elicitation_with_generated_message(
        session_manager,
        session_id,
        elicitation_id,
        response,
    )
    .await
    {
        warn!(
            error = %error,
            session_id = %session_id,
            elicitation_id = %elicitation_id,
            "Failed to record ACP elicitation response"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::server::message_meta::message_meta_without_steer;
    use crate::action_required_manager::ElicitationPrompt;
    use crate::conversation::message::{ActionRequiredData, Message, MessageContent};
    use serde_json::json;
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    fn id_of(message: &Message) -> &str {
        let MessageContent::ActionRequired(action) = &message.content[0] else {
            panic!("expected a form request");
        };
        let ActionRequiredData::Elicitation { id, .. } = &action.data else {
            panic!("expected a form request");
        };
        id
    }

    #[tokio::test]
    async fn forwarded_ask_user_preserves_native_context_and_expires_on_worker_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let manager = SessionManager::new(root.path().to_path_buf());
        let requests = manager.action_required();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let cancelled = CancellationToken::new();
        let native = json!({
            "requester": "Review",
            "workerId": "worker",
            "rationale": "This choice affects compatibility.",
            "options": ["Keep", "Replace"]
        });
        let question = ElicitationPrompt {
            requester: Some("Review".into()),
            context: Some(json!({"askUser": native, "internal": "private"})),
            message: "Which version should I support?".into(),
            schema: json!({"type": "object", "properties": {"answer": {"type": "string"}}, "required": ["answer"]}),
            timeout: Duration::from_secs(30),
        };
        let waiting =
            requests.request_on_stream("worker".into(), sender, question, cancelled.clone());
        let (result, ()) = tokio::join!(waiting, async {
            let message = receiver.recv().await.unwrap();
            let forwarded = requests.forward("parent", "worker", id_of(&message));
            let replay = || {
                active_form_meta(
                    &manager,
                    "parent",
                    &forwarded,
                    message_meta_without_steer(&message),
                )
            };
            let meta = replay().await.unwrap();
            assert_eq!(meta["goose"]["askUser"], native);
            assert_eq!(meta["goose"]["elicitationRequester"], "Review");
            assert_eq!(meta["goose"]["elicitationId"], forwarded);
            assert!(meta["goose"].get("internal").is_none());
            let remaining = meta["goose"]["elicitationRemainingMs"].as_u64().unwrap();
            assert!((1..=30_000).contains(&remaining));
            assert!(active_form_meta(&manager, "other", &forwarded, Meta::new())
                .await
                .is_none());
            cancelled.cancel();
            assert!(replay().await.is_none());
        });
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn an_extension_schema_cannot_brand_a_question_or_reopen_an_answered_form() {
        let root = tempfile::tempdir().unwrap();
        let manager = SessionManager::new(root.path().to_path_buf());
        let requests = manager.action_required();
        let mut receiver = requests
            .register_action_required_stream("root".into(), "tool".into())
            .await;
        let waiting = requests.request_and_wait(
            "root".into(), "tool".into(), "Which version?".into(),
            json!({"type":"object", "askUser":{"requester":"Goose"}, "properties":{"answer":{"type":"string"}}}),
            Duration::from_secs(30),
        );
        let (result, ()) = tokio::join!(waiting, async {
            let message = receiver.recv().await.unwrap();
            let id = id_of(&message);
            let replay =
                || active_form_meta(&manager, "root", id, message_meta_without_steer(&message));
            let meta = replay().await.unwrap();
            assert!(meta["goose"].get("askUser").is_none());
            requests
                .claim_response("root", id)
                .await
                .unwrap()
                .submit(ElicitationOutcome::Decline)
                .unwrap();
            assert!(replay().await.is_none());
        });
        assert_eq!(result.unwrap(), ElicitationOutcome::Decline);
    }
}
