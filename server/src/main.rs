mod app_server;
mod context;
mod create_thread;
mod desktop;
mod events;
mod files;
mod model;
mod native_queue;
mod organization;
mod outbox;
mod permissions;
mod prediction;
mod queue;
mod reader;
mod runtime;
mod uploads;
mod visualization;

use anyhow::{Context, Result, bail, ensure};
use axum::{
    Json, Router,
    extract::{ConnectInfo, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use desktop::{AppTools, Ipc};
use outbox::{Outbox, Receipt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
};
use tokio::sync::Mutex;
use tower_http::{cors::CorsLayer, services::ServeDir};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    server_id: String,
    api_key: String,
    caller_thread_id: String,
    listen: Vec<SocketAddr>,
    app_tools_pipe: Option<String>,
}

struct AppState {
    config: Config,
    tools: AppTools,
    app_server: app_server::AppServerClient,
    ipc: Mutex<Option<Arc<Ipc>>>,
    outbox: Outbox,
    queue: queue::Queue,
    events: events::Events,
    send_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    workspace_directory: PathBuf,
    context_directory: PathBuf,
    uploads: Arc<uploads::Uploads>,
    reader: Arc<reader::Reader>,
}

impl AppState {
    async fn skill_catalog(&self, chat_id: &str) -> Result<Value> {
        let metadata = self
            .app_server
            .call(
                "thread/read",
                json!({"threadId":chat_id,"includeTurns":false}),
            )
            .await?;
        let cwd = metadata["thread"]["cwd"]
            .as_str()
            .context("会话缺少工作目录")?;
        context::catalog(self, Some(cwd)).await
    }

    async fn ipc(&self) -> Result<Arc<Ipc>> {
        let mut connection = self.ipc.lock().await;
        if let Some(client) = connection
            .as_ref()
            .filter(|client| client.connected.load(Ordering::SeqCst))
        {
            return Ok(Arc::clone(client));
        }
        let client = Ipc::connect().await?;
        *connection = Some(Arc::clone(&client));
        Ok(client)
    }

    async fn dispatch(
        &self,
        chat_id: &str,
        prompt: &str,
        request_id: &str,
        options: &model::TurnOptions,
        next_turn_only: bool,
    ) -> Result<Value> {
        let gate = self
            .send_locks
            .lock()
            .await
            .entry(chat_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _guard = gate.lock().await;
        if next_turn_only && !self.queue.can_dispatch(request_id)? {
            return Err(NotDispatched("队列项已取消".to_owned()).into());
        }
        if !options.skills.is_empty() {
            let catalog = self
                .skill_catalog(chat_id)
                .await
                .map_err(|error| NotDispatched(error.to_string()))?;
            for selected in &options.skills {
                if !catalog["skills"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|skill| skill["name"] == selected.name && skill["path"] == selected.path)
                {
                    return Err(
                        NotDispatched("所选 Skill 已不可用，请刷新 Skill 列表".to_owned()).into(),
                    );
                }
            }
        }
        let options = context::resolve(self, request_id, options)
            .await
            .map_err(|error| NotDispatched(error.to_string()))?;
        if let Ok(client) = self.ipc().await {
            for attempt in 0..2 {
                if let Some(owner) = client.follow(chat_id).await.ok().flatten() {
                    let view = client.live(chat_id, None).await?;
                    if let Some(turn) = &options.steer_turn_id
                        && view["activeTurnId"] != turn.as_str()
                    {
                        return Err(NotDispatched("当前轮次已变化，请核对后发送".into()).into());
                    }
                    if let Some(expected) = &options.expected_permission {
                        ensure!(
                            permissions::current(&view["permissionSettings"]) == expected,
                            "尚未发送：桌面权限与手机确认的首轮权限不同，请打开「发送参数」确认并保存"
                        );
                    }
                    let result = client
                        .send(
                            chat_id,
                            &owner,
                            prompt,
                            request_id,
                            &serde_json::to_value(&options)?,
                            next_turn_only,
                        )
                        .await;
                    if result
                        .as_ref()
                        .is_err_and(|error| error.to_string() == "no-client-found")
                        && attempt == 0
                    {
                        continue;
                    }
                    result?;
                    return Ok(Value::Null);
                }
                break;
            }
        }
        if options.steer_turn_id.is_some() {
            return Err(NotDispatched("当前桌面无法立即追加，请选择排队到下一轮".into()).into());
        }
        if next_turn_only
            || options.expected_permission.is_some()
            || options.thinking.as_deref() == Some("persistent")
            || !options.skills.is_empty()
            || !options.attachments.is_empty()
        {
            return self
                .native_send(chat_id, request_id, prompt, &options)
                .await;
        }
        let mut arguments = json!({"threadId":chat_id,"hostId":"local","prompt":prompt});
        if let Some(model) = options.model {
            arguments["model"] = json!(model);
        }
        if let Some(thinking) = options.thinking {
            arguments["thinking"] = json!(thinking);
        }
        self.tools.call("send_message_to_thread", arguments).await?;
        Ok(Value::Null)
    }
}

struct ApiError(StatusCode, String);

#[derive(Debug)]
struct NotDispatched(String);
impl std::fmt::Display for NotDispatched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for NotDispatched {}

fn validate_message(prompt: &str, options: &model::TurnOptions) -> Result<()> {
    ensure!(
        !prompt.trim().is_empty()
            || !options.attachments.is_empty()
            || !options.skills.is_empty()
            || !options.thread_refs.is_empty(),
        "请填写消息或选择引用"
    );
    Ok(())
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self(StatusCode::BAD_GATEWAY, error.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}

async fn authorize(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let authorized = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|value| value == state.config.api_key);
    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":"访问密钥无效"})),
        )
            .into_response();
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn status(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    state.app_server.refresh_package().await?;
    state
        .tools
        .call(
            "list_threads",
            json!({"mode":"history","source":"codex","hostId":"local","limit":1}),
        )
        .await?;
    let configuration = state
        .app_server
        .call("config/read", json!({"includeLayers":false}))
        .await?;
    let (desktop_version, cli_version) = state.app_server.versions().await;
    Ok(Json(
        json!({"serverId":state.config.server_id,"version":env!("CARGO_PKG_VERSION"),"desktopConnected":true,
            "desktopLocale":configuration["config"]["desktop"]["localeOverride"],
            "desktopVersion":desktop_version,"cliVersion":cli_version,
            "controlConnected":state.ipc().await.is_ok(),"monitorHealthy":state.events.healthy()}),
    ))
}

async fn projects(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    let result = state.tools.call("list_projects", json!({})).await?;
    let projects = result["projects"].as_array().into_iter().flatten()
        .filter(|project| project["projectKind"] == "local" && project["hostId"] == "local")
        .map(|project| json!({"id":project["projectId"],"name":project["label"],"path":project["path"]})).collect::<Vec<_>>();
    Ok(Json(json!({"projects":projects})))
}

async fn models(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    state.app_server.refresh_package().await?;
    Ok(Json(json!({"models":model_catalog(&state).await?})))
}

async fn model_catalog(state: &AppState) -> Result<Vec<Value>> {
    let mut models = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let page = state
            .app_server
            .call(
                "model/list",
                json!({
                    "limit":100,"includeHidden":false,"cursor":cursor
                }),
            )
            .await?;
        models.extend(page["data"].as_array().into_iter().flatten().cloned());
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    Ok(models)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpeedRequest {
    model: String,
    speed: String,
}

fn supported_speed(model: &Value, speed: &str) -> bool {
    let tier = match speed {
        "standard" => return true,
        "fast" => "priority",
        "ultrafast" => "ultrafast",
        _ => return false,
    };
    model["serviceTiers"]
        .as_array()
        .is_some_and(|tiers| tiers.iter().any(|v| v["id"] == tier))
}

#[test]
fn speed_follows_model_service_tiers() {
    let standard = json!({"serviceTiers":[]});
    assert!(supported_speed(&standard, "standard"));
    assert!(!supported_speed(&standard, "fast"));
    let model = json!({"serviceTiers":[{"id":"priority"}]});
    assert!(supported_speed(&model, "fast"));
    assert!(!supported_speed(&model, "ultrafast"));
    assert!(supported_speed(
        &json!({"serviceTiers":[{"id":"ultrafast"}]}),
        "ultrafast"
    ));
    assert!(!supported_speed(&model, "priority"));
}

async fn set_speed(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<SpeedRequest>,
) -> Result<Json<Value>, ApiError> {
    let catalog = models(State(state.clone())).await?.0;
    let supported = catalog["models"].as_array().is_some_and(|entries| {
        entries
            .iter()
            .any(|entry| entry["model"] == input.model && supported_speed(entry, &input.speed))
    });
    if !supported {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "模型不支持所选速度".into(),
        ));
    }
    let view = state.runtime(&id, None).await?;
    if view["model"] != input.model {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "会话模型已变更，请重新打开发送参数".into(),
        ));
    }
    state
        .tools
        .call(
            "set_thread_speed",
            json!({"hostId":"local","threadId":id,"speed":input.speed}),
        )
        .await?;
    Ok(Json(json!({"speed":input.speed})))
}

