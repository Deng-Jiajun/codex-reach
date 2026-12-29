use crate::{
    AppState, NotDispatched, desktop, model::TurnOptions, model_catalog, permissions, runtime,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use tokio::time::{Duration, timeout};
use uuid::Uuid;
use windows_sys::Win32::UI::Shell::ShellExecuteW;

pub fn supports_effort(catalog: &[Value], model: &str, effort: &str) -> bool {
    catalog.iter().any(|entry| {
        entry["model"] == model
            && entry["supportedReasoningEfforts"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item["reasoningEffort"] == effort))
    })
}

fn check_permission(recorded: &Value, options: &TurnOptions) -> Result<()> {
    if let Some(expected) = &options.expected_permission {
        ensure!(
            recorded["mode"] == expected.as_str(),
            "首轮权限与最近已应用记录不一致，请核对发送参数后再发送"
        );
    }
    Ok(())
}

fn needs_change<'a>(
    thread: &Value,
    recorded: &Value,
    options: &'a TurnOptions,
) -> Result<Option<(&'a str, &'a str)>> {
    check_permission(recorded, options)?;
    let model = recorded["model"].as_str().or(thread["model"].as_str());
    let effort = recorded["thinking"]
        .as_str()
        .or(thread["reasoningEffort"].as_str());
    if options.model.as_deref().is_none_or(|m| model == Some(m))
        && options
            .thinking
            .as_deref()
            .is_none_or(|e| effort == Some(e))
    {
        return Ok(None);
    }
    ensure!(
        effort == Some("persistent") || options.thinking.as_deref() == Some("persistent"),
        "桌面队列沿用对话的模型和思考深度，请在发送参数中选择沿用会话设置"
    );
    Ok(Some((
        options.model.as_deref().context("切换时请明确选择模型")?,
        options
            .thinking
            .as_deref()
            .context("切换时请明确选择思考深度")?,
    )))
}

trait SettingsRpc {
    async fn request(&mut self, method: &'static str, params: Value) -> Result<Value>;
}

impl SettingsRpc for crate::app_server::AppServer {
    async fn request(&mut self, method: &'static str, params: Value) -> Result<Value> {
        self.call(method, params).await
    }
}

pub fn require_empty_queue(page: &Value) -> Result<()> {
    ensure!(
        page["data"].as_array().is_some_and(Vec::is_empty),
        "桌面队列中还有消息，请等投递完成后再切换思考深度"
    );
    Ok(())
}

async fn update_idle_settings(
    owner: &mut impl SettingsRpc,
    chat: &str,
    model: &str,
    effort: &str,
) -> Result<()> {
    // Resuming can immediately consume a pending desktop submission, even
    // before the thread reports active. Check the queue before taking ownership.
    let queue = owner
        .request("thread/queue/list", json!({"threadId":chat,"limit":1}))
        .await?;
    require_empty_queue(&queue)?;
    let resumed = owner
        .request(
            "thread/resume",
            json!({"threadId":chat,"excludeTurns":true}),
        )
        .await?;
    ensure!(
        resumed["thread"]["id"] == chat && resumed["thread"]["status"]["type"] == "idle",
        "对话未处于空闲状态，无法切换思考深度"
    );
    owner
        .request(
            "thread/settings/update",
            json!({"threadId":chat,"model":model,"effort":effort}),
        )
        .await?;
    Ok(())
}

pub fn wake(id: &str) -> Result<()> {
    let uri = format!("codex://threads/wake/{}", Uuid::parse_str(id)?);
    let url: Vec<u16> = uri.encode_utf16().chain(Some(0)).collect();
    // Invoke the registered URI handler with a validated thread ID.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            url.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    ensure!(
        result as isize > 32,
        "Windows 未能唤醒 Codex 桌面（{}）",
        result as isize
    );
    Ok(())
}

