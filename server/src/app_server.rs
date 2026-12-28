use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{Mutex, MutexGuard},
    time::timeout,
};

use crate::model;

pub struct AppServerClient {
    state: Mutex<ClientState>,
}

struct ClientState {
    reader: Option<AppServer>,
    executable: PathBuf,
    desktop_version: Option<String>,
}

impl ClientState {
    async fn discover() -> Result<Self> {
        // The independently installed CLI on PATH may have a different model catalog.
        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command",
                r#"$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); $p=Get-AppxPackage -Name OpenAI.Codex; if($p){[Console]::WriteLine($p.Version); [Console]::WriteLine($p.InstallLocation)}"#])
            .creation_flags(0x08000000)
            .output().await.context("无法查询本机 Codex 桌面安装包")?;
        ensure!(output.status.success(), "无法查询本机 Codex 桌面安装包");
        let text = String::from_utf8(output.stdout)?;
        let mut lines = text.lines();
        let desktop_version = lines.next().map(str::to_owned);
        let executable = if desktop_version.is_some() {
            let exe = Path::new(lines.next().context("缺少 Codex 桌面安装目录")?)
                .join("app")
                .join("resources")
                .join("codex.exe");
            ensure!(
                exe.is_file(),
                "未找到桌面版附带的 codex.exe，请核对安装版本"
            );
            exe
        } else {
            // Non-Store deployments use the documented codex command.
            PathBuf::from("codex")
        };
        Ok(Self {
            reader: None,
            executable,
            desktop_version,
        })
    }

    async fn refresh_if_removed(
        &mut self,
        discover: impl AsyncFnOnce() -> Result<Self>,
    ) -> Result<()> {
        if self.desktop_version.is_none() || self.executable.is_file() {
            return Ok(());
        }
        self.use_package(discover().await?)
    }

    fn use_package(&mut self, updated: Self) -> Result<()> {
        ensure!(
            self.desktop_version.is_none() || updated.desktop_version.is_some(),
            "未找到更新后的 Codex 桌面安装包"
        );
        if self.executable != updated.executable || self.desktop_version != updated.desktop_version
        {
            *self = updated;
        }
        Ok(())
    }
}

impl AppServerClient {
    pub async fn discover() -> Result<Self> {
        Ok(Self {
            state: Mutex::new(ClientState::discover().await?),
        })
    }

