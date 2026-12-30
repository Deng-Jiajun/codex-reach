use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    path::Path as FilePath,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{ApiError, AppState, model::TurnOptions};

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub request_id: String,
    pub chat_id: String,
    pub prompt: String,
    pub options: TurnOptions,
    pub status: String,
    pub error: Option<String>,
    pub version: i64,
}

pub struct Queue(Mutex<Connection>);

impl Queue {
    pub fn open(path: &FilePath) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS queue (
                sequence INTEGER PRIMARY KEY AUTOINCREMENT, request_id TEXT UNIQUE NOT NULL,
                chat_id TEXT NOT NULL, prompt TEXT NOT NULL, options TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'queued', error TEXT, version INTEGER NOT NULL DEFAULT 0
            );
            UPDATE queue SET status='unknown',error='服务在取得投递结果前退出，请查询原操作结果' WHERE status='sending';")?;
        Ok(Self(Mutex::new(db)))
    }

    fn row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
        let options: String = row.get(3)?;
        Ok(Item {
            request_id: row.get(0)?,
            chat_id: row.get(1)?,
            prompt: row.get(2)?,
            options: serde_json::from_str(&options).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
            status: row.get(4)?,
            error: row.get(5)?,
            version: row.get(6)?,
        })
    }

    pub fn list(&self, chat: Option<&str>) -> Result<Vec<Item>> {
        let db = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("队列数据库锁不可用"))?;
        let mut statement = db.prepare("SELECT request_id,chat_id,prompt,options,status,error,version FROM queue WHERE (?1 IS NULL OR chat_id=?1) ORDER BY sequence")?;
        Ok(statement
            .query_map([chat], Self::row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn has_pending(&self, chat: &str) -> Result<bool> {
        let db = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("队列数据库锁不可用"))?;
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM queue WHERE chat_id=?1 AND status IN ('queued','sending','desktopQueued'))",
            [chat],
            |row| row.get(0),
        )?)
    }

    pub fn add(&self, chat: &str, input: &crate::SendRequest) -> Result<()> {
        ensure!(
            input.options.steer_turn_id.is_none(),
            "排队消息不能指定追加轮次"
        );
        let db = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("队列数据库锁不可用"))?;
        let options = serde_json::to_string(&input.options)?;
        let existing = db
            .query_row(
                "SELECT chat_id,prompt,options FROM queue WHERE request_id=?1",
                [&input.request_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        if let Some(existing) = existing {
            ensure!(
                existing == (chat.to_owned(), input.prompt.clone(), options),
                "同一队列操作标识对应了不同内容"
            );
            return Ok(());
        }
        db.execute(
            "INSERT INTO queue(request_id,chat_id,prompt,options) VALUES(?1,?2,?3,?4)",
            params![input.request_id, chat, input.prompt, options],
        )?;
        Ok(())
    }

    pub fn claim(&self, item: &Item) -> Result<bool> {
        let db = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("队列数据库锁不可用"))?;
        Ok(db.execute("UPDATE queue SET status='sending',error=NULL WHERE request_id=?1 AND status='queued' AND version=?2", params![item.request_id,item.version])? == 1)
    }

    pub fn can_dispatch(&self, id: &str) -> Result<bool> {
        let db = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("队列数据库锁不可用"))?;
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM queue WHERE request_id=?1 AND status='sending')",
            [id],
            |row| row.get(0),
        )?)
    }

    pub fn cancel_deleted(&self, ids: &[String]) -> Result<()> {
        let mut db = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("队列数据库锁不可用"))?;
        let transaction = db.transaction()?;
        for id in ids {
            transaction.execute("UPDATE queue SET status='cancelled',error='对话已删除',version=version+1 WHERE chat_id=?1 AND status NOT IN ('accepted','cancelled')", [id])?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn finish(&self, id: &str, status: &str, error: Option<&str>) -> Result<()> {
        let db = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("队列数据库锁不可用"))?;
        db.execute("UPDATE queue SET status=?2,error=?3,version=version+1 WHERE request_id=?1 AND status IN ('sending','unknown','desktopQueued')", params![id,status,error])?;
        Ok(())
    }

    pub fn edit(&self, chat: &str, id: &str, input: &Change) -> Result<()> {
        let db = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("队列数据库锁不可用"))?;
        let changed = match input.action.as_str() {
            "cancel" => db.execute("UPDATE queue SET status='cancelled',version=version+1 WHERE chat_id=?1 AND request_id=?2 AND status IN ('queued','failed') AND version=?3", params![chat,id,input.version])?,
            "edit" => {
                let prompt = input.prompt.as_ref().context("编辑队列缺少正文")?;
                let options = input.options.as_ref().context("编辑队列缺少完整参数")?;
                ensure!(options.steer_turn_id.is_none(), "排队消息不能指定追加轮次");
                crate::validate_message(prompt, options)?;
                db.execute("UPDATE queue SET prompt=?4,options=?5,status='queued',error=NULL,version=version+1 WHERE chat_id=?1 AND request_id=?2 AND status IN ('queued','failed') AND version=?3", params![chat,id,input.version,prompt,serde_json::to_string(options)?])?
            }
            "confirmAccepted" => db.execute("UPDATE queue SET status='accepted',error=NULL,version=version+1 WHERE chat_id=?1 AND request_id=?2 AND status='unknown' AND version=?3", params![chat,id,input.version])?,
            _ => anyhow::bail!("队列操作无效"),
        };
        ensure!(changed == 1, "队列项已变化或已开始投递，请刷新后重试");
        Ok(())
    }
}