async fn thread_settings(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if let Ok(client) = state.ipc().await
        && let Some(settings) = client.read_settings(&id).await?
    {
        return Ok(Json(
            json!({"model":settings["model"],"thinking":settings["reasoningEffort"]}),
        ));
    }
    let metadata = state
        .app_server
        .call("thread/read", json!({"threadId":id,"includeTurns":false}))
        .await?;
    Ok(Json(
        json!({"model":metadata["thread"]["model"],"thinking":metadata["thread"]["reasoningEffort"]}),
    ))
}

async fn skills(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let mut catalog = state.skill_catalog(&id).await?;
    catalog["sendingSupported"] = json!(true);
    Ok(Json(catalog))
}

async fn approval_settings(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if let Ok(ipc) = state.ipc().await
        && let Ok(view) = ipc.live(&id, None).await
        && view["available"] == true
        && !view["approvalPolicy"].is_null()
    {
        let requirements = state
            .app_server
            .call("configRequirements/read", json!({}))
            .await?;
        let config = permission_config(&state, &id).await?;
        return Ok(Json(
            json!({"available":true,"source":"live","mode":permissions::current(&view["permissionSettings"]),
            "modes":permissions::choices(&requirements["requirements"],&config)}),
        ));
    }
    let metadata = state
        .app_server
        .call("thread/read", json!({"threadId":id}))
        .await?;
    let recorded = permissions::applied(&metadata["thread"]).await?;
    Ok(Json(
        json!({"available":!recorded.is_null(),"source":"record","mode":recorded["mode"],
        "appliedAt":recorded["appliedAt"],"modes":[]}),
    ))
}

