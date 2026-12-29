use crate::{app_server::AppServerClient, desktop::AppTools, model};
use anyhow::Result;
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use tokio::{process::Command, time::timeout};

fn local(thread: &Value) -> bool {
    thread["kind"] == "codex" && thread["hostId"] == "local"
}

async fn sidebar_titles(process_id: Option<u32>) -> Option<Vec<String>> {
    let process_id = process_id?;
    let output = timeout(
        Duration::from_secs(5),
        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                include_str!("pinned-sidebar.ps1"),
            ])
            .env("REACH_DESKTOP_PID", process_id.to_string())
            .creation_flags(0x08000000)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

// For unnamed chats the sidebar strips Markdown and limits the preview to 80 UTF-16 units.
fn matches_title(thread: &Value, title: &str) -> bool {
    if let Some(name) = thread["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
    {
        return name.trim() == title;
    }
    let preview = model::request_preview(thread);
    let plain = preview
        .lines()
        .map(|line| {
            let line = line.trim_start();
            line.trim_start_matches('#')
                .strip_prefix(' ')
                .unwrap_or(line)
        })
        .collect::<Vec<_>>()
        .join(" ")
        .replace('`', "");
    let compact = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let units = compact.encode_utf16().take(81).collect::<Vec<_>>();
    if units.len() > 80 {
        let prefix = String::from_utf16_lossy(&units[..79]);
        title.strip_suffix('…') == Some(prefix.trim_end())
    } else {
        !compact.is_empty() && title == compact
    }
}

async fn find_local(server: &AppServerClient, title: &str) -> Option<Value> {
    // Search narrows the candidate set. Verify the complete label and
    // uniqueness across all pages before accepting a local ID.
    let term = title.trim_end_matches('…').split_whitespace().next()?;
    let mut cursor = Value::Null;
    let mut found = None;
    loop {
        let page = server
            .call(
                "thread/list",
                json!({
                    "archived":false, "currentAccountOnly":true, "modelProviders":[],
                    "useStateDbOnly":true, "searchTerm":term, "limit":100, "cursor":cursor
                }),
            )
            .await
            .ok()?;
        for row in page["data"].as_array()? {
            if matches_title(row, title) {
                if found.is_some() {
                    return None;
                }
                found = Some(json!({
                    "kind":"codex", "hostId":"local", "id":row["id"].as_str()?, "title":title,
                    "cwd":row["cwd"], "projectId":row["projectId"], "status":row["status"],
                    "updatedAt":row["updatedAt"], "isUnread":row["isUnread"]
                }));
            }
        }
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            return found;
        }
    }
}

async fn sidebar_pins<'a, F: Future<Output = Option<Value>> + Send>(
    titles: &'a [String],
    known: &[Value],
    lookup: impl Fn(&'a str) -> F,
) -> Option<Vec<Value>> {
    let mut pins = Vec::new();
    let mut seen = HashSet::new();
    for title in titles {
        if title.is_empty() || !seen.insert(title) {
            return None;
        }
        let mut matching = known
            .iter()
            .filter(|row| row["title"] == *title && row["title"] != row["id"]);
        if let Some(item) = matching.next() {
            if matching.next().is_some() {
                return None;
            }
            if local(item) {
                pins.push(item.clone());
            }
        } else {
            let mut item = lookup(title).await?;
            if let Some(pin) = known
                .iter()
                .find(|row| local(row) && row["id"] == item["id"])
            {
                item = pin.clone();
                item["title"] = json!(title);
            }
            pins.push(item);
        }
    }
    Some(pins)
}

#[derive(Default)]
pub struct Recent {
    pinned: Vec<Value>,
    threads: Vec<Value>,
}

pub async fn recent(tools: &AppTools, server: &AppServerClient, limit: usize) -> Result<Recent> {
    let (recent, process_id) = tools
        .call_with_process("list_threads", json!({"mode":"recent","limit":limit}))
        .await?;
    let titles = sidebar_titles(process_id).await;
    Ok(Recent::from_desktop(&recent, titles.as_deref(), |title| {
        find_local(server, title)
    })
    .await)
}