#[derive(Deserialize)]
pub struct Change {
    action: String,
    version: i64,
    prompt: Option<String>,
    options: Option<TurnOptions>,
}

#[derive(Deserialize)]
pub struct QueueQuery {
    #[serde(default)]
    desktop: bool,
}

pub async fn list(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<QueueQuery>,
) -> Result<Json<Value>, ApiError> {
    let local = state.queue.list(Some(&id))?;
    let mut items: Vec<Value> = local.iter().map(|item| json!(item)).collect();
    if !query.desktop {
        return Ok(Json(json!({"items":items})));
    }
    match desktop_queue(&state, &id, &local).await {
        Ok(rows) => items.extend(rows),
        Err(_) => {
            return Ok(Json(
                json!({"items":items,"desktopError":"暂时无法读取桌面队列，以下仅显示 Reach 消息"}),
            ));
        }
    }
    Ok(Json(json!({"items":items})))
}

async fn desktop_queue(state: &AppState, id: &str, local: &[Item]) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    for row in state.native_items(id).await? {
        let client_id = row["clientUserMessageId"]
            .as_str()
            .context("桌面消息缺少标识")?;
        // Reach tracks its own submissions by client message ID until the history confirms delivery.
        if local.iter().any(|item| item.request_id == client_id)
            || state.outbox.get(client_id)?.is_some()
        {
            continue;
        }
        items.push(native_item(id, &row)?);
    }
    Ok(items)
}

