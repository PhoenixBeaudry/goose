use super::*;

/// Inspect descendants of an open session, optionally including one worker's recent activity.
#[derive(Debug, Default, Clone, Serialize, Deserialize, JsonSchema, JsonRpcRequest)]
#[request(method = "_goose/unstable/session/team", response = GetAgentTeamResponse)]
#[serde(rename_all = "camelCase")]
pub struct GetAgentTeamRequest {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, JsonSchema, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct GetAgentTeamResponse {
    pub workers: Vec<AgentWorker>,
    pub activity: Vec<AgentActivity>,
    /// Some workers or earlier activity were omitted from this snapshot.
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentWorkerStatus {
    Queued,
    Blocked,
    Running,
    Waiting,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

/// The result of the task, independent of whether the worker finished reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentWorkerOutcome {
    Succeeded,
    Partial,
    Blocked,
    Failed,
    Cancelled,
}

impl std::fmt::Display for AgentWorkerOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Succeeded => "succeeded",
            Self::Partial => "partial",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentWorker {
    pub id: String,
    pub parent_id: String,
    pub title: String,
    pub role: String,
    pub acceptance: String,
    pub background: bool,
    pub external: bool,
    pub status: AgentWorkerStatus,
    /// Absent while active or when an older worker or custom recipe did not declare an outcome.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<AgentWorkerOutcome>,
    pub provider: String,
    pub model: String,
    pub created_at: String,
    pub updated_at: String,
    pub tokens: u64,
    pub tool_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub depends_on: Vec<String>,
    pub files: Vec<String>,
    pub can_cancel: bool,
    pub can_steer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentActivityKind {
    User,
    Assistant,
    Tool,
    Result,
    Error,
    Approval,
}

/// User-visible text only. Binary content, private reasoning and tool metadata are excluded.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgentActivity {
    pub id: String,
    pub kind: AgentActivityKind,
    pub text: String,
    pub timestamp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentControlAction {
    #[default]
    Cancel,
    Steer,
}

/// Send a control action to a managed descendant of the open session.
#[derive(Debug, Default, Clone, Serialize, Deserialize, JsonSchema, JsonRpcRequest)]
#[request(method = "_goose/unstable/session/team/control", response = EmptyResponse)]
#[serde(rename_all = "camelCase")]
pub struct ControlAgentRequest {
    pub session_id: String,
    pub worker_id: String,
    pub action: AgentControlAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
}