async fn permission_config(state: &AppState, id: &str) -> Result<Value, ApiError> {
    let thread = state
        .app_server
        .call("thread/read", json!({"threadId":id,"includeTurns":false}))
        .await?;
    let response = state
        .app_server
        .call(
            "config/read",
            json!({"includeLayers":false,"cwd":thread["thread"]["cwd"]}),
        )
        .await?;
    Ok(response["config"].clone())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PermissionRequest {
    mode: String,
}

async fn set_approval(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<PermissionRequest>,
) -> Result<Json<Value>, ApiError> {
    let requirements = state
        .app_server
        .call("configRequirements/read", json!({}))
        .await?;
    let mode = permissions::MODES
        .iter()
        .find(|mode| mode.id == input.mode)
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "权限模式无效".to_owned()))?;
    let config = permission_config(&state, &id).await?;
    if let Some(reason) = mode.unavailable_reason(&requirements["requirements"], &config) {
        return Err(ApiError(StatusCode::BAD_REQUEST, reason.to_owned()));
    }
    state
        .ipc()
        .await?
        .update_permissions(&id, mode.settings())
        .await?;
    Ok(Json(json!({"mode":mode.id,"scope":"nextTurn"})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopRequest {
    request_id: String,
    expected_turn_id: String,
}

async fn stop_thread(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<StopRequest>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    if Uuid::parse_str(&input.request_id).is_err() || input.expected_turn_id.is_empty() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "停止请求需要有效标识和当前轮次".to_owned(),
        ));
    }
    let options = json!({"expectedTurnId":input.expected_turn_id});
    let (receipt, fresh) = state
        .outbox
        .reserve(&input.request_id, "stop", &id, "", &options)
        .map_err(|error| ApiError(StatusCode::CONFLICT, error.to_string()))?;
    if fresh {
        tokio::spawn(async move {
            let result = async {
                state
                    .ipc()
                    .await?
                    .interrupt(&id, &input.expected_turn_id)
                    .await
            }
            .await;
            if state.outbox.finish(&input.request_id, result).is_err() {
                eprintln!("无法保存停止请求的结果，请检查本地操作数据库");
            }
        });
    }
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RespondRequest {
    request_id: String,
    approval_request_id: Value,
    response: Value,
}

