//! A second client of the App Server already used by the desktop.
//! Never open a second owner of a saved thread to obtain control.
mod endpoint;
mod feed;
mod socket;
#[cfg(test)]
mod tests;

pub use endpoint::Endpoint;

use crate::{desktop, files, model::TurnOptions};
use anyhow::{Context, Result, anyhow, ensure};
use feed::Feed;
use serde_json::{Value, json};
use socket::Socket;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch};
use tokio::time::{timeout, timeout_at};
use uuid::Uuid;

struct Pending {
    subscribe: Option<String>,
    reply: oneshot::Sender<Result<Value>>,
}

struct State {
    connected: bool,
    pending: HashMap<String, Pending>,
    feeds: HashMap<String, Feed>,
}

impl State {
    fn receive(&mut self, frame: Value) -> bool {
        let Some(method) = frame["method"].as_str() else {
            let Some(pending) = frame["id"].as_str().and_then(|id| self.pending.remove(id)) else {
                return false;
            };
            let result = if let Some(error) = frame.get("error") {
                Err(anyhow!(
                    "{}",
                    error["message"].as_str().unwrap_or("共享服务拒绝了请求")
                ))
            } else if let Some(thread) = pending.subscribe {
                // Install the initial snapshot before consuming the next frame:
                // the server immediately replays outstanding approvals.
                Feed::new(&thread, &frame["result"]).map(|feed| {
                    self.feeds.insert(thread, feed);
                    Value::Null
                })
            } else {
                frame.get("result").cloned().context("共享服务未返回结果")
            };
            let _ = pending.reply.send(result);
            return false;
        };
        let Some(id) = frame["params"]["threadId"].as_str() else {
            return false;
        };
        if matches!(
            method,
            "thread/closed" | "thread/archived" | "thread/deleted"
        ) {
            return self.feeds.remove(id).is_some();
        }
        self.feeds
            .get_mut(id)
            .is_some_and(|feed| feed.apply(&frame))
    }
}

pub struct Shared {
    endpoint: Endpoint,
    outgoing: mpsc::Sender<Vec<u8>>,
    state: Arc<Mutex<State>>,
    changed: watch::Sender<()>,
    follow_gate: tokio::sync::Mutex<()>,
}

impl Shared {
    pub async fn connect(endpoint: Endpoint, tools: &desktop::AppTools) -> Result<Arc<Self>> {
        endpoint.check_desktop(tools).await?;
        let port = endpoint.port;
        let socket = Arc::new(tokio::task::spawn_blocking(move || Socket::connect(port)).await??);
        let (outgoing, rx) = mpsc::channel::<Vec<u8>>();
        let (changed, _) = watch::channel(());
        let state = Arc::new(Mutex::new(State {
            connected: true,
            pending: HashMap::new(),
            feeds: HashMap::new(),
        }));
        let client = Arc::new(Self {
            endpoint,
            outgoing,
            state: state.clone(),
            changed: changed.clone(),
            follow_gate: tokio::sync::Mutex::new(()),
        });
        let writer = socket.clone();
        std::thread::spawn(move || {
            while let Ok(bytes) = rx.recv() {
                if writer.send(&bytes).is_err() {
                    break;
                }
            }
            writer.shutdown();
        });
        std::thread::spawn(move || {
            let mut buf = vec![0; 64 * 1024];
            while let Ok(frame) = socket.receive(&mut buf) {
                if state.lock().unwrap().receive(frame) {
                    changed.send_replace(());
                }
            }
            let mut state = state.lock().unwrap();
            state.connected = false;
            state.pending.clear();
            state.feeds.clear();
            changed.send_replace(());
        });
        client
            .request(
                "initialize",
                json!({
                    "clientInfo":{"name":"codex_reach","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }),
            )
            .await?;
        client.send(json!({"method":"initialized"}))?;
        let weak = Arc::downgrade(&client);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let Some(client) = weak.upgrade() else { break };
                if !client.state.lock().unwrap().connected {
                    break;
                }
                let _gate = client.follow_gate.lock().await;
                let expired: Vec<_> = client
                    .state
                    .lock()
                    .unwrap()
                    .feeds
                    .iter()
                    .filter(|(_, f)| f.touched.elapsed() > Duration::from_secs(60))
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in expired {
                    client.forget(&id).await;
                }
            }
        });
        Ok(client)
    }

    pub fn connected(&self) -> bool {
        let online = self.state.lock().unwrap().connected;
        online && self.endpoint.attached().unwrap_or(false)
    }

    fn send(&self, frame: Value) -> Result<()> {
        self.outgoing
            .send(serde_json::to_vec(&frame)?)
            .map_err(|_| anyhow!("共享服务已断开"))
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = Uuid::new_v4().to_string();
        let subscribe = if method == "thread/resume" {
            params["threadId"].as_str().map(str::to_owned)
        } else {
            None
        };
        let (reply, rx) = oneshot::channel();
        {
            let mut s = self.state.lock().unwrap();
            ensure!(s.connected, "共享服务已断开");
            self.send(json!({"id":id,"method":method,"params":params}))?;
            s.pending.insert(id.clone(), Pending { subscribe, reply });
        }
        let result = timeout(Duration::from_secs(20), rx).await;
        self.state.lock().unwrap().pending.remove(&id);
        result
            .context("共享服务响应超时")?
            .context("共享服务已断开")?
    }

    async fn loaded(&self, id: &str) -> Result<bool> {
        let mut cursor = Value::Null;
        loop {
            let r = self
                .request("thread/loaded/list", json!({"limit":100,"cursor":cursor}))
                .await?;
            if r["data"]
                .as_array()
                .is_some_and(|list| list.iter().any(|v| v == id))
            {
                return Ok(true);
            }
            cursor = r["nextCursor"].clone();
            if cursor.is_null() {
                return Ok(false);
            }
        }
    }

