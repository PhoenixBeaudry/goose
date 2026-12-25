use crate::action_required_manager::{ElicitationOutcome, ElicitationPrompt};
use crate::agents::ToolCallContext;
use anyhow::{ensure, Context, Result};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const POLICY: &str = "Ask the user only for a consequential decision you cannot resolve from their instructions, available evidence or the coordinator. Use this for a genuine blocker where guessing risks significant rework, data loss or an unwanted external action. First check team notes. Prefer a safe, reversible assumption for routine details. Only one question is available to the entire team per user turn. Never use it for progress updates, routine confirmations, credentials or permission to run tools. If skipped, continue independent work and report the blocker without assuming consent.";

pub(crate) fn question_tool() -> Tool {
    let schema = json!({
        "type":"object","required":["question","reason"],"additionalProperties":false,
        "properties":{
            "question":{"type":"string","minLength":1,"maxLength":400,"description":"One concise decision that only the user can make."},
            "reason":{"type":"string","minLength":1,"maxLength":500,"description":"Explain the consequence of guessing and why available context is insufficient."},
            "options":{"type":"array","minItems":2,"maxItems":4,"uniqueItems":true,
                "description":"Optional short choices, recommended answer first. The user can always type a different answer.",
                "items":{"type":"string","minLength":1,"maxLength":160}}
        }
    });
    Tool::new("ask_user", POLICY, schema.as_object().unwrap().clone()).annotate(
        ToolAnnotations::from_raw(
            Some("Ask a question".into()),
            Some(true),
            Some(false),
            Some(false),
            Some(false),
        ),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    question: String,
    reason: String,
    #[serde(default)]
    options: Vec<String>,
}

impl Question {
    fn parse(args: JsonObject) -> Result<Self> {
        let mut q: Self = serde_json::from_value(args.into())?;
        q.question = q.question.trim().into();
        q.reason = q.reason.trim().into();
        ensure!(
            (1..=400).contains(&q.question.chars().count())
                && (1..=500).contains(&q.reason.chars().count()),
            "Supply one concise question and explain why guessing would matter"
        );
        ensure!(
            q.options.is_empty() || (2..=4).contains(&q.options.len()),
            "Supply two to four choices or omit them"
        );
        let mut seen = std::collections::HashSet::new();
        for option in &mut q.options {
            *option = option.trim().to_string();
            ensure!(
                (1..=160).contains(&option.chars().count()) && seen.insert(option.to_lowercase()),
                "Use distinct, short, non-empty choices"
            );
        }
        Ok(q)
    }
}

pub(crate) async fn ask_user(
    ctx: &ToolCallContext,
    args: JsonObject,
    cancel: CancellationToken,
) -> Result<CallToolResult> {
    let q = Question::parse(args)?;
    let services = ctx.services().context("No interactive runtime")?;
    let sender = ctx
        .actions
        .clone()
        .context("Questions are unavailable in this client")?;
    let manager = services.session_manager.clone();
    let session = manager.get_session(&ctx.session_id, false).await?;
    let task = super::task(&session);
    let requester = task
        .as_ref()
        .map(|t| t.title.as_str())
        .filter(|t| !t.is_empty())
        .unwrap_or("Goose");
    let mut context = json!({"requester": requester,"rationale":q.reason,"options":q.options});
    if task.is_some() {
        context["workerId"] = json!(session.id);
    }
    let description = if q.options.is_empty() {
        q.reason
    } else {
        format!(
            "{} Suggestions (first recommended): {}. You can also enter another answer.",
            q.reason,
            q.options.join(" / ")
        )
    };
    let prompt = ElicitationPrompt {
        requester: Some(requester.to_owned()),
        context: Some(json!({"askUser":context})),
        message: q.question,
        schema: json!({"type":"object","properties":{"answer":{"type":"string","title":"Your answer","description":description}},"required":["answer"]}),
        timeout: Duration::from_secs(300),
    };
    services.reserve_question(&session.id)?;
    // Keep the request alive through cancellation long enough to remove its
    // pending entry. Closing the action stream also stops the waiter.
    let result = tokio::spawn(async move {
        manager
            .action_required()
            .request_on_stream(session.id, sender, prompt, cancel)
            .await
    })
    .await?;
    let text = match result {
        Ok(ElicitationOutcome::Accept(value)) => value
            .get("answer")
            .and_then(|answer| answer.as_str())
            .map(str::trim)
            .filter(|answer| !answer.is_empty())
            .map(|answer| format!("User answer: {answer}")),
        Ok(ElicitationOutcome::Decline | ElicitationOutcome::Cancel) | Err(_) => None,
    };
    let message = text.unwrap_or_else(|| {
        "No answer received. Do not ask again this turn. Continue independent work or report the blocker. Do not infer consent.".into()
    });
    Ok(CallToolResult::success(vec![ContentBlock::text(message)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_one_clear_decision_with_distinct_choices() {
        for args in [
            json!({"question":"?","reason":"  "}),
            json!({"question":"?","reason":"unclear","options":["one"]}),
            json!({"question":"?","reason":"unclear","options":["Yes"," yes "]}),
        ] {
            assert!(Question::parse(args.as_object().unwrap().clone()).is_err());
        }
    }
}
