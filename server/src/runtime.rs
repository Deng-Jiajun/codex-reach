use crate::{AppState, NotDispatched, desktop, model};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

impl AppState {
    pub async fn runtime(&self, id: &str, after: Option<&str>) -> Result<Value> {
        if let Ok(client) = self.ipc().await {
            let mut view = client.live(id, after).await?;
            if view["available"] == true {
                view["control"] = json!(true);
                return Ok(view);
            }
        }
        self.desktop_runtime(id).await
    }

    async fn desktop_runtime(&self, id: &str) -> Result<Value> {
        // Only the desktop host knows if its turn is running. A separate history
        // reader can report the same turn as interrupted while it is in progress.
        let page = self
            .tools
            .call(
                "read_thread",
                json!({
                    "threadId":id,"hostId":"local","includeTurns":true,"turnLimit":1,
                    "itemLimit":1,"includeOutputs":false,"maxOutputCharsPerItem":0
                }),
            )
            .await?;
        desktop_status(&page, id)
    }

    pub async fn relay_follow_up(
        &self,
        chat: &str,
        turn: &str,
        prompt: &str,
        request_id: &str,
        options: &model::TurnOptions,
    ) -> Result<Value> {
        let arguments = relay_arguments(chat, prompt, request_id, options)
            .map_err(|error| NotDispatched(error.to_string()))?;
        // App Tools targets a thread, not a specific turn. Recheck under the send
        // lock immediately before sending, then verify which turn actually accepted it.
        let view = self
            .desktop_runtime(chat)
            .await
            .map_err(|error| NotDispatched(error.to_string()))?;
        check_relay_target(&view, turn)?;
        let reply = self.tools.call("send_message_to_thread", arguments).await?;
        relay_receipt(reply, chat, turn)
    }
}

fn relay_arguments(
    chat: &str,
    prompt: &str,
    request_id: &str,
    options: &model::TurnOptions,
) -> Result<Value> {
    ensure!(
        options.expected_permission.is_none(),
        "首条消息无法作为追问发送，请核对首轮权限"
    );
    // File paths and conversation snapshots already use the text part. Images
    // and skills have additional native parts that a prompt cannot carry.
    let message = desktop::prepare_message(
        prompt,
        request_id,
        &options.attachments,
        &json!(options.skills),
    );
    let input = &message["input"];
    ensure!(
        input.as_array().is_some_and(|parts| parts.len() == 1) && input[0]["type"] == "text",
        "当前桌面无法立即追加图片或 Skill，请选择排队到下一轮"
    );
    Ok(json!({"threadId":chat, "hostId":"local", "prompt":input[0]["text"]}))
}

fn check_relay_target(view: &Value, turn: &str) -> Result<()> {
    if turn.is_empty() || view["status"] != "active" || view["activeTurnId"] != turn {
        return Err(NotDispatched("当前轮次已变化，请核对后发送".into()).into());
    }
    if view["waiting"] == true {
        return Err(NotDispatched("请先在电脑端处理待办请求，或选择排队到下一轮".into()).into());
    }
    Ok(())
}

fn relay_receipt(reply: Value, chat: &str, turn: &str) -> Result<Value> {
    ensure!(
        reply["threadId"] == chat && reply["turnId"] == turn,
        "桌面未确认消息追加到原轮次，请核对聊天记录，避免重复发送"
    );
    Ok(json!({"threadId":chat,"turnId":turn}))
}

fn desktop_status(page: &Value, id: &str) -> Result<Value> {
    let thread = &page["thread"];
    ensure!(thread["id"] == id, "桌面会话标识不匹配");
    let status = model::status(&thread["status"]);
    let active = status == "active";
    let last = &page["turns"][0];
    let flags = thread["status"]["activeFlags"].as_array();
    let has = |name: &str| active && flags.is_some_and(|list| list.iter().any(|v| v == name));
    let approval = has("waitingOnApproval");
    let question = has("waitingOnUserInput");
    Ok(json!({
        "available":true, "control":false, "status":status,
        "activeTurnId":if active && last["status"] == "inProgress" {last["id"].as_str()} else {None},
        "model":thread["model"],"thinking":thread["reasoningEffort"],
        "waiting":approval || question,"waitingForUser":approval || question,
        "waitingOnApproval":approval,"waitingOnUserInput":question
    }))
}

