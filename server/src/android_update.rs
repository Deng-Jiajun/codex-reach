use crate::AppState;
use anyhow::{Context, Result, ensure};
use axum::{Json, Router, http::StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs::File, io, path::Path, sync::Arc};
use tower_http::services::ServeFile;

const VERSION: &str = env!("CARGO_PKG_VERSION");

// Keep the installer outside web/. It is served under the same authorization
// middleware as /status, and only at the version packaged with this server.
pub fn versioned_routes(
    mut api: Router<Arc<AppState>>,
    directory: &Path,
) -> Result<Router<Arc<AppState>>> {
    let manifest: Value = serde_json::from_str(include_str!("../../package.json"))?;
    ensure!(manifest["version"] == VERSION, "Reach 双端版本不一致");
    let mut mismatch = json!({
        "error": format!("电脑 Reach 服务版本为 {VERSION}，请同步更新手机 APK 和电脑服务。"),
        "version": VERSION,
        "androidVersionCode": manifest["androidVersionCode"],
    });
    let apk = directory.join(format!("Codex-Reach-{VERSION}.apk"));
    if apk.is_file() {
        let mut file = File::open(&apk).context("无法读取配套 APK")?;
        let mut digest = Sha256::new();
        let bytes = io::copy(&mut file, &mut digest)?;
        ensure!(bytes > 0, "配套 APK 为空");
        mismatch["apk"] = json!({
            "bytes": bytes,
            "sha256": format!("{:x}", digest.finalize()),
        });
        api = api.route_service(
            "/android.apk",
            ServeFile::new_with_mime(apk, &"application/vnd.android.package-archive".parse()?),
        );
    }
    // A mismatched client learns how to get the matching APK, never how to
    // dispatch business operations using a different version.
    Ok(Router::new()
        .nest(concat!("/", env!("CARGO_PKG_VERSION")), api)
        .fallback(move || async move { (StatusCode::PRECONDITION_FAILED, Json(mismatch)) }))
}