fn native_item(chat: &str, row: &Value) -> Result<Value> {
    let id = row["id"].as_str().context("缺少桌面队列项标识")?;
    let input = row["input"].as_array().context("桌面队列内容无效")?;
    let prompt = input
        .iter()
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    // Editing a text-only draft must never drop a file or invalidate a mention's offsets.
    let editable = input.len() == 1
        && input[0]["type"] == "text"
        && input[0]["text"].is_string()
        && ["text_elements", "textElements"].iter().all(|key| {
            input[0][*key].is_null() || input[0][*key].as_array().is_some_and(Vec::is_empty)
        })
        && !prompt.contains("<response-annotations>");
    let revision = format!("{:x}", Sha256::digest(serde_json::to_vec(row)?));
    Ok(
        json!({"requestId":row["clientUserMessageId"],"chatId":chat,"prompt":prompt,"options":{},
        "status":"native","version":0,"native":{"id":id,"revision":revision,"editable":editable}}),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeChange {
    action: String,
    submission_id: String,
    revision: String,
    prompt: Option<String>,
}

pub async fn change_native(
    State(state): State<Arc<AppState>>,
    Path(chat): Path<String>,
    Json(change): Json<NativeChange>,
) -> Result<Json<Value>, ApiError> {
    let _guard = state.send_gate(&chat).await.lock_owned().await;
    let conflict = || {
        ApiError(
            axum::http::StatusCode::CONFLICT,
            "桌面队列项已变化，请刷新后重试".into(),
        )
    };
    let row = state
        .native_items(&chat)
        .await?
        .into_iter()
        .find(|row| row["id"] == change.submission_id)
        .ok_or_else(conflict)?;
    let item = native_item(&chat, &row)?;
    let client_id = row["clientUserMessageId"]
        .as_str()
        .context("桌面消息缺少标识")?;
    if item["native"]["revision"] != change.revision
        || state.outbox.get(client_id)?.is_some()
        || state
            .queue
            .list(Some(&chat))?
            .iter()
            .any(|local| local.request_id == client_id)
    {
        return Err(conflict());
    }
    let mut params = json!({"threadId":chat,"queuedSubmissionId":change.submission_id});
    match change.action.as_str() {
        "cancel" => {
            state.app_server.call("thread/queue/delete", params).await?;
        }
        "edit"
            if item["native"]["editable"] == true
                && change
                    .prompt
                    .as_deref()
                    .is_some_and(|v| !v.trim().is_empty()) =>
        {
            params["input"] = row["input"].clone();
            params["input"][0]["text"] = json!(change.prompt);
            let ack = state.app_server.call("thread/queue/update", params).await?;
            if ack["queuedSubmission"]["id"] != change.submission_id {
                return Err(conflict());
            }
        }
        _ => {
            return Err(ApiError(
                axum::http::StatusCode::BAD_REQUEST,
                "只能编辑桌面队列中的纯文本消息".into(),
            ));
        }
    }
    Ok(Json(json!({"ok":true})))
}

pub async fn add(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<crate::SendRequest>,
) -> Result<Json<Value>, ApiError> {
    uuid::Uuid::parse_str(&input.request_id).context("队列操作标识无效")?;
    crate::validate_message(&input.prompt, &input.options)?;
    state.queue.add(&id, &input)?;
    Ok(Json(json!({"requestId":input.request_id,"queued":true})))
}

pub async fn change(
    State(state): State<Arc<AppState>>,
    Path((chat, id)): Path<(String, String)>,
    Json(input): Json<Change>,
) -> Result<Json<Value>, ApiError> {
    if input.action == "check" || input.action == "wake" {
        let item = state
            .queue
            .list(Some(&chat))?
            .into_iter()
            .find(|item| item.request_id == id)
            .context("队列项已不存在")?;
        if input.action == "wake" && item.status == "desktopQueued" {
            if state.is_native_queued(&chat, &id).await? {
                crate::native_queue::wake(&chat)?;
            } else if state.delivered(&chat, &id, None).await? {
                state.queue.finish(&id, "accepted", None)?;
            } else {
                state
                    .queue
                    .finish(&id, "unknown", Some("桌面队列中已找不到消息，请核对历史"))?;
            }
        } else if item.status == "unknown" && state.delivered(&chat, &id, None).await? {
            state.queue.finish(&id, "accepted", None)?;
        }
    } else {
        state.queue.edit(&chat, &id, &input)?;
    }
    Ok(Json(json!({"items":state.queue.list(Some(&chat))?})))
}

pub async fn run(state: Arc<AppState>) {
    loop {
        if let Ok(items) = state.queue.list(None) {
            let mut visited = HashSet::new();
            for item in items
                .into_iter()
                .filter(|item| !matches!(item.status.as_str(), "accepted" | "cancelled"))
            {
                if !visited.insert(item.chat_id.clone()) {
                    continue;
                }
                if item.status == "desktopQueued" {
                    if state
                        .delivered(&item.chat_id, &item.request_id, None)
                        .await
                        .unwrap_or(false)
                    {
                        let _ = state.queue.finish(&item.request_id, "accepted", None);
                    }
                    continue;
                }
                if item.status != "queued" {
                    continue;
                }
                // Keep waiting items editable until the actual desktop is idle.
                let Ok(view) = state.runtime(&item.chat_id, None).await else {
                    continue;
                };
                if !crate::runtime::can_dispatch(&view) {
                    continue;
                }
                if state.queue.claim(&item).ok() != Some(true) {
                    continue;
                }
                let result = state
                    .dispatch(
                        &item.chat_id,
                        &item.prompt,
                        &item.request_id,
                        &item.options,
                        true,
                    )
                    .await;
                let (status, error) = match result {
                    Ok(value) if value["desktopQueued"] == true => (
                        "desktopQueued",
                        value["warning"].as_str().map(str::to_owned),
                    ),
                    Ok(_) => ("accepted", None),
                    Err(error) if error.is::<crate::desktop::TurnActive>() => ("queued", None),
                    Err(error) if error.is::<crate::NotDispatched>() => {
                        ("failed", Some(error.to_string()))
                    }
                    Err(error) => ("unknown", Some(format!("投递结果待确认。{error}"))),
                };
                if state
                    .queue
                    .finish(&item.request_id, status, error.as_deref())
                    .is_err()
                {
                    eprintln!("无法保存队列投递结果");
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_edits_preserve_submission_identity_and_protect_structured_input() {
        let mut item = json!({"id":"desktop","clientUserMessageId":"message",
            "input":[{"type":"text","text":"hello","text_elements":[]}]});
        let before = native_item("chat", &item).unwrap();
        assert_eq!(before["requestId"], "message");
        assert_eq!(before["native"]["id"], "desktop");
        assert_eq!(before["native"]["editable"], true);
        item["input"][0]["text"] = json!("changed");
        assert_ne!(
            before["native"]["revision"],
            native_item("chat", &item).unwrap()["native"]["revision"]
        );
        item["input"][0]["text_elements"] = json!([{"placeholder":"@file"}]);
        assert_eq!(
            native_item("chat", &item).unwrap()["native"]["editable"],
            false
        );
        item["input"] =
            json!([{"type":"localImage","path":"photo.png"},{"type":"text","text":"photo"}]);
        assert_eq!(
            native_item("chat", &item).unwrap()["native"]["editable"],
            false
        );
    }

    use super::*;
    #[test]
    fn inline_positions_round_trip_alongside_previously_queued_messages() {
        let queue = Queue::open(FilePath::new(":memory:")).unwrap();
        let mut input = crate::SendRequest {
            request_id: "legacy".into(),
            prompt: "older".into(),
            options: TurnOptions::default(),
        };
        queue.add("chat", &input).unwrap();
        input.request_id = "inline".into();
        input.prompt = "按@标准核对".into();
        let options = json!({
            "skills": [{"name":"标准","path":"C:/skill.md"}],
            "mentionPositions": [{"kind":"skill","start":1,"id":"C:/skill.md","standalone":false}]
        });
        input.options = serde_json::from_value(options.clone()).unwrap();
        queue.add("chat", &input).unwrap();
        let rows = queue.list(Some("chat")).unwrap();
        assert_eq!(serde_json::to_value(&rows[0].options).unwrap(), json!({}));
        assert_eq!(serde_json::to_value(&rows[1].options).unwrap(), options);
        assert_eq!(rows[1].prompt, input.prompt);
    }

    #[test]
    fn queued_messages_cannot_be_retargeted_to_an_active_turn() {
        let queue = Queue::open(FilePath::new(":memory:")).unwrap();
        let mut input = crate::SendRequest {
            request_id: "id".into(),
            prompt: "next".into(),
            options: TurnOptions {
                steer_turn_id: Some("active".into()),
                ..Default::default()
            },
        };
        assert!(queue.add("chat", &input).is_err());
        let options = std::mem::take(&mut input.options);
        queue.add("chat", &input).unwrap();
        let edit = Change {
            action: "edit".into(),
            version: 0,
            prompt: Some("now".into()),
            options: Some(options),
        };
        assert!(queue.edit("chat", "id", &edit).is_err());
        let rows = queue.list(Some("chat")).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].prompt, "next");
        assert!(rows[0].options.steer_turn_id.is_none());
    }

    #[test]
    fn pending_settings_guard_is_scoped_to_undelivered_items_in_this_chat() {
        let queue = Queue::open(FilePath::new(":memory:")).unwrap();
        queue
            .add(
                "chat",
                &crate::SendRequest {
                    request_id: "item".into(),
                    prompt: "pending".into(),
                    options: TurnOptions::default(),
                },
            )
            .unwrap();
        assert!(queue.has_pending("chat").unwrap());
        assert!(!queue.has_pending("other").unwrap());
        assert!(queue.claim(&queue.list(None).unwrap()[0]).unwrap());
        assert!(queue.has_pending("chat").unwrap());
        queue.finish("item", "desktopQueued", None).unwrap();
        assert!(queue.has_pending("chat").unwrap());
        queue.finish("item", "accepted", None).unwrap();
        assert!(!queue.has_pending("chat").unwrap());
    }

    #[test]
    fn queue_retries_edits_and_claims_keep_one_delivery() {
        let queue = Queue::open(FilePath::new(":memory:")).unwrap();
        let input = crate::SendRequest {
            request_id: "id".into(),
            prompt: "hello".into(),
            options: TurnOptions::default(),
        };
        queue.add("chat", &input).unwrap();
        queue.add("chat", &input).unwrap();
        let stale = queue.list(Some("chat")).unwrap().remove(0);
        queue
            .edit(
                "chat",
                "id",
                &Change {
                    action: "edit".into(),
                    version: 0,
                    prompt: Some("edited".into()),
                    options: Some(TurnOptions::default()),
                },
            )
            .unwrap();
        assert!(!queue.claim(&stale).unwrap());
        let current = queue.list(Some("chat")).unwrap().remove(0);
        assert!(queue.claim(&current).unwrap());
        assert!(!queue.claim(&current).unwrap());
        assert!(
            queue
                .edit(
                    "chat",
                    "id",
                    &Change {
                        action: "cancel".into(),
                        version: 1,
                        prompt: None,
                        options: None
                    }
                )
                .is_err()
        );
        queue.finish("id", "accepted", None).unwrap();
        assert_eq!(queue.list(None).unwrap().len(), 1);
    }

    #[test]
    fn restart_preserves_pending_and_marks_interrupted_send_unknown() {
        let path = std::env::temp_dir().join(format!("reach-queue-{}.db", uuid::Uuid::new_v4()));
        {
            let queue = Queue::open(&path).unwrap();
            for id in ["pending", "sending"] {
                queue
                    .add(
                        "chat",
                        &crate::SendRequest {
                            request_id: id.into(),
                            prompt: id.into(),
                            options: TurnOptions::default(),
                        },
                    )
                    .unwrap();
            }
            queue.claim(&queue.list(None).unwrap()[1]).unwrap();
        }
        let queue = Queue::open(&path).unwrap();
        let items = queue.list(None).unwrap();
        assert_eq!(items[0].status, "queued");
        assert_eq!(items[1].status, "unknown");
        assert!(!queue.claim(&items[1]).unwrap());
        drop(queue);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn deletion_prevents_a_claimed_message_from_dispatching_after_the_send_lock() {
        let queue = Queue::open(FilePath::new(":memory:")).unwrap();
        queue
            .add(
                "chat",
                &crate::SendRequest {
                    request_id: "id".into(),
                    prompt: "message".into(),
                    options: TurnOptions::default(),
                },
            )
            .unwrap();
        let item = queue.list(None).unwrap().remove(0);
        assert!(queue.claim(&item).unwrap());
        assert!(queue.can_dispatch("id").unwrap());
        queue.cancel_deleted(&["chat".into()]).unwrap();
        assert!(!queue.can_dispatch("id").unwrap());
        queue.finish("id", "accepted", None).unwrap();
        assert_eq!(queue.list(None).unwrap()[0].status, "cancelled");
    }
}