async fn respond(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<RespondRequest>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    if Uuid::parse_str(&input.request_id).is_err()
        || !(input.approval_request_id.is_string() || input.approval_request_id.as_i64().is_some())
        || !input.response.is_object()
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "回复请求需要有效操作标识、原始请求 ID 和响应内容".to_owned(),
        ));
    }
    let options = json!({"approvalRequestId":input.approval_request_id,"response":input.response});
    let (receipt, fresh) = state
        .outbox
        .reserve(&input.request_id, "respond", &id, "", &options)
        .map_err(|error| ApiError(StatusCode::CONFLICT, error.to_string()))?;
    if fresh {
        tokio::spawn(async move {
            let result = async {
                state
                    .ipc()
                    .await?
                    .respond(&id, &input.approval_request_id, &input.response)
                    .await
            }
            .await;
            if state.outbox.finish(&input.request_id, result).is_err() {
                eprintln!("无法保存确认回复的结果，请检查本地操作数据库");
            }
        });
    }
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EditRequest {
    request_id: String,
    turn_id: String,
    prompt: String,
}

async fn edit(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<EditRequest>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    if Uuid::parse_str(&input.request_id).is_err()
        || input.turn_id.is_empty()
        || input.prompt.trim().is_empty()
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "编辑请求需要有效操作标识、轮次和消息正文".to_owned(),
        ));
    }
    let options = json!({"turnId":input.turn_id});
    let (receipt, fresh) = state
        .outbox
        .reserve(&input.request_id, "edit", &id, &input.prompt, &options)
        .map_err(|error| ApiError(StatusCode::CONFLICT, error.to_string()))?;
    if fresh {
        tokio::spawn(async move {
            let result = async {
                let gate = state
                    .send_locks
                    .lock()
                    .await
                    .entry(id.clone())
                    .or_insert_with(|| Arc::new(Mutex::new(())))
                    .clone();
                let _guard = gate.lock().await;
                state
                    .ipc()
                    .await?
                    .edit(&id, &input.turn_id, &input.prompt)
                    .await
            }
            .await;
            if state.outbox.finish(&input.request_id, result).is_err() {
                eprintln!("无法保存编辑操作的结果，请检查本地操作数据库");
            }
        });
    }
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

#[derive(Deserialize)]
struct PageQuery {
    cursor: Option<String>,
    #[serde(default)]
    archived: bool,
}

#[derive(Deserialize)]
struct TitleRequest {
    title: String,
}

async fn rename_thread(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<TitleRequest>,
) -> Result<Json<Value>, ApiError> {
    if input.title.trim().is_empty() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "对话名称不能为空".to_owned(),
        ));
    }
    Ok(Json(
        state
            .tools
            .call(
                "set_thread_title",
                json!({"source":"codex","threadId":id,"title":input.title.trim()}),
            )
            .await?,
    ))
}

#[derive(Deserialize)]
struct ArchiveRequest {
    archived: bool,
}

async fn archive_thread(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<ArchiveRequest>,
) -> Result<Json<Value>, ApiError> {
    let result = state
        .tools
        .call(
            "set_thread_archived",
            json!({"source":"codex","hostId":"local","threadId":id,"archived":input.archived}),
        )
        .await?;
    if let Ok(client) = state.ipc().await {
        client.forget(&id).await;
    }
    Ok(Json(result))
}

#[derive(Deserialize)]
struct ReadRequest {
    read: bool,
}

async fn mark_thread_read(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<ReadRequest>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        state
            .tools
            .call(
                "set_thread_read_state",
                json!({"source":"codex","hostId":"local","threadId":id,"read":input.read}),
            )
            .await?,
    ))
}

async fn pinned_threads(state: &AppState) -> Result<Vec<Value>> {
    let result = state
        .tools
        .call("list_threads", json!({"mode":"recent","limit":1}))
        .await?;
    Ok(result["pinnedThreads"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|thread| thread["kind"] == "codex" && thread["hostId"] == "local")
        .cloned()
        .collect())
}

async fn pin_state(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({"pinned":pinned_threads(&state).await?.iter().any(|thread| thread["id"] == id)}),
    ))
}

#[derive(Deserialize)]
struct PinRequest {
    pinned: bool,
}