    // Only an explicit foreground visit can subscribe. Monitoring, notifications
    // and queue polling must not resume threads or take pending submissions.
    pub async fn follow(&self, id: &str) -> Result<()> {
        let _gate = self.follow_gate.lock().await;
        if let Some(feed) = self.state.lock().unwrap().feeds.get_mut(id) {
            feed.touched = Instant::now();
            return Ok(());
        }
        if !self.loaded(id).await? {
            return Ok(());
        }
        let metadata = self
            .request("thread/read", json!({"threadId":id,"includeTurns":false}))
            .await?;
        let t = &metadata["thread"];
        ensure!(t["id"] == id, "桌面对话不匹配");
        if t["status"]["type"] != "active" {
            // A just-created chat has no rollout yet. Resuming an idle chat
            // with desktop drafts can start the queued work before the user asks.
            if t["status"]["type"] != "idle" || t["preview"].as_str().is_none_or(str::is_empty) {
                return Ok(());
            }
            let q = self
                .request("thread/queue/list", json!({"threadId":id,"limit":1}))
                .await?;
            if !q["data"].as_array().is_some_and(Vec::is_empty) {
                return Ok(());
            }
        }
        self.request("thread/resume", Feed::resume_params(id))
            .await?;
        Ok(())
    }

    pub async fn forget(&self, id: &str) {
        if self.state.lock().unwrap().feeds.remove(id).is_some() {
            self.changed.send_replace(());
            let _ = self
                .request("thread/unsubscribe", json!({"threadId":id}))
                .await;
        }
    }

    pub async fn live(&self, id: &str, after: Option<&str>) -> Result<Value> {
        let mut updates = self.changed.subscribe();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let mut expired = false;
        loop {
            {
                let s = self.state.lock().unwrap();
                ensure!(s.connected, "共享服务已断开");
                let Some(feed) = s.feeds.get(id) else {
                    return Ok(json!({"available":false}));
                };
                if expired || after.is_none_or(|v| v != feed.cursor()) {
                    return Ok(feed.view());
                }
            }
            expired = timeout_at(deadline, updates.changed()).await.is_err();
        }
    }

    pub async fn interrupt(&self, id: &str, turn: &str) -> Result<Value> {
        let view = self.live(id, None).await?;
        if view["status"] != "active" || view["activeTurnId"] != turn {
            return Err(crate::NotDispatched("当前轮次已变化，请刷新后再停止".into()).into());
        }
        self.request("turn/interrupt", json!({"threadId":id,"turnId":turn}))
            .await?;
        Ok(json!({"ok":true,"interruptedTurnId":turn}))
    }

    pub async fn steer(
        &self,
        id: &str,
        turn: &str,
        prompt: &str,
        request_id: &str,
        options: &TurnOptions,
    ) -> Result<Value> {
        let view = self.live(id, None).await?;
        if view["status"] != "active" || view["activeTurnId"] != turn {
            return Err(crate::NotDispatched("当前轮次已变化，请核对后发送".into()).into());
        }
        if options.expected_permission.is_some() || view["waitingForUser"] == true {
            return Err(
                crate::NotDispatched("首条消息或等待确认期间的消息不能立即追加".into()).into(),
            );
        }
        let paths: Vec<_> = options.attachments.iter().map(|v| v.path.clone()).collect();
        let files = files::resolve(&paths)?;
        let msg = desktop::prepare_message(prompt, request_id, &files, &json!(options.skills));
        let r = self
            .request(
                "turn/steer",
                json!({"threadId":id,"expectedTurnId":turn,
            "input":msg["input"],"clientUserMessageId":request_id}),
            )
            .await?;
        ensure!(
            r["turnId"] == turn,
            "桌面未确认消息追加到原轮次，请核对聊天记录，避免重复发送"
        );
        Ok(r)
    }

    pub async fn respond(&self, id: &str, approval: &Value, response: &Value) -> Result<Value> {
        let resolved = {
            let mut s = self.state.lock().unwrap();
            let (frame, resolved) = s
                .feeds
                .get_mut(id)
                .context("对话订阅已结束")
                .and_then(|feed| feed.response(id, approval, response))
                .map_err(|err| crate::NotDispatched(err.to_string()))?;
            self.send(frame)?;
            resolved
        };
        // A JSON-RPC reply has no reply of its own. Wait for the server to
        // resolve the same request before acknowledging it on the phone.
        timeout(Duration::from_secs(20), resolved)
            .await
            .context("桌面尚未确认答复，请核对当前对话")?
            .context("未收到请求处理回执，请核对当前对话")?;
        Ok(json!({"ok":true}))
    }

    pub async fn update(&self, id: &str, mut settings: Value) -> Result<Value> {
        let mut updates = self.changed.subscribe();
        ensure!(
            self.live(id, None).await?["available"] == true,
            "请先打开已在桌面加载的对话"
        );
        settings["threadId"] = json!(id);
        // The empty RPC acknowledgement can precede thread/settings/updated.
        // A caller may read this view immediately after a successful save.
        let result = self
            .request("thread/settings/update", settings.clone())
            .await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            {
                let s = self.state.lock().unwrap();
                let feed = s.feeds.get(id).context("对话订阅已结束，请核对设置")?;
                if feed.matches_settings(&settings) {
                    return Ok(result);
                }
            }
            timeout_at(deadline, updates.changed())
                .await
                .context("尚未确认设置变更，请核对当前对话")??;
        }
    }
}