pub fn can_dispatch(view: &Value) -> bool {
    view["available"] == true
        && view["waiting"] != true
        && matches!(view["status"].as_str(), Some("idle" | "notLoaded"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_requires_a_current_running_turn_and_never_resolves_approvals() {
        let mut page = json!({"thread":{"id":"chat","status":{"type":"active","activeFlags":[]}},
            "turns":[{"id":"turn","status":"inProgress"}]});
        let view = desktop_status(&page, "chat").unwrap();
        assert_eq!(view["control"], false);
        assert!(!can_dispatch(&view));
        check_relay_target(&view, "turn").unwrap();
        for wrong in ["", "prior"] {
            assert!(
                check_relay_target(&view, wrong)
                    .unwrap_err()
                    .is::<NotDispatched>()
            );
        }
        for flag in ["waitingOnApproval", "waitingOnUserInput"] {
            page["thread"]["status"]["activeFlags"] = json!([flag]);
            let waiting = desktop_status(&page, "chat").unwrap();
            assert!(
                check_relay_target(&waiting, "turn")
                    .unwrap_err()
                    .is::<NotDispatched>()
            );
        }
        page["thread"]["status"]["activeFlags"] = json!([]);
        page["turns"][0]["status"] = json!("completed");
        assert!(check_relay_target(&desktop_status(&page, "chat").unwrap(), "turn").is_err());
        page["thread"]["status"]["type"] = json!("idle");
        assert!(check_relay_target(&desktop_status(&page, "chat").unwrap(), "turn").is_err());
    }

    #[test]
    fn relay_keeps_current_settings_and_preserves_the_complete_text_input() {
        let mut options: model::TurnOptions = serde_json::from_value(json!({
            "steerTurnId":"t","model":"different","thinking":"persistent"
        }))
        .unwrap();
        let args = relay_arguments("chat", "keep <x> & y", "id", &options).unwrap();
        assert_eq!(
            args,
            json!({"threadId":"chat","hostId":"local","prompt":"keep <x> & y"})
        );
        options.attachments.push(crate::files::FileAttachment {
            name: "note.txt".into(),
            path: "D:/example/note.txt".into(),
            directory: false,
            image: false,
        });
        let args = relay_arguments("chat", "read it", "id", &options).unwrap();
        let item = json!({"type":"functionCallOutput","namespace":"codex_app","name":"send_message_to_thread",
            "output":format!("<input>{}</input>",args["prompt"].as_str().unwrap())});
        let visible = model::message(&item).unwrap();
        assert_eq!(visible.text, "read it");
        assert_eq!(
            visible.attachments[0].path.as_deref(),
            Some("D:/example/note.txt")
        );
        options.attachments[0].image = true;
        assert!(relay_arguments("chat", "image", "id", &options).is_err());
        options.attachments.clear();
        options.skills.push(model::SkillSelection {
            name: "review".into(),
            path: "SKILL.md".into(),
        });
        assert!(relay_arguments("chat", "skill", "id", &options).is_err());
        options.skills.clear();
        options.expected_permission = Some("ask".into());
        assert!(relay_arguments("chat", "first", "id", &options).is_err());
    }

    #[test]
    fn relay_only_confirms_the_requested_thread_and_turn() {
        let outbox = crate::Outbox::open(std::path::Path::new(":memory:")).unwrap();
        for (id, reply, status) in [
            (
                "same",
                json!({"threadId":"chat","turnId":"active"}),
                "accepted",
            ),
            (
                "race",
                json!({"threadId":"chat","turnId":"later"}),
                "unknown",
            ),
            (
                "other",
                json!({"threadId":"other","turnId":"active"}),
                "unknown",
            ),
            ("missing", json!({"threadId":"chat"}), "unknown"),
        ] {
            let options = json!({"steerTurnId":"active"});
            outbox
                .reserve(id, "send", "chat", "more", &options)
                .unwrap();
            outbox
                .finish(id, relay_receipt(reply, "chat", "active"))
                .unwrap();
            let (receipt, fresh) = outbox
                .reserve(id, "send", "chat", "more", &options)
                .unwrap();
            assert!(!fresh);
            assert_eq!(receipt.status, status);
            if status == "accepted" {
                assert_eq!(receipt.result.unwrap()["turnId"], "active");
            } else {
                assert!(receipt.error.unwrap().contains("核对聊天记录"));
            }
        }
    }

    #[test]
    fn active_metadata_never_grants_control_or_dispatch() {
        let page = json!({"thread":{"id":"chat","status":{"type":"active","activeFlags":["waitingOnUserInput"]},
            "model":"example","reasoningEffort":"persistent"},"turns":[{"id":"turn","status":"inProgress"}]});
        let view = desktop_status(&page, "chat").unwrap();
        assert_eq!(view["activeTurnId"], "turn");
        assert_eq!(view["waitingForUser"], true);
        assert_eq!(view["waitingOnUserInput"], true);
        assert_eq!(view["waitingOnApproval"], false);
        assert_eq!(view["control"], false);
        assert_eq!(view["thinking"], "persistent");
        assert!(!can_dispatch(&view));
        assert!(desktop_status(&page, "other").is_err());
    }

    #[test]
    fn stale_or_missing_turn_is_never_a_control_target() {
        for status in ["active", "idle", "notLoaded", "systemError", "unknown"] {
            let page = json!({"thread":{"id":"chat","status":{"type":status}},
                "turns":[{"id":"prior","status":"completed"}]});
            let view = desktop_status(&page, "chat").unwrap();
            assert!(view["activeTurnId"].is_null());
            assert_eq!(can_dispatch(&view), matches!(status, "idle" | "notLoaded"));
        }
        assert!(!can_dispatch(&json!({"available":false})));
        assert!(!can_dispatch(
            &json!({"available":true,"status":"idle","waiting":true})
        ));
    }
}
