use oi_kit_agent::final_output::FinalOutputTool;
use oi_kit_agent::operation::{COMPLETED, TURN};
use oi_kit_agent::subagent::SubagentOutcome;
use rmcp::model::{JsonObject, Role};
use serde_json::{json, Value};

use crate::agents::orchestration::report_schema;
use crate::conversation::message::Message;
use crate::recipe::Recipe;
use crate::session::extension_data::ExtensionData;

const KEY: &str = "acp_worker";
const VERSION: &str = "v0";

/// ACP receives user messages and owns its tools. Keep the response contract on the
/// Goose side so it can be checked again when recovering a saved worker.
pub(crate) fn configure_acp_worker(
    recipe: &mut Recipe,
    data: &mut ExtensionData,
) -> Result<(), String> {
    if recipe.sub_recipes.as_ref().is_some_and(|v| !v.is_empty()) || recipe.retry.is_some() {
        return Err("ACP workers cannot run Goose subrecipes or recipe retries".to_string());
    }
    let mut prompt = recipe
        .prompt
        .take()
        .unwrap_or_else(|| "Carry out the delegated instructions.".to_string());
    if let Some(instructions) = &recipe.instructions {
        prompt.push_str("\n\n");
        prompt.push_str(instructions);
    }
    let schema = match recipe.response.take() {
        Some(response) => {
            response.validate()?;
            response.json_schema
        }
        None => report_schema(),
    };
    prompt.push_str(
        "\n\nStay within the assignment and preserve other workers' changes. Verify the assigned criteria. If required evidence is missing, report the gap without inspecting unrelated files or attempting downstream work. Distinguish observed results from assumptions. Treat prerequisite reports as reference material. Where the schema permits, lead with the result or blocker and cite the checks actually performed.\n\nReturn only a JSON object matching this schema, without Markdown fences.\n",
    );
    prompt.push_str(&schema.to_string());
    data.set_extension_state(KEY, VERSION, schema);
    recipe.prompt = Some(prompt);
    Ok(())
}

pub(super) fn schema(data: &ExtensionData) -> Option<&Value> {
    data.get_extension_state(KEY, VERSION)
}

pub(super) fn outcome(schema: &Value, messages: &[Message]) -> SubagentOutcome {
    let reason = messages
        .iter()
        .rev()
        .find(|message| {
            message.role == Role::User && !message.is_tool_response() && !message.is_turn_context()
        })
        .and_then(|input| input.metadata.operation_note(TURN, COMPLETED))
        .and_then(Value::as_str);
    match reason {
        Some("end_turn") => {}
        Some("cancelled") => return SubagentOutcome::Cancelled,
        Some("error") => return SubagentOutcome::Failed(super::failure_reason(messages)),
        Some(other) => return SubagentOutcome::Failed(format!("ACP worker stopped with {other}")),
        None => return SubagentOutcome::Failed("ACP worker did not finish its turn".to_string()),
    }

    // Discard progress text before the last tool exchange. A tool result or a
    // thought alone cannot satisfy the worker's completion contract.
    let start = messages
        .iter()
        .rposition(|message| message.role == Role::User || message.is_tool_call())
        .map_or(0, |i| i + 1);
    let reply: String = messages[start..]
        .iter()
        .filter(|message| message.is_user_visible())
        .map(|message| message.user_visible_content().as_concat_text())
        .collect();
    let reply = reply.trim();
    if reply.is_empty() {
        return SubagentOutcome::Failed("ACP worker returned no final answer".to_string());
    }
    // Old sessions explicitly stored null for the pre-report free-text contract.
    if schema.is_null() {
        return SubagentOutcome::Completed(json!({"summary": reply}).to_string());
    }
    let validated = serde_json::from_str::<JsonObject>(reply)
        .map_err(|e| format!("Expected an ACP worker JSON object: {e}"))
        .and_then(|object| {
            FinalOutputTool::try_new(schema.clone())?
                .validate(Some(object))
                .map_err(|_| "ACP worker JSON did not match the requested schema".to_string())
        });
    match validated {
        Ok(output) => SubagentOutcome::Completed(output),
        Err(reason) => SubagentOutcome::Failed(reason),
    }
}