impl AppState {
    async fn prepare_native_settings(&self, chat: &str, options: &TurnOptions) -> Result<()> {
        let metadata = self
            .app_server
            .call("thread/read", json!({"threadId":chat}))
            .await?;
        let thread = &metadata["thread"];
        if options.expected_permission.is_none()
            && options.model.is_none()
            && options.thinking.is_none()
        {
            return Ok(());
        }
        let recorded = permissions::applied(thread).await?;
        let Some((model, effort)) = needs_change(thread, &recorded, options)? else {
            return Ok(());
        };
        ensure!(
            supports_effort(&model_catalog(self).await?, model, effort),
            "当前模型不支持所选思考深度，请刷新发送参数"
        );
        let view = self.runtime(chat, None).await?;
        ensure!(
            runtime::can_dispatch(&view),
            "请等当前轮次结束后再切换思考深度"
        );
        let applied = self.apply_idle_settings(chat, model, effort).await?;
        check_permission(&applied, options)
    }

    pub async fn apply_idle_settings(
        &self,
        chat: &str,
        model: &str,
        effort: &str,
    ) -> Result<Value> {
        // A separate, short-lived owner releases the thread before the desktop wakes.
        // Never resume on the long-lived reader, which would keep the writer lock.
        let mut owner = self.app_server.independent().await?;
        update_idle_settings(&mut owner, chat, model, effort).await?;
        owner.release().await?;
        let refreshed = self
            .app_server
            .call("thread/read", json!({"threadId":chat}))
            .await?;
        let saved = &refreshed["thread"];
        let applied = permissions::applied(saved).await?;
        ensure!(
            saved["id"] == chat
                && saved["model"] == model
                && saved["reasoningEffort"] == effort
                && applied["model"].as_str().is_none_or(|value| value == model)
                && applied["thinking"]
                    .as_str()
                    .is_none_or(|value| value == effort),
            "未能确认所选模型和思考深度，请核对会话参数"
        );
        Ok(applied)
    }

    pub async fn native_send(
        &self,
        chat: &str,
        id: &str,
        prompt: &str,
        options: &TurnOptions,
    ) -> Result<Value> {
        Uuid::parse_str(chat).context("对话标识无效")?;
        timeout(
            Duration::from_secs(30),
            self.prepare_native_settings(chat, options),
        )
        .await
        .context("核对会话参数超时")
        .and_then(|result| result)
        .map_err(|err| NotDispatched(format!("消息未发送。{err}")))?;
        let message =
            desktop::prepare_message(prompt, id, &options.attachments, &json!(options.skills));
        let before = self
            .app_server
            .call(
                "thread/items/list",
                json!({"threadId":chat,"limit":1,"sortDirection":"desc"}),
            )
            .await?;
        let mut result = json!({"desktopQueued":true,"afterItem":before["data"][0]["item"]["id"]});
        self.outbox.record_native(id, &result)?;
        let ack = self
            .app_server
            .call(
                "thread/queue/add",
                json!({
                    "threadId":chat, "clientUserMessageId":id, "input":message["input"]
                }),
            )
            .await?;
        ensure!(
            ack["queuedSubmission"]["clientUserMessageId"] == id,
            "桌面队列回执标识不匹配"
        );
        if let Err(error) = wake(chat) {
            result["warning"] = json!(error.to_string());
        }
        Ok(result)
    }

    pub async fn is_native_queued(&self, chat: &str, id: &str) -> Result<bool> {
        Ok(self
            .native_items(chat)
            .await?
            .iter()
            .any(|row| row["clientUserMessageId"] == id))
    }