    async fn current(&self) -> Result<MutexGuard<'_, ClientState>> {
        let mut state = self.state.lock().await;
        state.refresh_if_removed(ClientState::discover).await?;
        Ok(state)
    }

    // Store updates can leave the previous package on disk for a running desktop.
    // Recheck at connection and model selection, never on each live/history poll.
    pub async fn refresh_package(&self) -> Result<()> {
        let updated = ClientState::discover().await?;
        self.state.lock().await.use_package(updated)
    }

    pub(crate) async fn independent(&self) -> Result<AppServer> {
        let executable = self.current().await?.executable.clone();
        AppServer::start(&executable).await
    }

    pub async fn versions(&self) -> (Option<String>, Option<String>) {
        let state = self.state.lock().await;
        (
            state.desktop_version.clone(),
            state
                .reader
                .as_ref()
                .and_then(|reader| reader.version.clone()),
        )
    }

    pub async fn start_empty(
        &self,
        params: Value,
        title: &str,
        mut settings: Value,
    ) -> Result<(String, Result<()>)> {
        // Release the creation process so the desktop can own the first turn.
        let mut server = self.independent().await?;
        let result = timeout(Duration::from_secs(30), server.call("thread/start", params))
            .await
            .context("创建空对话超时")??;
        let id = result["thread"]["id"]
            .as_str()
            .context("创建结果缺少会话标识")?
            .to_owned();
        timeout(
            Duration::from_secs(15),
            server.call("thread/name/set", json!({"threadId":id,"name":title})),
        )
        .await
        .context("保存空对话超时")??;
        settings["threadId"] = json!(id);
        let saved = timeout(
            Duration::from_secs(15),
            server.call("thread/settings/update", settings),
        )
        .await
        .context("保存首轮设置超时")
        .and_then(|response| response.map(|_| ()));
        drop(server.input);
        let _ = timeout(Duration::from_secs(5), server._child.wait()).await;
        self.call("thread/read", json!({"threadId":id,"includeTurns":false}))
            .await?;
        Ok((id, saved))
    }

    pub async fn reference(&self, thread_id: &str, include_origin: bool) -> Result<Value> {
        let metadata = self
            .call(
                "thread/read",
                json!({"threadId":thread_id,"includeTurns":false}),
            )
            .await?;
        let thread = &metadata["thread"];
        let mut result = json!({"id":thread_id,"title":model::reference_title(thread)});
        if include_origin {
            let mut origin = Value::Null;
            if thread["threadSource"] == "agent_created_thread" {
                let first = self
                    .call(
                        "thread/items/list",
                        json!({
                            "threadId":thread_id,"limit":1,"sortDirection":"asc"
                        }),
                    )
                    .await?;
                if let Some(id) = first["data"]
                    .as_array()
                    .and_then(|items| items.first())
                    .and_then(|entry| model::creation_source(&entry["item"]))
                {
                    let source = self
                        .call("thread/read", json!({"threadId":id,"includeTurns":false}))
                        .await;
                    let title = source
                        .as_ref()
                        .map(|value| model::reference_title(&value["thread"]))
                        .unwrap_or_default();
                    origin = json!({"id":id,"title":title});
                }
            }
            result["origin"] = origin;
        }
        Ok(result)
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let mut state = self.current().await?;
        let result = timeout(Duration::from_secs(20), async {
            if state.reader.is_none() {
                state.reader = Some(AppServer::start(&state.executable).await?);
            }
            state.reader.as_mut().unwrap().call(method, params).await
        })
        .await
        .context("读取 Codex 数据超时")
        .and_then(|result| result);
        if result.is_err() {
            state.reader = None;
        }
        result
    }

    pub async fn history(
        &self,
        thread_id: &str,
        cursor: Option<String>,
        created_child: Option<String>,
    ) -> Result<Value> {
        let metadata = self
            .call(
                "thread/read",
                json!({"threadId":thread_id,"includeTurns":false}),
            )
            .await?;
        let page = self
            .call(
                "thread/items/list",
                json!({
                    "threadId":thread_id,"cursor":cursor,"limit":100,"sortDirection":"desc"
                }),
            )
            .await?;
        let thread = &metadata["thread"];
        let mut turns = model::history_turns(&page);
        for turn in turns.iter_mut().filter(|turn| {
            turn.messages.iter().any(|message| {
                message.kind == "assistant" && message.text.contains(":codex-annotation")
            })
        }) {
            let opening = self
                .call(
                    "thread/items/list",
                    json!({"threadId":thread_id,"turnId":turn.id,"limit":2,"sortDirection":"asc"}),
                )
                .await?;
            let input = opening["data"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| &entry["item"])
                .find(|item| item["type"] != "contextCompaction")
                .filter(|item| item["type"] == "userMessage")
                .map(|item| item["content"].clone())
                .unwrap_or(Value::Null);
            model::associate_annotations(turn, model::annotations_from_input(&input));
        }
        let mut result = json!({
            "id":thread_id,"title":model::text(thread,"name"),"cwd":thread["cwd"],
            "status":model::status(&thread["status"]),"turns":turns,
            "nextCursor":page["nextCursor"],"hasMore":page["nextCursor"].is_string()
        });
        if let Some(child) = created_child {
            result["creationLocation"] =
                model::creation_location(&page, &child).unwrap_or(Value::Null);
        }
        Ok(result)
    }
}

pub(crate) struct AppServer {
    version: Option<String>,
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    sequence: u64,
}

