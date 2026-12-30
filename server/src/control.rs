use crate::{desktop::Ipc, shared::Shared};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::sync::Arc;

pub enum Control {
    Desktop(Arc<Ipc>),
    Shared(Arc<Shared>),
}

impl Control {
    pub async fn live(&self, id: &str, after: Option<&str>) -> Result<Value> {
        match self {
            Self::Desktop(c) => c.live(id, after).await,
            Self::Shared(c) => c.live(id, after).await,
        }
    }

    pub async fn forget(&self, id: &str) {
        match self {
            Self::Desktop(c) => c.forget(id).await,
            Self::Shared(c) => c.forget(id).await,
        }
    }

    pub async fn read_settings(&self, id: &str) -> Result<Option<Value>> {
        match self {
            Self::Desktop(c) => c.read_settings(id).await,
            Self::Shared(c) => {
                let view = c.live(id, None).await?;
                Ok((view["available"] == true)
                    .then(|| json!({"model":view["model"],"reasoningEffort":view["thinking"]})))
            }
        }
    }

    pub async fn update_model_settings(&self, id: &str, settings: Value) -> Result<()> {
        match self {
            Self::Desktop(c) => {
                let owner = c.follow(id).await?.context("桌面已释放对话，请重新保存")?;
                c.update_model_settings(id, &owner, settings).await
            }
            Self::Shared(c) => c.update(id, settings).await.map(|_| ()),
        }
    }

    pub async fn update_permissions(&self, id: &str, settings: Value) -> Result<Value> {
        match self {
            Self::Desktop(c) => c.update_permissions(id, settings).await,
            Self::Shared(c) => c.update(id, settings).await,
        }
    }

    pub async fn interrupt(&self, id: &str, turn: &str) -> Result<Value> {
        match self {
            Self::Desktop(c) => c.interrupt(id, turn).await,
            Self::Shared(c) => c.interrupt(id, turn).await,
        }
    }

    pub async fn respond(&self, id: &str, approval: &Value, response: &Value) -> Result<Value> {
        match self {
            Self::Desktop(c) => c.respond(id, approval, response).await,
            Self::Shared(c) => c.respond(id, approval, response).await,
        }
    }

    pub async fn edit(&self, id: &str, turn: &str, prompt: &str) -> Result<Value> {
        match self {
            Self::Desktop(c) => c.edit(id, turn, prompt).await,
            Self::Shared(_) => bail!("共享 App Server 不支持编辑历史消息"),
        }
    }
}
