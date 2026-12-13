use crate::{AppState, model};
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