impl AppServer {
    async fn start(executable: &Path) -> Result<Self> {
        let mut child = Command::new(executable)
            .args([
                "-c",
                "features.local_thread_store_compression=false",
                "-c",
                "features.background_paginated_rollout_migration=false",
                "app-server",
                "--stdio",
            ])
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("无法启动 Codex 数据读取进程，请确认 codex 命令可用")?;
        let mut server = Self {
            version: None,
            input: child.stdin.take().context("缺少数据读取输入管道")?,
            output: BufReader::new(child.stdout.take().context("缺少数据读取输出管道")?),
            _child: child,
            sequence: 0,
        };
        let initialized = server
            .call(
                "initialize",
                json!({
                    "clientInfo":{"name":"codex_reach_read","version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }),
            )
            .await?;
        server.version = initialized["userAgent"]
            .as_str()
            .and_then(|ua| ua.split_once('/')?.1.split_whitespace().next())
            .map(str::to_owned);
        server.write(json!({"method":"initialized"})).await?;
        Ok(server)
    }

    async fn write(&mut self, value: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&value)?;
        bytes.push(b'\n');
        self.input.write_all(&bytes).await?;
        self.input.flush().await?;
        Ok(())
    }

    pub(crate) async fn release(mut self) -> Result<()> {
        drop(self.input);
        timeout(Duration::from_secs(5), self._child.wait())
            .await
            .context("等待 Codex 释放对话超时")??;
        Ok(())
    }

    pub(crate) async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.call_observing(method, params, |_| {}).await
    }

    pub(crate) async fn next_frame(&mut self) -> Result<Value> {
        loop {
            let mut line = String::new();
            ensure!(
                self.output.read_line(&mut line).await? > 0,
                "Codex 数据读取进程已退出"
            );
            let frame: Value = serde_json::from_str(&line)?;
            if frame.get("method").is_none() || frame.get("id").is_none() {
                return Ok(frame);
            }
            self.write(json!({"id":frame["id"],"error":{
                "code":-32601,"message":"This client cannot handle server requests"
            }}))
            .await?;
        }
    }

    pub(crate) async fn call_observing(
        &mut self,
        method: &str,
        params: Value,
        mut notify: impl FnMut(&Value),
    ) -> Result<Value> {
        self.sequence += 1;
        let id = self.sequence;
        self.write(json!({"id":id,"method":method,"params":params}))
            .await?;
        loop {
            let response = self.next_frame().await?;
            if response.get("method").is_some() {
                notify(&response);
                continue;
            }
            if response["id"] != id {
                continue;
            }
            if let Some(error) = response.get("error") {
                if method == "thread/resume"
                    && error["code"] == -32600
                    && error["message"]
                        .as_str()
                        .is_some_and(|m| m.ends_with("already has an active writer"))
                {
                    bail!("桌面正在占用这条对话。请在电脑上切换到所选深度，或释放对话后重试。");
                }
                bail!(
                    "Codex 数据读取失败（RPC {}），请重新加载对话",
                    error["code"]
                );
            }
            return response
                .get("result")
                .cloned()
                .context("Codex 数据响应缺少结果");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_installed_version_even_when_old_binary_exists() -> Result<()> {
        let mut state = ClientState {
            reader: None,
            executable: std::env::current_exe()?,
            desktop_version: Some("old".into()),
        };
        state.use_package(ClientState {
            reader: None,
            executable: std::env::current_exe()?.with_file_name("new.exe"),
            desktop_version: Some("new".into()),
        })?;
        assert_eq!(state.desktop_version.as_deref(), Some("new"));
        assert!(state.executable.ends_with("new.exe"));
        Ok(())
    }

    #[tokio::test]
    async fn removed_package_is_rediscovered_once() -> Result<()> {
        let old_path = std::env::temp_dir().join(format!("reach-old-{}", uuid::Uuid::new_v4()));
        std::fs::write(&old_path, b"")?;
        let mut state = ClientState {
            reader: None,
            executable: old_path.clone(),
            desktop_version: Some("old".into()),
        };
        let mut lookups = 0;
        let mut locate = async || {
            lookups += 1;
            Ok(ClientState {
                reader: None,
                executable: std::env::current_exe()?,
                desktop_version: Some("new".into()),
            })
        };
        state.refresh_if_removed(&mut locate).await?;
        assert_eq!(state.executable, old_path);
        std::fs::remove_file(old_path)?;
        state.refresh_if_removed(&mut locate).await?;
        state.refresh_if_removed(&mut locate).await?;
        assert_eq!(lookups, 1);
        assert_eq!(state.desktop_version.as_deref(), Some("new"));
        assert_eq!(state.executable, std::env::current_exe()?);
        Ok(())
    }

    #[tokio::test]
    async fn missing_package_does_not_switch_to_the_path_cli() {
        let mut state = ClientState {
            reader: None,
            executable: std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()),
            desktop_version: Some("old".into()),
        };
        let standalone = ClientState {
            reader: None,
            executable: "codex".into(),
            desktop_version: None,
        };
        let result = state.refresh_if_removed(async || Ok(standalone)).await;
        assert!(result.is_err());
        assert_eq!(state.desktop_version.as_deref(), Some("old"));
    }
}