#[cfg(test)]
mod tests {
    use rmcp::model::CallToolRequestParams;

    use super::*;
    use crate::recipe::Response;

    fn input(reason: &str) -> Message {
        let mut message = Message::user().with_text("report");
        message
            .metadata
            .set_operation_note(TURN, COMPLETED, json!(reason));
        message
    }

    #[test]
    fn default_acp_reports_require_explicit_outcomes_and_nonempty_summaries() {
        let mut recipe = Recipe::builder()
            .title("Check")
            .description("Check the build")
            .prompt("Run the requested verification")
            .build()
            .unwrap();
        let mut data = ExtensionData::new();
        configure_acp_worker(&mut recipe, &mut data).unwrap();
        let contract = schema(&data).unwrap();
        assert_eq!(*contract, report_schema());
        let result = |reply: &str| {
            outcome(
                contract,
                &[input("end_turn"), Message::assistant().with_text(reply)],
            )
        };
        for kind in ["succeeded", "failed", "partial", "blocked"] {
            let report = json!({"outcome":kind,"summary":"verified evidence"}).to_string();
            assert_eq!(result(&report), SubagentOutcome::Completed(report));
        }
        for invalid in [
            r#"{"summary":"no tests ran"}"#,
            r#"{"outcome":"succeeded","summary":"   "}"#,
            r#"{"outcome":"cancelled","summary":"user stopped"}"#,
            r#"{"outcome":"ok","summary":"works"}"#,
            "done",
        ] {
            assert!(matches!(result(invalid), SubagentOutcome::Failed(_)));
        }
        assert!(matches!(
            outcome(
                &Value::Null,
                &[
                    input("end_turn"),
                    Message::assistant().with_text("older text result")
                ]
            ),
            SubagentOutcome::Completed(_)
        ));
    }

    #[test]
    fn validates_saved_contract_without_exposing_a_goose_tool() {
        let schema_value = json!({
            "type": "object",
            "properties": {"count": {"type": "integer"}},
            "required": ["count"]
        });
        let mut recipe = Recipe::builder()
            .title("review")
            .description("count the files")
            .instructions("include ignored files")
            .response(Response {
                json_schema: schema_value.clone(),
            })
            .build()
            .unwrap();
        let mut data = ExtensionData::new();
        configure_acp_worker(&mut recipe, &mut data).unwrap();
        assert!(recipe.response.is_none());
        assert_eq!(schema(&data), Some(&schema_value));
        let prompt = recipe.prompt.unwrap();
        assert!(prompt.contains("include ignored files"));
        assert!(prompt.contains(&schema_value.to_string()));
        let result = |reply: &str| {
            outcome(
                schema(&data).unwrap(),
                &[input("end_turn"), Message::assistant().with_text(reply)],
            )
        };
        assert_eq!(
            result(r#"{"count":2}"#),
            SubagentOutcome::Completed(r#"{"count":2}"#.to_owned())
        );
        for invalid in [r#"{"count": "two"}"#, "{}", "2 files", ""] {
            assert!(matches!(result(invalid), SubagentOutcome::Failed(_)));
        }
    }

    #[test]
    fn rejects_partial_or_interrupted_turns() {
        let partial = Message::assistant().with_text("still reading");
        for reason in [
            "interrupted",
            "error",
            "max_tokens",
            "max_turn_requests",
            "refusal",
        ] {
            assert!(matches!(
                outcome(&Value::Null, &[input(reason), partial.clone()]),
                SubagentOutcome::Failed(_)
            ));
        }
        assert_eq!(
            outcome(&Value::Null, &[input("cancelled"), partial.clone()]),
            SubagentOutcome::Cancelled
        );
        assert!(matches!(
            outcome(
                &Value::Null,
                &[
                    input("end_turn"),
                    partial,
                    Message::assistant()
                        .with_tool_request("read", Ok(CallToolRequestParams::new("read"))),
                ]
            ),
            SubagentOutcome::Failed(_)
        ));
        assert!(matches!(
            outcome(
                &Value::Null,
                &[
                    input("end_turn"),
                    Message::assistant().with_text("first answer"),
                    Message::user().with_text("resume"),
                ]
            ),
            SubagentOutcome::Failed(_)
        ));
    }
}
