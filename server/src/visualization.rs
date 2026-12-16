use crate::{ApiError, files, reader};
use anyhow::{Context, Result, ensure};
use axum::Json;
use serde::Serialize;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const FRAGMENT_SLOT: &str = "<!--__INLINE_VISUALIZATION_FRAGMENT__-->";
const MAX_BYTES: u64 = 1_000_000;

#[derive(Serialize)]
pub struct Visualization {
    style: String,
    body: String,
}

pub async fn open(Json(input): Json<reader::Open>) -> Result<Json<Visualization>, ApiError> {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|path| path.join(".codex")))
        .context("找不到 Codex 目录")?;
    let result = tokio::task::spawn_blocking(move || read(&home, input))
        .await
        .map_err(anyhow::Error::from)??;
    Ok(Json(result))
}

fn assets(home: &Path) -> Result<PathBuf> {
    let cache = home.join("plugins/cache/openai-curated-remote/visualize");
    let missing = "未找到电脑上的 visualize 插件";
    let mut versions = Vec::new();
    for entry in fs::read_dir(cache).context(missing)? {
        let entry = entry?;
        let name = entry.file_name();
        let version = name
            .to_string_lossy()
            .split('.')
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>();
        if let Ok(version) = version
            && version.len() == 3
        {
            versions.push((version, entry.path()));
        }
    }
    let (_, latest) = versions.into_iter().max().context(missing)?;
    Ok(latest.join("skills/visualize/assets"))
}

fn read(home: &Path, input: reader::Open) -> Result<Visualization> {
    // A marker loads automatically. Keep it inside a visualization output directory
    // or the current workspace and never grant access to sibling resources.
    let path = files::absolute_path(&input.path)?;
    let roots = [
        Some(home.join("visualizations")),
        input.root.map(PathBuf::from),
    ];
    let root = roots
        .iter()
        .flatten()
        .find(|root| root.is_absolute() && path.starts_with(root))
        .context("可视化文件不在 Codex 可视化目录或当前工作目录内")?;
    let file = path.canonicalize().context("可视化文件不存在或无法读取")?;
    ensure!(
        file.starts_with(root.canonicalize()?)
            && file
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
            && file.is_file(),
        "可视化需要指定目录内的 HTML 文件"
    );
    let mut fragment = String::new();
    fs::File::open(file)?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut fragment)
        .context("无法以 UTF-8 读取可视化文件")?;
    ensure!(fragment.len() <= MAX_BYTES as usize, "可视化文件超过 1 MB");
    ensure!(!fragment.trim().is_empty(), "可视化文件为空");

    // The installed plugin supplies its CSS, tabs, carousel and icon initialization.
    let directory = assets(home)?;
    let style =
        fs::read_to_string(directory.join("visualize.css")).context("无法读取可视化样式")?;
    let kit = fs::read_to_string(directory.join("visualize.html")).context("无法读取可视化模板")?;
    ensure!(
        kit.contains(FRAGMENT_SLOT),
        "电脑上的可视化模板格式不受支持"
    );
    Ok(Visualization {
        style,
        body: kit.replacen(FRAGMENT_SLOT, &fragment, 1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn renders_codex_and_workspace_fragments_with_the_installed_kit() {
        let home = std::env::temp_dir().join(format!("reach-visualize-{}", Uuid::new_v4()));
        let cache = home.join("plugins/cache/openai-curated-remote/visualize");
        let assets = cache.join("1.10.0/skills/visualize/assets");
        fs::create_dir_all(cache.join("1.9.0")).unwrap();
        fs::create_dir_all(&assets).unwrap();
        fs::write(assets.join("visualize.css"), ".card{}").unwrap();
        fs::write(
            assets.join("visualize.html"),
            format!("{FRAGMENT_SLOT}<script>init()</script>"),
        )
        .unwrap();
        let workspace = home.join("project");
        let load = |path: &Path| {
            read(
                &home,
                reader::Open {
                    path: path.to_string_lossy().replace('\\', "/"),
                    root: Some(workspace.to_string_lossy().into_owned()),
                },
            )
        };
        for directory in [
            home.join("visualizations/2026/12/14/thread"),
            workspace.join("work"),
        ] {
            fs::create_dir_all(&directory).unwrap();
            let file = directory.join("分段 1.html");
            fs::write(&file, "<div>切换 & $1</div>").unwrap();
            let result = load(&file).unwrap();
            assert_eq!(result.style, ".card{}");
            assert_eq!(result.body, "<div>切换 & $1</div><script>init()</script>");
        }
        fs::write(home.join("outside.html"), "outside").unwrap();
        assert!(load(&workspace.join("../outside.html")).is_err());
        let text = workspace.join("notes.txt");
        fs::write(&text, "notes").unwrap();
        assert!(load(&text).is_err());
        let file = workspace.join("large.html");
        assert!(load(&file).is_err());
        fs::write(&file, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        assert!(load(&file).is_err());
        fs::write(&file, "ok").unwrap();
        fs::write(assets.join("visualize.html"), "invalid template").unwrap();
        assert!(load(&file).is_err());
        fs::remove_dir_all(home).unwrap();
    }
}
