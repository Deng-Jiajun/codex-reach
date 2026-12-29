use crate::{ApiError, AppState, desktop::Ipc, model_catalog, native_queue, runtime};
use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    model: String,
    thinking: String,
}

impl Selection {
    fn matches(&self, settings: &Value) -> bool {
        settings["model"] == self.model && settings["reasoningEffort"] == self.thinking
    }

    fn requires_change(&self, current: &Value) -> Result<bool> {
        if self.matches(current) {
            return Ok(false);
        }
        ensure!(
            self.thinking == "persistent" || current["reasoningEffort"] == "persistent",
            "会话参数已变化，请重新打开发送参数"
        );
        Ok(true)
    }
}

async fn current(state: &AppState, id: &str) -> Result<(Value, Option<Arc<Ipc>>)> {
    if let Ok(client) = state.ipc().await
        && let Some(settings) = client.read_settings(id).await?
    {
        return Ok((settings, Some(client)));
    }
    let mut metadata = state
        .app_server
        .call("thread/read", json!({"threadId":id,"includeTurns":false}))
        .await?;
    ensure!(metadata["thread"]["id"] == id, "会话标识不匹配");
    Ok((metadata["thread"].take(), None))
}

pub async fn read(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (settings, _) = current(&state, &id).await?;
    Ok(Json(
        json!({"model":settings["model"],"thinking":settings["reasoningEffort"]}),
    ))
}

async fn apply(state: &AppState, id: &str, selection: &Selection) -> Result<()> {
    let _guard = state
        .send_gate(id)
        .await
        .try_lock_owned()
        .context("正在处理这条对话的其他操作，请稍后再保存")?;
    let (settings, ipc) = current(state, id).await?;
    if !selection.requires_change(&settings)? {
        return Ok(());
    }
    ensure!(
        native_queue::supports_effort(
            &model_catalog(state).await?,
            &selection.model,
            &selection.thinking
        ),
        "当前模型不支持所选思考深度，请刷新发送参数"
    );
    ensure!(
        !state.queue.has_pending(id)?,
        "手机队列中还有消息，请等投递完成后再切换思考深度"
    );
    let view = state.runtime(id, None).await?;
    ensure!(
        runtime::can_dispatch(&view),
        "请等当前轮次结束后再切换思考深度"
    );
    ensure!(
        view["control"] == ipc.is_some(),
        "桌面控制状态已变化，请重新打开发送参数"
    );
    if let Some(client) = ipc {
        let queue = state
            .app_server
            .call("thread/queue/list", json!({"threadId":id,"limit":1}))
            .await?;
        native_queue::require_empty_queue(&queue)?;
        let owner = client
            .follow(id)
            .await?
            .context("桌面已释放对话，请重新保存")?;
        client
            .update_model_settings(
                id,
                &owner,
                json!({"model":selection.model,"effort":selection.thinking}),
            )
            .await?;
        let saved = client.read_settings(id).await?;
        ensure!(
            saved.as_ref().is_some_and(|s| selection.matches(s)),
            "未能确认所选模型和思考深度，请核对会话参数"
        );
    } else {
        state
            .apply_idle_settings(id, &selection.model, &selection.thinking)
            .await?;
    }
    Ok(())
}

pub async fn save(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(selection): Json<Selection>,
) -> Result<Json<Selection>, ApiError> {
    if Uuid::parse_str(&id).is_err() || selection.model.is_empty() || selection.thinking.is_empty()
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "请明确选择对话、模型和思考深度".into(),
        ));
    }
    tokio::time::timeout(Duration::from_secs(20), apply(&state, &id, &selection))
        .await
        .map_err(|_| {
            ApiError(
                StatusCode::GATEWAY_TIMEOUT,
                "保存超时，请重新打开发送参数核对当前设置".into(),
            )
        })?
        .map_err(|err| ApiError(StatusCode::CONFLICT, err.to_string()))?;
    Ok(Json(selection))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_persistent_transitions_require_a_writer() {
        let mut target = Selection {
            model: "one".into(),
            thinking: "persistent".into(),
        };
        let high = json!({"model":"one","reasoningEffort":"high"});
        let persistent = json!({"model":"one","reasoningEffort":"persistent"});
        assert!(target.requires_change(&high).unwrap());
        assert!(!target.requires_change(&persistent).unwrap());
        assert!(
            target
                .requires_change(&json!({"model":"two","reasoningEffort":"persistent"}))
                .unwrap()
        );
        target.thinking = "high".into();
        assert!(target.requires_change(&persistent).unwrap());
        assert!(!target.requires_change(&high).unwrap());
        assert!(
            target
                .requires_change(&json!({"model":"one","reasoningEffort":"low"}))
                .is_err()
        );
    }

    #[test]
    fn saving_depth_cannot_submit_a_message_or_modify_permissions() {
        for extra in ["prompt", "input", "approvalPolicy", "expectedPermission"] {
            let mut fields = json!({"model":"one","thinking":"persistent"});
            fields[extra] = json!("unrelated");
            assert!(serde_json::from_value::<Selection>(fields).is_err());
        }
        assert!(serde_json::from_value::<Selection>(json!({"thinking":"persistent"})).is_err());
    }
}