async fn pin_thread(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<PinRequest>,
) -> Result<Json<Value>, ApiError> {
    let result = state.tools.call("move_thread_to_sidebar_section", json!({
        "threadId":id,"source":"codex","hostId":"local","sectionId":if input.pinned { Some("pinned") } else { None }
    })).await?;
    Ok(Json(json!({"pinned":result["sectionId"] == "pinned"})))
}

#[derive(Deserialize)]
struct FileQuery {
    path: Option<String>,
}

async fn browse_files(
    Query(query): Query<FileQuery>,
) -> Result<Json<files::DirectoryListing>, ApiError> {
    let result = tokio::task::spawn_blocking(move || files::browse(query.path.as_deref()))
        .await
        .map_err(anyhow::Error::from)??;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct FilePaths {
    paths: Vec<String>,
}

async fn resolve_files(Json(input): Json<FilePaths>) -> Result<Json<Value>, ApiError> {
    let attachments = tokio::task::spawn_blocking(move || files::resolve(&input.paths))
        .await
        .map_err(anyhow::Error::from)??;
    Ok(Json(json!({"attachments":attachments})))
}

async fn start_upload(
    State(state): State<Arc<AppState>>,
    Json(input): Json<uploads::Start>,
) -> Result<Json<uploads::Receipt>, ApiError> {
    let uploads = Arc::clone(&state.uploads);
    Ok(Json(
        tokio::task::spawn_blocking(move || uploads.start(input))
            .await
            .map_err(anyhow::Error::from)??,
    ))
}

async fn open_document(
    State(state): State<Arc<AppState>>,
    Json(input): Json<reader::Open>,
) -> Result<Json<reader::Document>, ApiError> {
    let reader = Arc::clone(&state.reader);
    Ok(Json(
        tokio::task::spawn_blocking(move || reader.open(input))
            .await
            .map_err(anyhow::Error::from)??,
    ))
}

async fn read_document(
    State(state): State<Arc<AppState>>,
    Path((id, resource)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiError> {
    let reader = Arc::clone(&state.reader);
    let path = tokio::task::spawn_blocking(move || reader.resolve(&id, &resource))
        .await
        .map_err(anyhow::Error::from)??;
    Ok(reader::serve(path, request).await?)
}

async fn upload_status(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<uploads::Receipt>, ApiError> {
    let uploads = Arc::clone(&state.uploads);
    Ok(Json(
        tokio::task::spawn_blocking(move || uploads.status(&id))
            .await
            .map_err(anyhow::Error::from)??,
    ))
}

async fn upload_chunk(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<uploads::Chunk>,
) -> Result<Json<uploads::Receipt>, ApiError> {
    let uploads = Arc::clone(&state.uploads);
    Ok(Json(
        tokio::task::spawn_blocking(move || uploads.write(&id, input))
            .await
            .map_err(anyhow::Error::from)??,
    ))
}

async fn finish_upload(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<uploads::Receipt>, ApiError> {
    let uploads = Arc::clone(&state.uploads);
    Ok(Json(
        tokio::task::spawn_blocking(move || uploads.finish(&id))
            .await
            .map_err(anyhow::Error::from)??,
    ))
}

async fn threads(
    State(state): State<Arc<AppState>>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Value>, ApiError> {
    let mut arguments = json!({"mode":"history","source":"codex","hostId":"local","limit":50,"archived":query.archived});
    if let Some(cursor) = &query.cursor {
        arguments["cursor"] = json!(cursor);
    }
    let result = state.tools.call("list_threads", arguments).await?;
    let recent = if query.cursor.is_none() && !query.archived {
        state
            .tools
            .call("list_threads", json!({"mode":"recent","limit":50}))
            .await?
    } else {
        json!({})
    };
    let pinned = recent["pinnedThreads"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let pinned_ids = pinned
        .iter()
        .filter_map(|thread| thread["id"].as_str())
        .collect::<Vec<_>>();
    let threads = pinned.iter().chain(result["threads"].as_array().into_iter().flatten()
        .filter(|thread| !pinned_ids.contains(&thread["id"].as_str().unwrap_or_default())))
        .filter(|thread| thread["kind"] == "codex" && thread["hostId"] == "local")
        .map(|thread| {
            let current = recent["threads"].as_array().into_iter().flatten().chain(pinned.iter()).find(|item| item["id"] == thread["id"]);
            json!({"id":thread["id"],"title":model::text(thread, "title"),"projectId":thread["projectId"],
                "cwd":thread["cwd"],"status":model::status(&current.unwrap_or(thread)["status"]),"updatedAt":model::timestamp_seconds(&thread["updatedAt"]),
                "isUnread":current.and_then(|item| item["isUnread"].as_bool()).or_else(|| thread["isUnread"].as_bool()),
                "pinned":pinned_ids.contains(&thread["id"].as_str().unwrap_or_default())})
        }).collect::<Vec<_>>();
    Ok(Json(
        json!({"threads":threads,"nextCursor":result["nextCursor"]}),
    ))
}

#[derive(Deserialize)]
struct ReferenceQuery {
    #[serde(default)]
    origin: bool,
}

async fn thread_reference(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<ReferenceQuery>,
) -> Result<Json<Value>, ApiError> {
    state
        .app_server
        .reference(&id, query.origin)
        .await
        .map(Json)
        .map_err(|error| ApiError(StatusCode::UNPROCESSABLE_ENTITY, error.to_string()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryQuery {
    cursor: Option<String>,
    created_child: Option<String>,
}

async fn history(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    state
        .app_server
        .history(&id, query.cursor, query.created_child)
        .await
        .map(Json)
        .map_err(|error| ApiError(StatusCode::UNPROCESSABLE_ENTITY, error.to_string()))
}

#[derive(Deserialize)]
struct LiveQuery {
    after: Option<String>,
}

async fn live(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<LiveQuery>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.runtime(&id, query.after.as_deref()).await?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendRequest {
    request_id: String,
    prompt: String,
    #[serde(flatten)]
    options: model::TurnOptions,
}

async fn send(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(input): Json<SendRequest>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    if validate_message(&input.prompt, &input.options).is_err()
        || Uuid::parse_str(&input.request_id).is_err()
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "请填写消息或选择附件，并提供有效的发送标识".to_owned(),
        ));
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(submit_message(state, id, input)?),
    ))
}

fn submit_message(
    state: Arc<AppState>,
    id: String,
    input: SendRequest,
) -> Result<Receipt, ApiError> {
    let (receipt, fresh) = state
        .outbox
        .reserve(
            &input.request_id,
            "send",
            &id,
            &input.prompt,
            &serde_json::to_value(&input.options).map_err(anyhow::Error::from)?,
        )
        .map_err(|error| ApiError(StatusCode::CONFLICT, error.to_string()))?;
    if fresh {
        tokio::spawn(async move {
            let result = state
                .dispatch(&id, &input.prompt, &input.request_id, &input.options, false)
                .await;
            if state.outbox.finish(&input.request_id, result).is_err() {
                eprintln!("无法保存投递结果，请检查本地发送数据库");
            }
        });
    }
    Ok(receipt)
}

async fn receipt(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Receipt>, ApiError> {
    let read = || -> Result<Receipt, ApiError> {
        state
            .outbox
            .get(&id)?
            .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "未找到发送记录".into()))
    };
    let receipt = read()?;
    if matches!(receipt.status.as_str(), "queued" | "unknown")
        && let Some(details) = &receipt.result
        && details["desktopQueued"] == true
    {
        if state
            .delivered(&receipt.chat_id, &id, details["afterItem"].as_str())
            .await?
        {
            state.outbox.finish(&id, Ok(json!({"delivered":true})))?;
            return Ok(Json(read()?));
        }
        if receipt.status == "unknown" && state.is_native_queued(&receipt.chat_id, &id).await? {
            let mut known = details.clone();
            known["warning"] = json!(
                native_queue::wake(&receipt.chat_id)
                    .err()
                    .map(|e| e.to_string())
            );
            state.outbox.finish(&id, Ok(known))?;
            return Ok(Json(read()?));
        }
    }
    Ok(Json(receipt))
}

async fn wake_queued(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let receipt = state.outbox.get(&id)?.context("未找到投递记录")?;
    if receipt.status != "queued" {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "该消息未在桌面队列中等待".into(),
        ));
    }
    if !state.is_native_queued(&receipt.chat_id, &id).await? {
        let anchor = receipt
            .result
            .as_ref()
            .and_then(|r| r["afterItem"].as_str());
        if state.delivered(&receipt.chat_id, &id, anchor).await? {
            state.outbox.finish(&id, Ok(json!({"delivered":true})))?;
        } else {
            state.outbox.finish(
                &id,
                Err(anyhow::anyhow!(
                    "桌面队列中已找不到消息，请核对历史后恢复编辑"
                )),
            )?;
        }
        return Ok(Json(json!({"woken":false})));
    }
    native_queue::wake(&receipt.chat_id)?;
    Ok(Json(json!({"woken":true})))
}

async fn setup(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let local_host = state.config.listen.iter().any(|address| {
        host == format!("127.0.0.1:{}", address.port())
            || host == format!("localhost:{}", address.port())
    });
    if !peer.ip().is_loopback() || !local_host {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "连接配置页面仅在本机开放".to_owned(),
        ));
    }
    let address = state
        .config
        .listen
        .iter()
        .find(|address| !address.ip().is_loopback())
        .unwrap_or(&state.config.listen[0]);
    let page = include_str!("setup.html")
        .replace("{{address}}", &address.to_string())
        .replace("{{apiKey}}", &state.config.api_key);
    Ok(([(header::CACHE_CONTROL, "no-store")], Html(page)))
}

#[tokio::main]
async fn main() -> Result<()> {
    let directory = std::env::var_os("CODEX_REACH_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA is required"))
                .join("CodexReach")
        });
    let config_path = directory.join("server.json");
    let mut web_directory = std::env::current_exe()?
        .parent()
        .context("缺少程序目录")?
        .join("web");
    let mut listen = Vec::new();
    let mut initialize = None;
    for argument in std::env::args().skip(1) {
        if let Some(value) = argument.strip_prefix("--init=") {
            initialize = Some(value.to_owned());
        } else if let Some(value) = argument.strip_prefix("--web-dir=") {
            web_directory = PathBuf::from(value);
        } else if let Some(value) = argument.strip_prefix("--listen=") {
            listen.push(value.parse::<SocketAddr>()?);
        } else {
            bail!("未知参数 {argument}");
        }
    }
    if let Some(caller) = initialize {
        Uuid::parse_str(&caller).context("来源聊天 ID 无效")?;
        ensure!(!config_path.exists(), "配置已存在，请在原配置文件中修改");
        std::fs::create_dir_all(&directory)?;
        let config = Config {
            server_id: Uuid::new_v4().to_string(),
            api_key: format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
            caller_thread_id: caller,
            listen: vec!["127.0.0.1:4317".parse()?],
            app_tools_pipe: None,
        };
        std::fs::write(&config_path, serde_json::to_vec_pretty(&config)?)?;
        println!("配置已创建 {}", config_path.display());
        return Ok(());
    }
    let mut config: Config = serde_json::from_slice(
        &std::fs::read(&config_path).context("请先使用 --init=来源聊天ID 创建连接配置")?,
    )?;
    if !listen.is_empty() {
        config.listen = listen;
    }
    ensure!(!config.listen.is_empty(), "至少需要一个监听地址");
    ensure!(!config.api_key.is_empty(), "访问密钥不能为空");
    let state = Arc::new(AppState {
        tools: AppTools {
            caller_thread_id: config.caller_thread_id.clone(),
            pipe_path: config.app_tools_pipe.clone(),
        },
        ipc: Mutex::new(None),
        app_server: app_server::AppServerClient::discover().await?,
        outbox: Outbox::open(&directory.join("outbox.db"))?,
        queue: queue::Queue::open(&directory.join("queue.db"))?,
        events: events::Events::open(&directory.join("events.db"))?,
        send_locks: Mutex::new(HashMap::new()),
        workspace_directory: std::path::absolute(directory.join("workspaces"))?,
        context_directory: std::path::absolute(directory.join("contexts"))?,
        uploads: Arc::new(uploads::Uploads::open(&std::path::absolute(
            directory.join("uploads"),
        )?)?),
        reader: Arc::new(reader::Reader::default()),
        config,
    });
    let queue_worker = tokio::spawn(queue::run(Arc::clone(&state)));
    let event_worker = tokio::spawn(events::run(Arc::clone(&state)));
    let cors = CorsLayer::new()
        .allow_origin(
            [
                "http://localhost",
                "https://localhost",
                "http://127.0.0.1:5173",
            ]
            .map(|origin| origin.parse::<HeaderValue>().unwrap()),
        )
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);
    let api = Router::new()
        .route("/status", get(status))
        .route("/projects", get(projects))
        .route("/models", get(models))
        .route("/events", get(events::list))
        .route("/context", get(context::choices))
        .route("/files", get(browse_files))
        .route("/files/resolve", post(resolve_files))
        .route("/files/read", post(open_document))
        .route("/files/visualization", post(visualization::open))
        .route("/uploads", post(start_upload))
        .route("/uploads/{id}", get(upload_status))
        .route("/uploads/{id}/chunk", post(upload_chunk))
        .route("/uploads/{id}/finish", post(finish_upload))
        .route("/threads", get(threads).post(create_thread::create))
        .route("/threads/{id}/history", get(history))
        .route("/threads/{id}/reference", get(thread_reference))
        .route("/threads/{id}/settings", get(thread_settings))
        .route("/threads/{id}/speed", post(set_speed))
        .route(
            "/threads/{id}/approval",
            get(approval_settings).post(set_approval),
        )
        .route("/threads/{id}/skills", get(skills))
        .route("/threads/{id}/pin", get(pin_state).post(pin_thread))
        .route("/threads/{id}/title", post(rename_thread))
        .route("/threads/{id}/archive", post(archive_thread))
        .route("/threads/{id}/read", post(mark_thread_read))
        .route("/threads/{id}/state", get(organization::summary))
        .route("/threads/{id}/changes", get(organization::changes))
        .route(
            "/threads/{id}/delete-preview",
            get(organization::deletion_preview),
        )
        .route("/threads/{id}/delete", post(organization::delete))
        .route("/threads/{id}/stop", post(stop_thread))
        .route("/threads/{id}/respond", post(respond))
        .route("/threads/{id}/edit", post(edit))
        .route("/threads/{id}/live", get(live))
        .route("/threads/{id}/messages", post(send))
        .route("/threads/{id}/prediction", post(prediction::suggest))
        .route("/threads/{id}/queue", get(queue::list).post(queue::add))
        .route("/threads/{id}/native-queue", post(queue::change_native))
        .route("/threads/{id}/queue/{request_id}", post(queue::change))
        .route("/requests/{id}", get(receipt))
        .route("/requests/{id}/wake", post(wake_queued))
        .fallback(|| async { StatusCode::NOT_FOUND });
    // Versioned paths keep new clients from dispatching operations to pre-versioned services.
    let api = Router::new()
        .nest(concat!("/", env!("CARGO_PKG_VERSION")), api)
        .fallback(|| async {
            ApiError(
                StatusCode::PRECONDITION_FAILED,
                format!(
                    "电脑 Reach 服务版本为 {}，请同步更新手机 APK 和电脑服务。",
                    env!("CARGO_PKG_VERSION")
                ),
            )
        })
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            authorize,
        ))
        .layer(cors);
    let router = Router::new()
        .nest("/api", api)
        .route(
            "/reader/{id}/{*resource}",
            get(read_document).layer(
                tower_http::compression::CompressionLayer::new()
                    .gzip(true)
                    .compress_when(
                        |_: StatusCode,
                         _: axum::http::Version,
                         _: &HeaderMap,
                         extensions: &axum::http::Extensions| {
                            extensions
                                .get::<reader::Compressible>()
                                .is_some_and(|value| value.0)
                        },
                    ),
            ),
        )
        .route("/setup", get(setup))
        .fallback_service(ServeDir::new(web_directory))
        .with_state(Arc::clone(&state));
    let mut servers = tokio::task::JoinSet::new();
    for address in state.config.listen.iter().copied() {
        let service = router
            .clone()
            .into_make_service_with_connect_info::<SocketAddr>();
        servers.spawn(async move {
            let mut waiting = false;
            let listener = loop {
                match tokio::net::TcpListener::bind(address).await {
                    Ok(listener) => break listener,
                    Err(error) if error.kind() == std::io::ErrorKind::AddrNotAvailable => {
                        if !waiting {
                            eprintln!("一个监听地址尚未就绪，等待网卡恢复");
                            waiting = true;
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    }
                    Err(error) => return Err(error),
                }
            };
            println!("Codex Reach listening on http://{}", listener.local_addr()?);
            axum::serve(listener, service).await
        });
    }
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        result = servers.join_next() => { result.context("HTTP 服务已退出")??.context("HTTP 服务异常")?; }
    }
    queue_worker.abort();
    event_worker.abort();
    Ok(())
}