    pub async fn native_items(&self, chat: &str) -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        let mut cursor = Value::Null;
        loop {
            let page = self
                .app_server
                .call(
                    "thread/queue/list",
                    json!({"threadId":chat,"cursor":cursor,"limit":25}),
                )
                .await?;
            rows.extend(
                page["data"]
                    .as_array()
                    .context("队列缺少数据")?
                    .iter()
                    .cloned(),
            );
            let next = &page["nextCursor"];
            if next.is_null() {
                return Ok(rows);
            }
            ensure!(next != &cursor, "队列分页游标没有前进");
            cursor = next.clone();
        }
    }

    pub async fn delivered(&self, chat: &str, id: &str, after_item: Option<&str>) -> Result<bool> {
        let mut cursor = Value::Null;
        loop {
            let page = self
                .app_server
                .call(
                    "thread/items/list",
                    json!({
                        "threadId":chat,"limit":50,"sortDirection":"desc","cursor":cursor
                    }),
                )
                .await?;
            for entry in page["data"].as_array().context("消息分页缺少数据")? {
                let item = &entry["item"];
                if item["type"] == "userMessage" && item["clientId"] == id {
                    return Ok(true);
                }
                if after_item.is_some() && item["id"].as_str() == after_item {
                    return Ok(false);
                }
            }
            let next = &page["nextCursor"];
            if next.is_null() {
                return Ok(false);
            }
            ensure!(next != &cursor, "消息分页游标没有前进");
            cursor = next.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        queued: bool,
        status: &'static str,
        calls: Vec<(&'static str, Value)>,
    }

    impl SettingsRpc for Fixture {
        async fn request(&mut self, method: &'static str, params: Value) -> Result<Value> {
            self.calls.push((method, params));
            Ok(match method {
                "thread/queue/list" if self.queued => json!({"data":[{"id":"prior"}]}),
                "thread/queue/list" => json!({"data":[]}),
                "thread/resume" => json!({"thread":{"id":"chat","status":{"type":self.status}}}),
                "thread/settings/update" => json!({}),
                _ => panic!("unexpected method"),
            })
        }
    }

    #[tokio::test]
    async fn queue_is_checked_before_resume_and_only_idle_settings_are_changed() {
        for (queued, status, expected) in
            [(true, "idle", 1), (false, "active", 2), (false, "idle", 3)]
        {
            let mut client = Fixture {
                queued,
                status,
                calls: Vec::new(),
            };
            let result = update_idle_settings(&mut client, "chat", "deep", "persistent").await;
            let calls = client.calls;
            assert_eq!(calls[0].0, "thread/queue/list");
            assert_eq!(calls.len(), expected);
            assert_eq!(result.is_ok(), expected == 3);
            if expected >= 2 {
                assert_eq!(calls[1].0, "thread/resume");
            }
            if expected == 3 {
                assert_eq!(
                    calls[2],
                    (
                        "thread/settings/update",
                        json!({"threadId":"chat","model":"deep","effort":"persistent"})
                    )
                );
            }
        }
    }

    #[test]
    fn only_explicit_supported_persistent_transitions_change_queue_settings() {
        let catalog = [json!({"model":"one","supportedReasoningEfforts":[
            {"reasoningEffort":"persistent"},{"reasoningEffort":"high"}]})];
        assert!(supports_effort(&catalog, "one", "persistent"));
        assert!(!supports_effort(&catalog, "two", "persistent"));
        assert!(!supports_effort(&catalog, "one", "other"));
        let thread = json!({"model":"one","reasoningEffort":"high"});
        let saved = json!({"model":"one","thinking":"persistent","mode":"ask"});
        let mut options = TurnOptions::default();
        assert_eq!(needs_change(&thread, &saved, &options).unwrap(), None);
        options.model = Some("one".into());
        options.thinking = Some("persistent".into());
        assert_eq!(
            needs_change(&thread, &Value::Null, &options).unwrap(),
            Some(("one", "persistent"))
        );
        assert_eq!(needs_change(&thread, &saved, &options).unwrap(), None);
        options.thinking = Some("high".into());
        assert_eq!(
            needs_change(&thread, &saved, &options).unwrap(),
            Some(("one", "high"))
        );
        options.expected_permission = Some("full".into());
        assert!(needs_change(&thread, &saved, &options).is_err());
        options.expected_permission = None;
        options.thinking = Some("medium".into());
        assert!(needs_change(&thread, &Value::Null, &options).is_err());
        options.model = None;
        options.thinking = Some("persistent".into());
        assert!(needs_change(&thread, &Value::Null, &options).is_err());
    }
}