impl Recent {
    async fn from_desktop<'a, F: Future<Output = Option<Value>> + Send>(
        recent: &Value,
        titles: Option<&'a [String]>,
        lookup: impl Fn(&'a str) -> F,
    ) -> Self {
        // App Tools can omit locally visible pins. Use the desktop ordering
        // only when the whole section can be identified without guessing IDs.
        let known = recent["pinnedThreads"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let pinned = if let Some(titles) = titles
            && let Some(pins) = sidebar_pins(titles, known, lookup).await
        {
            pins
        } else {
            known.iter().filter(|item| local(item)).cloned().collect()
        };
        let threads = recent["threads"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| local(row))
            .cloned()
            .collect();
        Self { pinned, threads }
    }

    pub fn is_pinned(&self, id: &str) -> bool {
        self.pinned.iter().any(|row| row["id"] == id)
    }

    pub fn page(&self, history: &Value) -> Value {
        let ordinary = history["threads"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| local(row) && !self.is_pinned(row["id"].as_str().unwrap_or_default()));
        let mut threads = Vec::new();
        let pinned = self.pinned.iter().map(|row| (row, true));
        for (thread, is_pinned) in pinned.chain(ordinary.map(|row| (row, false))) {
            let current = self
                .threads
                .iter()
                .find(|item| item["id"] == thread["id"])
                .unwrap_or(thread);
            threads.push(json!({
                "id":thread["id"], "title":model::text(thread, "title"), "projectId":thread["projectId"],
                "cwd":thread["cwd"], "status":model::status(&current["status"]),
                "updatedAt":model::timestamp_seconds(&thread["updatedAt"]),
                "isUnread":current["isUnread"].as_bool().or_else(|| thread["isUnread"].as_bool()),
                "pinned":is_pinned
            }));
        }
        json!({"threads":threads, "nextCursor":history["nextCursor"]})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str, title: &str) -> Value {
        json!({"id":id,"title":title,"kind":"codex","hostId":"local",
            "status":"idle","cwd":"D:/Example","updatedAt":7})
    }

    #[tokio::test]
    async fn sidebar_order_flows_to_list_and_pin_state_including_pins_missing_from_tools() {
        let recent = json!({
            "pinnedThreads":[
                chat("a","最早置顶"),
                {"kind":"chatgpt","id":"web","title":"账号对话"},
                chat("b","b"),
                {"kind":"codex","hostId":"remote","id":"r","title":"远程对话"},
                chat("stale","已取消")
            ],
            "threads":[
                {"kind":"chatgpt","id":"c","status":"failed","isUnread":false},
                {"kind":"codex","hostId":"local","id":"c","status":"active","isUnread":true}
            ]
        });
        let labels =
            ["首条提问", "账号对话", "漏掉的对话", "远程对话", "最早置顶"].map(str::to_owned);
        let view = Recent::from_desktop(&recent, Some(&labels), |title| async move {
            match title {
                "首条提问" => Some(chat("b", title)),
                "漏掉的对话" => Some(chat("c", title)),
                _ => panic!("only unresolved titles should be looked up"),
            }
        })
        .await;
        assert!(view.is_pinned("c"));
        for id in ["web", "r", "stale", "ordinary"] {
            assert!(!view.is_pinned(id));
        }
        let page = view.page(&json!({
            "threads":[chat("c","旧标题"),chat("ordinary","普通"),chat("a","旧名"),
                {"kind":"chatgpt","id":"web"},{"kind":"codex","hostId":"remote","id":"r"}],
            "nextCursor":"next"
        }));
        let rows = page["threads"].as_array().unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["b", "c", "a", "ordinary"]
        );
        assert_eq!(rows[0]["title"], "首条提问");
        assert_eq!(rows[1]["title"], "漏掉的对话");
        assert_eq!(rows[1]["status"], "active");
        assert_eq!(rows[1]["isUnread"], true);
        assert!(rows[..3].iter().all(|row| row["pinned"] == true));
        assert_eq!(rows[3]["pinned"], false);
        assert_eq!(page["nextCursor"], "next");
    }

    #[test]
    fn unnamed_pins_match_the_complete_desktop_preview_including_its_ellipsis() {
        let preview = format!("# 标题\n\n## 详情\n`示例`  {}", "文".repeat(100));
        let row = json!({"name":null,"preview":preview});
        let title = format!("标题 详情 示例 {}…", "文".repeat(70));
        assert!(matches_title(&row, &title));
        assert!(!matches_title(&row, "标题 详情 示例"));
        assert!(!matches_title(
            &row,
            &format!("标题 详情 示例 {}末…", "文".repeat(69))
        ));
        assert!(matches_title(
            &json!({"preview":"😀".repeat(40)}),
            &"😀".repeat(40)
        ));
        assert!(!matches_title(
            &json!({"name":"正式名称","preview":"旧标题"}),
            "旧标题"
        ));
        assert!(matches_title(
            &json!({"name":"正式名称","preview":"旧标题"}),
            "正式名称"
        ));
    }

    #[tokio::test]
    async fn missing_or_ambiguous_sidebar_keeps_only_confirmed_local_pins() {
        let known = json!({"pinnedThreads":[chat("local","同名"),
            {"kind":"chatgpt","id":"web","title":"同名"}]});
        let duplicate = ["同名".to_owned()];
        let repeated = ["未核对".to_owned(), "未核对".to_owned()];
        let unknown = ["未核对".to_owned(), "无法识别".to_owned()];
        for labels in [
            None,
            Some(duplicate.as_slice()),
            Some(repeated.as_slice()),
            Some(unknown.as_slice()),
        ] {
            let view = Recent::from_desktop(&known, labels, |title| async move {
                (title == "未核对").then(|| chat("other", title))
            })
            .await;
            assert_eq!(view.pinned, vec![chat("local", "同名")]);
        }
        let empty = Recent::from_desktop(&known, Some(&[]), |_| async { None }).await;
        assert!(empty.pinned.is_empty());
    }

    #[test]
    fn pages_without_sidebar_data_never_import_pin_flags_from_history() {
        let page = Recent::default().page(&json!({"threads":[
            {"id":"x","kind":"codex","hostId":"local","title":"历史","pinned":true,"updatedAt":1700000000000u64}
        ]}));
        assert_eq!(page["threads"][0]["pinned"], false);
        assert_eq!(page["threads"][0]["updatedAt"], 1700000000.0);
    }
}
