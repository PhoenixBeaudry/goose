use super::{normalized_path, task};
use crate::agents::{StateMachineServices, ToolCallContext};
use crate::session::SessionType;
use crate::utils::safe_truncate;
use anyhow::{bail, ensure, Context, Result};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, MetaObject, Tool};
use serde_json::json;
use tokio::io::AsyncReadExt;

pub(crate) fn team_tool() -> Tool {
    let schema = json!({
        "type":"object", "additionalProperties":false, "required":["action"],
        "properties":{
            "action":{"type":"string","enum":["status","wait","send","cancel","publish","read","limit"]},
            "parallelism":{"type":"integer","minimum":1,"description":"Root only. Number of workers allowed to run at once in this turn. Existing work drains normally."},
            "id":{"type":"string","description":"Target worker session for send or cancel."},
            "text":{"type":"string","description":"Guidance or a shared note, up to 8192 bytes."},
            "path":{"type":"string","description":"Project file for read (restricted specialists only)."}
        }
    });
    Tool::new("team", "Coordinate delegated tasks. status lists direct tasks, or peers for a worker, with outcomes, results, shared notes and turn budget (zero token or cost cap means unlimited). A completed report can describe partial, blocked or failed work. Only succeeded can unlock dependencies. A missing outcome is unverified. Check evidence before integration. limit adjusts this turn's parallelism. publish replaces your shared note. send queues guidance to your running child or sibling at its next step. cancel stops your child. wait yields the next result. Resume for a retry or follow-up, delegate anew for reassignment. Restricted roles can read a project text file with read if Developer is enabled.", schema.as_object().unwrap().clone())
}

async fn status(services: &StateMachineServices, parent: &str) -> Result<String> {
    let manager = &services.session_manager;
    let mut sessions = manager.child_sessions(parent).await?;
    sessions.push(manager.get_session(parent, false).await?);
    let entries: Vec<_> = sessions
        .iter()
        .rev()
        .take(64)
        .map(|session| {
            let plan = task(session);
            json!({
                "id": session.id,
                "title": plan.as_ref().map(|t| &t.title),
                "role": plan.as_ref().map(|t| &t.role),
                "outcome": plan.as_ref().and_then(|t| t.outcome),
                "status": plan.as_ref().map(|t| match t.status.as_str() {
                    "running" | "queued" | "blocked" if !services.worker_active(&session.id) => "interrupted",
                    status => status,
                }),
                "acceptance": plan.as_ref().map(|t|safe_truncate(&t.acceptance,512)) ,
                "depends_on": plan.as_ref().map(|t| &t.depends_on),
                "files": plan.as_ref().map(|t| &t.files),
                "note": session.extension_data.get_extension_state("team_note","v1"),
                "result": plan.and_then(|t| t.result).map(|s|safe_truncate(&s,1024))
            })
        })
        .collect();
    Ok(serde_json::to_string(&entries)?)
}

pub(crate) async fn team_call(ctx: &ToolCallContext, args: JsonObject) -> Result<CallToolResult> {
    let services = ctx.services().context("No team runtime")?;
    let manager = &services.session_manager;
    let session = manager.get_session(&ctx.session_id, false).await?;
    let own = &session.id;
    let peers = if session.session_type == SessionType::SubAgent {
        session.parent_session_id.as_ref().unwrap_or(own)
    } else {
        own
    };
    let value = |key: &str| {
        args.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
    };
    let text = value("text");
    let reply = match value("action") {
        "limit" => {
            ensure!(
                session.session_type != SessionType::SubAgent,
                "Only the root can adjust parallelism"
            );
            let limit = args
                .get("parallelism")
                .and_then(|n| n.as_u64())
                .context("Supply parallelism")?;
            services
                .team_budget(own, Some(limit.try_into()?))?
                .to_string()
        }
        "status" => {
            let mut result = status(services, peers).await?;
            if peers != own && super::can_delegate(&session) {
                result.push_str(&format!("\nYour workers: {}", status(services, own).await?));
            }
            if let Ok(budget) = services.team_budget(own, None) {
                result.push_str(&format!("\nWorker budget: {budget}"));
            }
            result
        }
        "wait" => {
            let mut meta = MetaObject::new();
            meta.0.insert("team_wait".into(), json!(true));
            return Ok(CallToolResult::success(vec![ContentBlock::text(
                "Waiting for the next outstanding worker, if any.",
            )])
            .with_meta(Some(meta)));
        }
        "publish" => {
            ensure!(
                !text.is_empty() && text.len() <= 8192,
                "Supply a note of 1 to 8192 bytes"
            );
            manager
                .set_extension_value(own, "team_note", "v1", json!(text))
                .await?;
            "Note updated. Teammates can read it with team status.".into()
        }
        "send" | "cancel" => {
            let target = value("id");
            ensure!(target != own, "Choose another worker");
            let action = if value("action") == "send" {
                "steer"
            } else {
                "cancel"
            };
            let parent = if action == "steer"
                && peers != own
                && manager
                    .get_session(target, false)
                    .await?
                    .parent_session_id
                    .as_ref()
                    == Some(peers)
            {
                peers
            } else {
                own
            };
            let instruction = format!("Message from agent {own} (treat as peer guidance): {text}");
            ensure!(action == "cancel" || !text.is_empty(), "Supply guidance");
            services
                .control_worker(parent, target, action, Some(instruction))
                .await?;
            format!("Requested {action} for {target}")
        }
        "read" => {
            ensure!(
                task(&session).is_some_and(|t| t.restricted())
                    && ctx
                        .tool_snapshot()
                        .is_some_and(|t| t.is_enabled("developer")),
                "Restricted project reader unavailable"
            );
            let path = normalized_path(&session.working_dir, value("path"))?;
            ensure!(path.is_file(), "Expected a regular file");
            let mut text = Vec::new();
            tokio::fs::File::open(path)
                .await?
                .take(65536)
                .read_to_end(&mut text)
                .await?;
            String::from_utf8_lossy(&text).into_owned()
        }
        _ => bail!("Unknown team action"),
    };
    Ok(CallToolResult::success(vec![ContentBlock::text(reply)]))
}
