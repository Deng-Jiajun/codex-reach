use crate::{desktop, model, permissions};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::sync::oneshot;
use uuid::Uuid;

const TAIL: usize = 10;

pub(super) struct Feed {
    pub(super) touched: std::time::Instant,
    state: Value,
    replying: HashMap<Value, oneshot::Sender<()>>,
    epoch: Uuid,
    revision: u64,
}

impl Feed {
    pub(super) fn resume_params(id: &str) -> Value {
        json!({"threadId":id, "initialTurnsPage":{"limit":TAIL, "itemsView":"full"}})
    }

    pub(super) fn new(id: &str, data: &Value) -> Result<Self> {
        let thread = &data["thread"];
        ensure!(
            thread["id"] == id && thread["turns"].is_array(),
            "共享服务返回的对话不匹配"
        );
        Ok(Self {
            touched: std::time::Instant::now(),
            epoch: Uuid::new_v4(),
            revision: 0,
            replying: HashMap::new(),
            state: json!({
                "turns":thread["turns"],"title":thread["name"],
                "threadRuntimeStatus":thread["status"],"requests":[],
                "latestModel":data["model"],"latestReasoningEffort":data["reasoningEffort"],
                "latestThreadSettings":{
                    "approvalPolicy":data["approvalPolicy"],"approvalsReviewer":data["approvalsReviewer"],
                    "activePermissionProfile":data["activePermissionProfile"],"sandboxPolicy":data["sandbox"]
                }
            }),
        })
    }

    pub(super) fn cursor(&self) -> String {
        format!("{}:{}", self.epoch, self.revision)
    }

    pub(super) fn matches_settings(&self, requested: &Value) -> bool {
        if requested.get("permissions").is_some() {
            let mode = permissions::current(requested);
            mode != "custom" && permissions::current(&self.state["latestThreadSettings"]) == mode
        } else {
            self.state["latestModel"] == requested["model"]
                && self.state["latestReasoningEffort"] == requested["effort"]
        }
    }

    fn public_id(&self, raw: &Value) -> String {
        // App Server request numbers are local to the server. A response from
        // an earlier connection must never answer a new request with the same number.
        format!("{}:{raw}", self.epoch)
    }

    pub(super) fn view(&self) -> Value {
        let mut view = model::stream_view(&self.state);
        view["available"] = json!(true);
        view["control"] = json!(true);
        view["revision"] = json!(self.cursor());
        // The public protocol has no equivalent of edit-last-user-turn.
        view["editableTurn"] = Value::Null;
        if let Some(requests) = view["requests"].as_array_mut() {
            for r in requests {
                r["id"] = json!(self.public_id(&r["id"]));
            }
        }
        view
    }

    pub(super) fn response(
        &mut self,
        thread: &str,
        public_id: &Value,
        answer: &Value,
    ) -> Result<(Value, oneshot::Receiver<()>)> {
        let id = self.state["requests"]
            .as_array()
            .and_then(|requests| {
                requests
                    .iter()
                    .find(|r| public_id == &self.public_id(&r["id"]))
            })
            .map(|r| &r["id"])
            .context("确认请求已结束或不存在，请刷新当前对话")?;
        ensure!(!self.replying.contains_key(id), "正在提交该请求的答复");
        let (_, params) = desktop::response_request(&self.state, thread, id, answer)?;
        let result = if let Some(decision) = params.get("decision") {
            json!({"decision":decision})
        } else {
            params["response"].clone()
        };
        let (tx, rx) = oneshot::channel();
        self.replying.insert(id.clone(), tx);
        Ok((json!({"id":id,"result":result}), rx))
    }

    /// Apply events in wire order. The resume reply already includes the
    /// in-progress turn, including any text streamed before we subscribed.
    pub(super) fn apply(&mut self, event: &Value) -> bool {
        let p = &event["params"];
        let s = &mut self.state;
        let method = event["method"].as_str().unwrap_or_default();
        match method {
            "thread/status/changed" => s["threadRuntimeStatus"] = p["status"].clone(),
            "thread/name/updated" => s["title"] = p["threadName"].clone(),
            "thread/settings/updated" => {
                let settings = &p["threadSettings"];
                s["latestThreadSettings"] = settings.clone();
                s["latestModel"] = settings["model"].clone();
                s["latestReasoningEffort"] = settings["effort"].clone();
            }
            "serverRequest/resolved" => {
                if let Some(reply) = self.replying.remove(&p["requestId"]) {
                    let _ = reply.send(());
                }
                s["requests"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|r| r["id"] != p["requestId"]);
            }
            _ if event.get("id").is_some() => {
                let rows = s["requests"].as_array_mut().unwrap();
                if rows.iter().any(|r| r["id"] == event["id"]) {
                    return false;
                }
                rows.push(event.clone());
            }
            "turn/started" | "turn/completed" => {
                let turn = &p["turn"];
                let turns = s["turns"].as_array_mut().unwrap();
                if let Some(current) = turns.iter_mut().find(|row| row["id"] == turn["id"]) {
                    // Completion notifications can omit the item list.
                    current["status"] = turn["status"].clone();
                    current["error"] = turn["error"].clone();
                } else {
                    turns.push(turn.clone());
                    if turns.len() > TAIL {
                        turns.remove(0);
                    }
                }
                if method == "turn/completed" {
                    s["requests"].as_array_mut().unwrap().retain(|r| {
                        if r["params"]["turnId"] != turn["id"] {
                            return true;
                        }
                        self.replying.remove(&r["id"]);
                        false
                    });
                }
            }
            "item/started"
            | "item/completed"
            | "item/agentMessage/delta"
            | "item/commandExecution/outputDelta"
            | "item/reasoning/summaryTextDelta" => {
                let Some(items) = s["turns"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|r| r["id"] == p["turnId"])
                    .and_then(|r| r["items"].as_array_mut())
                else {
                    return false;
                };
                if let Some(item) = p.get("item") {
                    if let Some(old) = items.iter_mut().find(|i| i["id"] == item["id"]) {
                        *old = item.clone();
                    } else {
                        items.push(item.clone());
                    }
                } else {
                    let Some(item) = items.iter_mut().find(|i| i["id"] == p["itemId"]) else {
                        return false;
                    };
                    let target = match method {
                        "item/agentMessage/delta" => &mut item["text"],
                        "item/commandExecution/outputDelta" => &mut item["aggregatedOutput"],
                        _ => {
                            let Some(summary) = item["summary"].as_array_mut() else {
                                return false;
                            };
                            let Some(index) = p["summaryIndex"].as_u64() else {
                                return false;
                            };
                            if index as usize == summary.len() {
                                summary.push(json!(""));
                            }
                            let Some(value) = summary.get_mut(index as usize) else {
                                return false;
                            };
                            value
                        }
                    };
                    if target.is_null() {
                        *target = json!("");
                    }
                    if let (Value::String(out), Some(delta)) = (target, p["delta"].as_str()) {
                        out.push_str(delta);
                    }
                }
            }
            _ => return false,
        }
        self.revision += 1;
        true
    }
}
