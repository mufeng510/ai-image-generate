use chrono::{Local, Utc};
use serde::Deserialize;
use std::path::Component;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

use crate::db::get_connection;
use crate::models::{Account, DashboardStats, LogEntry, Project, Task, TaskFolder, TaskFolderDetail, TaskFolderImage, TaskFolderRound, TaskImage, TaskRound};
use crate::task_scheduler;
use crate::task_scheduler::Scheduler;

#[derive(Deserialize)]
pub struct TaskStartPayload {
    pub task_id: i64,
}

/** 确保 sidecar 已启动（供登录等非任务型命令使用） */
async fn manager_ensure_sidecar(app: &AppHandle, scheduler: &Scheduler) -> Result<(), String> {
    scheduler.start_sidecar(app).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_list() -> Result<Vec<Project>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT id, name, root_path, prompt_path, gen_params_json, created_at, updated_at FROM projects ORDER BY created_at DESC")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(Project {
                id: row.get(0)?,
                name: row.get(1)?,
                root_path: row.get(2)?,
                prompt_path: row.get(3)?,
                gen_params_json: row.get(4)?,
                created_at: row.get(5)?,
                updated_at: row.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_create(name: String) -> Result<Project, String> {
    let name = validate_project_folder_name(&name)?;
    // 使用设置页配置的「项目根目录」作为工作区，按项目名建同名文件夹
    let workspace = configured_workspace_root()?;
    let root = workspace.join(&name);
    if root.exists() {
        return Err(format!(
            "同名文件夹已存在：{}，请换一个项目名称",
            root.display()
        ));
    }
    let root_str = root.to_string_lossy().to_string();
    let conn = get_connection()?;
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM projects WHERE lower(root_path) = lower(?1)",
            [&root_str],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if exists > 0 {
        return Err("该目录已在项目列表中".to_string());
    }

    std::fs::create_dir_all(root.join("references"))
        .map_err(|e| format!("创建参考图目录失败：{}", e))?;
    std::fs::create_dir_all(root.join("output"))
        .map_err(|e| format!("创建输出目录失败：{}", e))?;

    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO projects (name, root_path, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
        rusqlite::params![name, root_str, now],
    )
    .map_err(|e| e.to_string())?;
    let last_id = conn.last_insert_rowid();
    Ok(Project {
        id: Some(last_id),
        name,
        root_path: root_str,
        prompt_path: None,
        gen_params_json: None,
        created_at: Some(now.clone()),
        updated_at: Some(now),
    })
}

/// 删除项目前的预览：数据库关联记录数量 + 磁盘目录是否存在。
#[derive(serde::Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDeletePreview {
    pub tasks: i64,
    pub rounds: i64,
    pub images: i64,
    pub pool_records: i64,
    pub logs: i64,
    pub notifications: i64,
    pub root_path: String,
    pub disk_exists: bool,
    pub disk_deleted: bool,
    pub disk_error: Option<String>,
}

/// 统计项目关联的各类记录（不修改数据库）。
fn project_dependents(conn: &rusqlite::Connection, id: i64) -> Result<ProjectDeletePreview, String> {
    let count = |sql: &str| -> Result<i64, String> {
        conn.query_row(sql, rusqlite::params![id], |row| row.get(0))
            .map_err(|e| e.to_string())
    };
    let root_path: String = conn
        .query_row("SELECT root_path FROM projects WHERE id = ?1", [id], |row| row.get(0))
        .map_err(|_| "项目不存在".to_string())?;
    let disk_exists = {
        let p = std::path::PathBuf::from(&root_path);
        p.is_dir()
    };
    Ok(ProjectDeletePreview {
        tasks: count("SELECT COUNT(*) FROM tasks WHERE project_id = ?1")?,
        rounds: count("SELECT COUNT(*) FROM task_rounds WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1)")?,
        images: count("SELECT COUNT(*) FROM task_images WHERE task_round_id IN (SELECT id FROM task_rounds WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1))")?,
        pool_records: count("SELECT COUNT(*) FROM image_pool_records WHERE project_id = ?1")?,
        logs: count("SELECT COUNT(*) FROM execution_logs WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1)")?,
        notifications: count("SELECT COUNT(*) FROM notifications WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1)")?,
        root_path,
        disk_exists,
        disk_deleted: false,
        disk_error: None,
    })
}

/// 在事务内按外键依赖顺序删除项目及其全部关联记录。
/// 解决「FOREIGN KEY constraint failed」：tasks / image_pool_records 引用 projects，
/// 单独 DELETE projects 会被 SQLite 拒绝；轮次/图片/日志/通知也必须一并清理。
fn delete_project_records(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
) -> Result<ProjectDeletePreview, String> {
    let preview = project_dependents(tx, id)?;
    tx.execute(
        "DELETE FROM live_photo_batch_images WHERE batch_id IN (SELECT id FROM live_photo_batches WHERE project_id = ?1)",
        rusqlite::params![id],
    ).map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM live_photo_batches WHERE project_id = ?1",
        rusqlite::params![id],
    ).map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM task_images WHERE task_round_id IN (SELECT id FROM task_rounds WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1))",
        rusqlite::params![id],
    ).map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM task_rounds WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1)",
        rusqlite::params![id],
    ).map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM execution_logs WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1)",
        rusqlite::params![id],
    ).map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM notifications WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1)",
        rusqlite::params![id],
    ).map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM tasks WHERE project_id = ?1", rusqlite::params![id])
        .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM image_pool_records WHERE project_id = ?1", rusqlite::params![id])
        .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM projects WHERE id = ?1", rusqlite::params![id])
        .map_err(|e| e.to_string())?;
    Ok(preview)
}

/// 删除项目（仅数据库，级联清理全部关联记录；不碰磁盘文件）。
#[tauri::command(rename_all = "snake_case")]
pub async fn project_delete(id: i64) -> Result<(), String> {
    let mut conn = get_connection().map_err(|e| e.to_string())?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    delete_project_records(&tx, id)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

/// 强制删除项目预览（供删除弹窗展示影响范围）。
#[tauri::command(rename_all = "snake_case")]
pub async fn project_delete_preview(id: i64) -> Result<ProjectDeletePreview, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    project_dependents(&conn, id)
}

/// 磁盘删除前的安全校验：只允许删除「像项目」的目录，且绝不能是工作区根目录本身。
fn validate_project_dir_for_deletion(
    raw: &std::path::Path,
    workspace: Option<&std::path::Path>,
) -> Result<std::path::PathBuf, String> {
    let root = std::fs::canonicalize(raw)
        .map_err(|e| format!("无法解析磁盘路径：{}，请手动处理：{}", e, raw.display()))?;
    let looks_like_project = ["references", "output", "prompt.txt"]
        .iter()
        .any(|name| root.join(name).exists());
    let name_ok = root
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| !n.is_empty())
        .unwrap_or(false);
    let workspace_canonical = workspace.and_then(|w| std::fs::canonicalize(w).ok());
    let not_workspace = workspace_canonical.as_ref().map(|w| root != *w).unwrap_or(true);
    if !looks_like_project || !name_ok || !not_workspace {
        return Err(format!(
            "该目录未通过安全检查（不是典型项目目录、或就是项目根目录），已仅清理数据库；请人工确认后手动删除：{}",
            root.display()
        ));
    }
    Ok(root)
}

/// 强制删除项目：级联清理数据库；可选永久删除磁盘项目文件夹（不进回收站）。
/// 磁盘删除前做保守校验，避免误删根目录/工作区根/非项目目录；校验不通过时仍完成数据库清理，
/// 并通过 disk_error 告知用户路径需人工处理。
#[tauri::command(rename_all = "snake_case")]
pub async fn project_force_delete(id: i64, remove_disk: bool) -> Result<ProjectDeletePreview, String> {
    let mut conn = get_connection().map_err(|e| e.to_string())?;
    let mut preview = {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let p = delete_project_records(&tx, id)?;
        tx.commit().map_err(|e| e.to_string())?;
        p
    };
    if remove_disk && preview.disk_exists {
        let raw = std::path::PathBuf::from(&preview.root_path);
        let workspace = configured_workspace_root().ok();
        match validate_project_dir_for_deletion(&raw, workspace.as_ref().map(|p| p.as_path())) {
            Ok(root) => match std::fs::remove_dir_all(&root) {
                Ok(()) => preview.disk_deleted = true,
                Err(e) => preview.disk_error = Some(format!(
                    "磁盘文件夹删除失败：{}，请手动处理：{}",
                    e,
                    root.display()
                )),
            },
            Err(e) => preview.disk_error = Some(e),
        }
    }
    Ok(preview)
}

/** 去掉 Windows canonicalize 产生的 `\\\\?\\` 前缀 */
fn display_path_buf(p: std::path::PathBuf) -> std::path::PathBuf {
    #[cfg(target_os = "windows")]
    {
        let text = p.to_string_lossy().to_string();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return std::path::PathBuf::from(format!(r"\\{}", rest));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return std::path::PathBuf::from(rest);
        }
    }
    p
}

/** 校验项目根目录存在且是目录，返回去掉 Windows `\\\\?\\` 前缀的路径 */
fn normalize_project_root(root_path: &str) -> Result<std::path::PathBuf, String> {
    let trimmed = root_path.trim();
    if trimmed.is_empty() {
        return Err("项目根目录不能为空".to_string());
    }
    let raw = std::path::PathBuf::from(trimmed);
    if !raw.exists() {
        return Err(format!("目录不存在：{}", raw.display()));
    }
    if !raw.is_dir() {
        return Err(format!("不是目录：{}", raw.display()));
    }
    let canonical = raw
        .canonicalize()
        .map_err(|e| format!("无法解析目录：{}", e))?;
    Ok(display_path_buf(canonical))
}

/** 校验项目名称可作为工作区下的单个文件夹名。 */
fn validate_project_folder_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("项目名称不能为空".to_string());
    }
    if trimmed == "." || trimmed == ".." {
        return Err("项目名称不能为 . 或 ..".to_string());
    }
    if trimmed.chars().any(|c| c == '/' || c == '\\') {
        return Err("项目名称不能包含路径分隔符".to_string());
    }
    if trimmed.ends_with('.') {
        return Err("项目名称不能以点结尾".to_string());
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err("项目名称包含非法字符".to_string());
    }
    let base = trimmed.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved_device = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit()
            && base.as_bytes()[3] != b'0');
    if reserved_device {
        return Err("项目名称是系统保留名称".to_string());
    }
    Ok(trimmed.to_string())
}

/** 读取设置页配置的「项目根目录」，并要求其存在且是目录。 */
fn configured_workspace_root() -> Result<std::path::PathBuf, String> {
    let conn = get_connection()?;
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM app_settings WHERE key = 'project_root'",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    let raw = raw
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| "请先在设置页配置项目根目录".to_string())?;
    normalize_project_root(&raw)
}

/** 导入候选项：配置的工作区根目录下的子文件夹。 */
#[derive(serde::Serialize)]
pub struct ProjectImportCandidate {
    pub name: String,
    pub path: String,
}

/** 列出工作区根目录下可导入的子文件夹（已在项目列表中的排除）。 */
#[tauri::command(rename_all = "snake_case")]
pub async fn project_import_candidates() -> Result<Vec<ProjectImportCandidate>, String> {
    let workspace = configured_workspace_root()?;
    let conn = get_connection()?;
    let mut imported = std::collections::HashSet::new();
    let mut stmt = conn
        .prepare("SELECT root_path FROM projects")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    for row in rows {
        if let Ok(path) = row {
            imported.insert(path.to_lowercase());
        }
    }

    let mut candidates = Vec::new();
    let entries =
        std::fs::read_dir(&workspace).map_err(|e| format!("读取项目根目录失败：{}", e))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取子目录失败：{}", e))?;
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let path = match entry.path().canonicalize() {
            Ok(p) => display_path_buf(p),
            Err(_) => entry.path(),
        };
        let path_str = path.to_string_lossy().to_string();
        if imported.contains(&path_str.to_lowercase()) {
            continue;
        }
        candidates.push(ProjectImportCandidate {
            name,
            path: path_str,
        });
    }
    candidates.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(candidates)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_import(name: Option<String>, root_path: String) -> Result<Project, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let root = normalize_project_root(&root_path)?;
    // 只允许导入设置页配置的工作区内的文件夹
    let workspace = configured_workspace_root()?;
    if root == workspace || !root.starts_with(&workspace) {
        return Err("只能导入项目根目录下的文件夹".to_string());
    }
    let root_str = root.to_string_lossy().to_string();

    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM projects WHERE lower(root_path) = lower(?1)",
            [&root_str],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if exists > 0 {
        return Err("该目录已在项目列表中".to_string());
    }

    let project_name = name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .or_else(|| root.file_name().map(|n| n.to_string_lossy().to_string()))
        .ok_or_else(|| "无法推断项目名称，请手动填写".to_string())?;

    // 只补齐缺失目录，不覆盖已有内容
    std::fs::create_dir_all(root.join("references")).map_err(|e| format!("创建参考图目录失败：{}", e))?;
    std::fs::create_dir_all(root.join("output")).map_err(|e| format!("创建输出目录失败：{}", e))?;

    let prompt_path = {
        let p = root.join("prompt.txt");
        if p.is_file() {
            Some(p.to_string_lossy().to_string())
        } else {
            None
        }
    };

    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO projects (name, root_path, prompt_path, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
        rusqlite::params![project_name, root_str, prompt_path, now],
    )
    .map_err(|e| e.to_string())?;
    let last_id = conn.last_insert_rowid();
    Ok(Project {
        id: Some(last_id),
        name: project_name,
        root_path: root_str,
        prompt_path,
        gen_params_json: None,
        created_at: Some(now.clone()),
        updated_at: Some(now),
    })
}

/// 把绝对路径的旧前缀替换为新前缀（按目录边界匹配，大小写不敏感）。
fn rewrite_path_prefix(path: &str, old: &str, new: &str) -> Option<String> {
    if path.len() < old.len() {
        return None;
    }
    let (prefix, rest) = path.split_at(old.len());
    if !prefix.eq_ignore_ascii_case(old) {
        return None;
    }
    if !(rest.is_empty() || rest.starts_with('\\') || rest.starts_with('/')) {
        return None;
    }
    Some(format!("{}{}", new, rest))
}

/// 批量改写某张表 id + 路径列中指向旧项目目录的绝对路径。
fn rewrite_path_column(
    tx: &rusqlite::Transaction<'_>,
    table: &str,
    column: &str,
    old: &str,
    new: &str,
) -> Result<(), String> {
    let select_sql = format!("SELECT id, {} FROM {} WHERE {} IS NOT NULL", column, table, column);
    let mut select = tx.prepare(&select_sql).map_err(|e| e.to_string())?;
    let rows: Vec<(i64, String)> = select
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok())
        .collect();
    drop(select);
    let update_sql = format!("UPDATE {} SET {} = ?1 WHERE id = ?2", table, column);
    let mut update = tx.prepare(&update_sql).map_err(|e| e.to_string())?;
    for (id, path) in rows {
        if let Some(next) = rewrite_path_prefix(&path, old, new) {
            update
                .execute(rusqlite::params![next, id])
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_rename(id: i64, name: String) -> Result<Project, String> {
    let name = validate_project_folder_name(&name)?;
    let mut conn = get_connection()?;

    let old_root_str: String = conn
        .query_row("SELECT root_path FROM projects WHERE id = ?1", [id], |row| row.get(0))
        .map_err(|_| "项目不存在".to_string())?;
    let old_root = std::path::PathBuf::from(&old_root_str);
    if !old_root.is_dir() {
        return Err(format!("项目目录不存在或不可访问：{}", old_root_str));
    }

    // 运行中的任务持有旧路径，改名会让它们失效
    let unfinished: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM tasks WHERE project_id = ?1 AND status NOT IN ('completed','failed','cancelled')",
            [id],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if unfinished > 0 {
        return Err(format!("该项目有 {} 个未结束任务，请先完成或取消后再重命名", unfinished));
    }

    let parent = old_root
        .parent()
        .ok_or_else(|| "无法确定项目目录的父目录".to_string())?;
    let new_root = parent.join(&name);
    let new_root_str = new_root.to_string_lossy().to_string();
    let same_root = new_root == old_root;

    if !same_root {
        if new_root.exists() {
            return Err(format!("目标文件夹已存在：{}，请换一个名称", new_root.display()));
        }
        let conflict: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM projects WHERE lower(root_path) = lower(?1) AND id <> ?2",
                rusqlite::params![new_root_str, id],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if conflict > 0 {
            return Err("目标目录已属于其他项目".to_string());
        }
        std::fs::rename(&old_root, &new_root)
            .map_err(|e| format!("重命名项目文件夹失败：{}", e))?;
    }

    let now = Utc::now().to_rfc3339();
    let db_result = (|| -> Result<(), String> {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE projects SET name = ?1, root_path = ?2, updated_at = ?3 WHERE id = ?4",
            rusqlite::params![name, new_root_str, now, id],
        )
        .map_err(|e| e.to_string())?;
        if !same_root {
            rewrite_path_column(&tx, "projects", "prompt_path", &old_root_str, &new_root_str)?;
            rewrite_path_column(&tx, "task_rounds", "output_dir", &old_root_str, &new_root_str)?;
            rewrite_path_column(&tx, "task_images", "saved_path", &old_root_str, &new_root_str)?;
            rewrite_path_column(&tx, "image_pool_records", "image_path", &old_root_str, &new_root_str)?;
            rewrite_path_column(&tx, "live_photo_batches", "input_dir", &old_root_str, &new_root_str)?;
            rewrite_path_column(&tx, "live_photo_batches", "output_dir", &old_root_str, &new_root_str)?;
            rewrite_path_column(&tx, "live_photo_batch_images", "source_path", &old_root_str, &new_root_str)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    })();

    if let Err(e) = db_result {
        // 数据库失败时回滚文件夹改名，避免磁盘与记录不一致
        if !same_root && new_root.exists() && !old_root.exists() {
            let _ = std::fs::rename(&new_root, &old_root);
        }
        return Err(e);
    }

    conn.query_row(
        "SELECT id, name, root_path, prompt_path, gen_params_json, created_at, updated_at FROM projects WHERE id = ?1",
        [id],
        |row| {
            Ok(Project {
                id: row.get(0)?,
                name: row.get(1)?,
                root_path: row.get(2)?,
                prompt_path: row.get(3)?,
                gen_params_json: row.get(4)?,
                created_at: row.get(5)?,
                updated_at: row.get(6)?,
            })
        },
    )
    .map_err(|e| e.to_string())
}

/** 读取项目根目录，并要求目录仍然存在 */
pub(crate) fn project_root_by_id(id: i64) -> Result<std::path::PathBuf, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let root_path: String = conn
        .query_row("SELECT root_path FROM projects WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .map_err(|_| "项目不存在".to_string())?;
    let root = std::path::PathBuf::from(&root_path);
    if !root.is_dir() {
        return Err(format!("项目目录不存在或不可访问：{}", root_path));
    }
    Ok(root)
}

pub(crate) fn open_in_file_manager(path: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    };
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("打开目录失败：{}", e))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_open_folder(id: i64) -> Result<(), String> {
    let root = project_root_by_id(id)?;
    open_in_file_manager(&root)
}

/// 打开项目的 references（参考图根目录）；目录缺失时自动创建。
#[tauri::command(rename_all = "snake_case")]
pub async fn project_open_references_folder(id: i64) -> Result<(), String> {
    let root = project_root_by_id(id)?;
    let refs = ensure_references(&root)?;
    open_in_file_manager(&refs)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_prompt_get(id: i64) -> Result<String, String> {
    let root = project_root_by_id(id)?;
    let conn = get_connection().map_err(|e| e.to_string())?;
    let stored: Option<String> = conn
        .query_row("SELECT prompt_path FROM projects WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .map_err(|e| e.to_string())?;

    let mut candidates = vec![root.join("prompt.txt")];
    if let Some(p) = stored {
        let p = std::path::PathBuf::from(p);
        if p != root.join("prompt.txt") {
            candidates.push(p);
        }
    }
    for candidate in candidates {
        if candidate.is_file() {
            let bytes = std::fs::read(&candidate).map_err(|e| format!("读取提示词失败：{}", e))?;
            return Ok(String::from_utf8_lossy(&bytes).to_string());
        }
    }
    Ok(String::new())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_gen_params_get(id: i64) -> Result<crate::models::GenParams, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let json: Option<String> = conn
        .query_row("SELECT gen_params_json FROM projects WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .map_err(|_| "项目不存在".to_string())?;
    Ok(persisted_gen_params(json))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_gen_params_set(id: i64, params: crate::models::GenParams) -> Result<crate::models::GenParams, String> {
    let validated = validate_gen_params(&params)?;
    let json = serde_json::to_string(&validated).map_err(|e| e.to_string())?;
    let conn = get_connection().map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    let affected = conn
        .execute(
            "UPDATE projects SET gen_params_json = ?1, updated_at = ?2 WHERE id = ?3",
            rusqlite::params![json, now, id],
        )
        .map_err(|e| e.to_string())?;
    if affected == 0 {
        return Err("项目不存在".to_string());
    }
    Ok(validated)
}

/** 预期生成张数合法范围（豆包单次生成数量级有限；0/空 = 未设置） */
fn normalize_expected_images(value: i64) -> Result<i64, String> {
    if !(1..=20).contains(&value) {
        return Err("预期生成张数必须在 1-20 之间".to_string());
    }
    Ok(value)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_expected_images_get(id: i64) -> Result<Option<i64>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    conn.query_row(
        "SELECT expected_images_per_round FROM projects WHERE id = ?1",
        [id],
        |row| row.get::<_, Option<i64>>(0),
    )
    .map_err(|_| "项目不存在".to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_expected_images_set(id: i64, value: Option<i64>) -> Result<Option<i64>, String> {
    let normalized = match value {
        Some(v) => Some(normalize_expected_images(v)?),
        None => None,
    };
    let conn = get_connection().map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    let affected = conn
        .execute(
            "UPDATE projects SET expected_images_per_round = ?1, updated_at = ?2 WHERE id = ?3",
            rusqlite::params![normalized, now, id],
        )
        .map_err(|e| e.to_string())?;
    if affected == 0 {
        return Err("项目不存在".to_string());
    }
    Ok(normalized)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_reference_images_get(id: i64) -> Result<Option<i64>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    conn.query_row(
        "SELECT reference_images_per_round FROM projects WHERE id = ?1",
        [id],
        |row| row.get::<_, Option<i64>>(0),
    )
    .map_err(|_| "项目不存在".to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_reference_images_set(id: i64, value: Option<i64>) -> Result<Option<i64>, String> {
    let normalized = match value {
        Some(v) => Some(normalize_expected_images(v)?),
        None => None,
    };
    let conn = get_connection().map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    let affected = conn
        .execute(
            "UPDATE projects SET reference_images_per_round = ?1, updated_at = ?2 WHERE id = ?3",
            rusqlite::params![normalized, now, id],
        )
        .map_err(|e| e.to_string())?;
    if affected == 0 {
        return Err("项目不存在".to_string());
    }
    Ok(normalized)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_prompt_set(id: i64, content: String) -> Result<(), String> {
    let root = project_root_by_id(id)?;
    std::fs::create_dir_all(&root).map_err(|e| format!("创建项目目录失败：{}", e))?;
    let prompt_path = root.join("prompt.txt");
    std::fs::write(&prompt_path, content.as_bytes())
        .map_err(|e| format!("写入 prompt.txt 失败：{}", e))?;
    let conn = get_connection().map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE projects SET prompt_path = ?1, updated_at = ?2 WHERE id = ?3",
        rusqlite::params![prompt_path.to_string_lossy().to_string(), now, id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/** 图像生成参数合法值（经真实 Doubao 页面验证） */
pub const GEN_MODELS: &[&str] = &[
    "Seedream 5.0 Pro",
    "Seedream 5.0 Flash",
    "Seedream 4.5",
    "Seedream 4.0",
];
pub const GEN_RATIOS: &[&str] = &[
    "自动", "9:16", "2:3", "3:4", "1:1", "4:3", "3:2", "16:9",
];
pub const GEN_STYLES: &[&str] = &[
    "人像摄影", "电影写真", "中国风", "动漫", "3D渲染", "赛博朋克", "CG 动画", "水墨画", "油画", "古典", "水彩画", "卡通",
    "平面插画", "风景", "港风动漫", "像素风格", "荧光绘画", "彩铅画", "手办", "儿童绘画", "抽象", "锐笔插画", "二次元",
    "油墨印刷", "版画", "莫奈", "毕加索", "伦勃朗", "马蒂斯", "巴洛克", "复古动漫", "绘本",
];

pub(crate) fn validate_gen_params(p: &crate::models::GenParams) -> Result<crate::models::GenParams, String> {
    let ok = |v: &Option<String>, allow: &[&str], name: &str| -> Result<Option<String>, String> {
        match v {
            Some(s) => {
                let s = s.trim();
                if s.is_empty() {
                    Ok(None)
                } else if allow.contains(&s) {
                    Ok(Some(s.to_string()))
                } else {
                    Err(format!("{} 值 `{}` 不在已验证的枚举列表中", name, s))
                }
            }
            None => Ok(None),
        }
    };
    Ok(crate::models::GenParams {
        model: ok(&p.model, GEN_MODELS, "模型")?,
        ratio: ok(&p.ratio, GEN_RATIOS, "比例")?,
        style: ok(&p.style, GEN_STYLES, "风格")?,
    })
}

fn persisted_gen_params(json: Option<String>) -> crate::models::GenParams {
    #[derive(Deserialize)]
    struct GenParamsWire {
        model: Option<String>,
        ratio: Option<String>,
        style: Option<String>,
    }
    match json.ok_or(())
        .and_then(|s| serde_json::from_str::<GenParamsWire>(&s).map_err(|_| ()))
    {
        Ok(w) => crate::models::GenParams {
            model: w.model,
            ratio: w.ratio,
            style: w.style,
        },
        Err(_) => crate::models::GenParams {
            model: None,
            ratio: None,
            style: None,
        },
    }
}

pub(crate) fn is_supported_image(path: &std::path::Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            let ext = ext.to_ascii_lowercase();
            ext == "jpg" || ext == "jpeg" || ext == "png" || ext == "webp"
        }
        None => false,
    }
}

/** 递归统计 references 下每个“直接包含图片”的子目录。
 *  只支持子目录：references 根目录的图片不作为抽取单元，单独计入 root_images
 *  （total_images 仍包含根目录图片，保持参考图页总数与实际文件一致）。 */
pub(crate) fn scan_reference_stats(root: &std::path::Path) -> crate::models::ProjectReferenceStats {
    use crate::models::{ProjectReferenceStats, ReferenceFolder};

    let references_root = root.join("references");
    let mut folders: Vec<ReferenceFolder> = Vec::new();
    let mut total_images: i64 = 0;
    let mut root_images: i64 = 0;

    fn walk(
        dir: &std::path::Path,
        references_root: &std::path::Path,
        folders: &mut Vec<ReferenceFolder>,
        total_images: &mut i64,
        root_images: &mut i64,
    ) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return, // 无权限或已被删除，跳过
        };
        let mut direct_images = 0i64;
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            if file_type.is_dir() {
                subdirs.push(path);
            } else if file_type.is_file() && is_supported_image(&path) {
                direct_images += 1;
            }
        }
        let is_root = dir == references_root;
        if direct_images > 0 {
            *total_images += direct_images;
            if is_root {
                // 根目录图片不参与生成/组装；只计数供前端提示
                *root_images += direct_images;
            } else {
                let relative_path = dir
                    .strip_prefix(references_root)
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|_| dir.to_string_lossy().to_string());
                folders.push(ReferenceFolder {
                    relative_path,
                    path: dir.to_string_lossy().to_string(),
                    image_count: direct_images,
                });
            }
        }
        for sub in subdirs {
            walk(&sub, references_root, folders, total_images, root_images);
        }
    }

    if references_root.is_dir() {
        walk(
            &references_root,
            &references_root,
            &mut folders,
            &mut total_images,
            &mut root_images,
        );
    }
    folders.sort_by(|a, b| a.relative_path.to_lowercase().cmp(&b.relative_path.to_lowercase()));

    ProjectReferenceStats {
        references_root: references_root.to_string_lossy().to_string(),
        total_images,
        root_images,
        folder_count: folders.len() as i64,
        folders,
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_reference_stats(id: i64) -> Result<crate::models::ProjectReferenceStats, String> {
    let root = project_root_by_id(id)?;
    Ok(scan_reference_stats(&root))
}

/** 项目生成历史：最近任务及成功图片数（按 create 时间倒序） */
#[tauri::command(rename_all = "snake_case")]
pub async fn project_task_history(id: i64, limit: Option<i64>) -> Result<Vec<crate::models::ProjectHistoryItem>, String> {
    use crate::models::ProjectHistoryItem;
    let conn = get_connection().map_err(|e| e.to_string())?;
    let limit = limit.unwrap_or(20).clamp(1, 200);
    let mut stmt = conn
        .prepare(
            "SELECT t.id, t.name, t.status, COALESCE(t.total_rounds, 0), COALESCE(t.current_round, 0),
                    (SELECT COUNT(*) FROM task_images ti
                       JOIN task_rounds tr ON ti.task_round_id = tr.id
                      WHERE tr.task_id = t.id AND ti.download_status = 'verified'),
                    t.created_at, t.completed_at
               FROM tasks t
              WHERE t.project_id = ?1
              ORDER BY t.created_at DESC
              LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![id, limit], |row| {
            Ok(ProjectHistoryItem {
                task_id: row.get(0)?,
                name: row.get(1)?,
                status: row.get(2)?,
                total_rounds: row.get(3)?,
                current_round: row.get(4)?,
                success_images: row.get(5)?,
                created_at: row.get(6)?,
                completed_at: row.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

// ===== 参考图文件管理 =====

/** 校验 references 内的相对子目录，拒绝绝对路径与 `..` */
fn safe_subfolder(rel: &str) -> Result<std::path::PathBuf, String> {
    use std::path::{Component, PathBuf};
    let input = rel.trim();
    if input.is_empty() {
        return Ok(PathBuf::new());
    }
    let mut out = PathBuf::new();
    for part in std::path::Path::new(input).components() {
        match part {
            Component::Normal(c) => out.push(c),
            Component::CurDir => {}
            _ => return Err(format!("子目录 `{}` 不合法（不允许上级或根目录）", rel)),
        }
    }
    Ok(out)
}

/** 目标已存在时追加 " (n)"；全部占用则返回 None（由调用方报错，避免覆盖） */
pub(crate) fn unique_destination(dest: &std::path::Path) -> Option<std::path::PathBuf> {
    let exists = |p: &std::path::Path| p.symlink_metadata().is_ok();
    if !exists(dest) {
        return Some(dest.to_path_buf());
    }
    let parent = dest.parent().unwrap_or(std::path::Path::new("."));
    let stem = dest
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "image".to_string());
    let ext = dest
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for index in 2..1000 {
        let candidate = parent.join(format!("{} ({}){}", stem, index, ext));
        if !exists(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

/** 流式计算 SHA-256，避免大图整文件读入内存 */
fn sha256_file(path: &std::path::Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| format!("打开文件失败：{}", e))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("读取文件失败：{}", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub(crate) fn canonical_references(root: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let refs = root.join("references");
    refs.canonicalize()
        .map_err(|e| format!("参考图目录不存在：{}（{}）", refs.display(), e))
}

/** 校验 references 目录存在；缺失时创建（位于项目根目录下，安全） */
pub(crate) fn ensure_references(root: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let refs = root.join("references");
    std::fs::create_dir_all(&refs).map_err(|e| format!("创建参考图目录失败：{}", e))?;
    canonical_references(root)
}

/** 定位 base 内已存在的路径；越界或不存在则报错 */
pub(crate) fn ensure_within(base: &std::path::Path, candidate: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let canonical = candidate
        .canonicalize()
        .map_err(|e| format!("路径不存在：{}（{}）", candidate.display(), e))?;
    if !canonical.starts_with(base) {
        return Err("路径不在项目参考图目录内".to_string());
    }
    Ok(canonical)
}

/** 为 base 内（可能尚不存在的）相对子目录计算最终路径；先校验最深已存在祖先再拼接，避免 junction 逃逸 */
pub(crate) fn ensure_destination_within(
    base: &std::path::Path,
    rel: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let mut existing = base.join(rel);
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let name = existing.file_name().map(|s| s.to_os_string());
        match name {
            Some(n) => tail.push(n),
            None => return Err(format!("路径无效：{}", base.join(rel).display())),
        }
        if !existing.pop() {
            return Err(format!("路径无效：{}", base.join(rel).display()));
        }
    }
    let mut prefix = ensure_within(base, &existing)?;
    for part in tail.iter().rev() {
        prefix.push(part);
    }
    Ok(prefix)
}

/** 定位 references 目录内的文件；越界或不存在则返回错误 */
fn resolve_ref_path(id: i64, path: &str) -> Result<std::path::PathBuf, String> {
    let root = project_root_by_id(id)?;
    let base = canonical_references(&root)?;
    ensure_within(&base, std::path::Path::new(path))
}

pub(crate) fn relative_under(base: &std::path::Path, target: &std::path::Path) -> String {
    target
        .strip_prefix(base)
        .map(|rel| {
            if rel.as_os_str().is_empty() {
                return ".".to_string();
            }
            rel.to_string_lossy().replace('\\', "/")
        })
        .unwrap_or_else(|_| target.to_string_lossy().replace('\\', "/"))
}

pub(crate) fn modified_rfc3339(metadata: &std::fs::Metadata) -> Option<String> {
    metadata
        .modified()
        .ok()
        .map(chrono::DateTime::<Utc>::from)
        .map(|t| t.to_rfc3339())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_ref_list(id: i64) -> Result<Vec<crate::models::ReferenceItem>, String> {
    use crate::models::ReferenceItem;

    let root = project_root_by_id(id)?;
    let refs = root.join("references");
    if !refs.is_dir() {
        return Ok(Vec::new());
    }
    let base = canonical_references(&root)?;

    fn walk(
        dir: &std::path::Path,
        base: &std::path::Path,
        out: &mut Vec<ReferenceItem>,
    ) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            if file_type.is_dir() {
                walk(&path, base, out);
                continue;
            }
            if !file_type.is_file() || !is_supported_image(&path) {
                continue;
            }
            let metadata = match std::fs::metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let relative = relative_under(base, &path);
            let folder = relative
                .rfind('/')
                .map(|idx| relative[..idx].to_string())
                .unwrap_or_else(|| ".".to_string());
            out.push(ReferenceItem {
                name: path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                path: display_path_buf(path).to_string_lossy().to_string(),
                relative_path: relative,
                folder,
                size: metadata.len() as i64,
                modified: modified_rfc3339(&metadata),
            });
        }
    }

    let mut items = Vec::new();
    walk(&base, &base, &mut items);
    items.sort_by(|a, b| a.relative_path.to_lowercase().cmp(&b.relative_path.to_lowercase()));
    Ok(items)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_ref_add(
    id: i64,
    source_paths: Vec<String>,
    subfolder: Option<String>,
) -> Result<serde_json::Value, String> {
    let root = project_root_by_id(id)?;
    let base = ensure_references(&root)?;
    // 只支持子目录：references 根目录不再接收图片
    let rel = safe_subfolder(&subfolder.unwrap_or_default())?;
    if rel.as_os_str().is_empty() {
        return Err("必须指定 references 子目录（根目录不再支持）".to_string());
    }
    let dest_dir = ensure_destination_within(&base, &rel)?;
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("创建子目录失败：{}", e))?;

    let mut added = 0i64;
    let mut skipped: Vec<String> = Vec::new();
    for source in source_paths {
        let src_path = std::path::PathBuf::from(&source);
        if !src_path.is_file() || !is_supported_image(&src_path) {
            skipped.push(format!("{}：不是支持的图片（jpg/jpeg/png/webp）", source));
            continue;
        }
        let file_name = match src_path.file_name() {
            Some(n) => n.to_os_string(),
            None => {
                skipped.push(format!("{}：无法获取文件名", source));
                continue;
            }
        };
        // 去重前先做 junction/symlink 规避：目标路径全部经过 symlink_metadata 判定
        let dest = match unique_destination(&dest_dir.join(&file_name)) {
            Some(d) => d,
            None => {
                skipped.push(format!("{}：同名文件过多，请重命名后重试", source));
                continue;
            }
        };
        match std::fs::copy(&src_path, &dest) {
            Ok(_) => added += 1,
            Err(e) => skipped.push(format!("{}：{}", source, e)),
        }
    }
    Ok(serde_json::json!({ "added": added, "skipped": skipped }))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_ref_delete(id: i64, path: String) -> Result<(), String> {
    let target = resolve_ref_path(id, &path)?;
    if !target.is_file() {
        return Err("只能删除单个图片文件".to_string());
    }
    std::fs::remove_file(&target).map_err(|e| format!("删除失败：{}", e))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_ref_create_folder(id: i64, subfolder: String) -> Result<(), String> {
    let rel = safe_subfolder(&subfolder)?;
    if rel.as_os_str().is_empty() {
        return Err("子目录名不能为空".to_string());
    }
    let root = project_root_by_id(id)?;
    let base = ensure_references(&root)?;
    let target = ensure_destination_within(&base, &rel)?;
    std::fs::create_dir_all(&target).map_err(|e| format!("创建子目录失败：{}", e))?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_ref_detail(id: i64, path: String) -> Result<crate::models::ReferenceDetail, String> {
    use crate::models::ReferenceDetail;

    let root = project_root_by_id(id)?;
    let base = canonical_references(&root)?;
    let target = ensure_within(&base, std::path::Path::new(&path))?;
    if !target.is_file() {
        return Err("路径不是文件".to_string());
    }
    let metadata = std::fs::metadata(&target).map_err(|e| format!("读取文件信息失败：{}", e))?;
    let relative_path = relative_under(&base, &target);
    Ok(ReferenceDetail {
        name: target
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        path: display_path_buf(target.clone()).to_string_lossy().to_string(),
        relative_path,
        size: metadata.len() as i64,
        modified: modified_rfc3339(&metadata),
        sha256: sha256_file(&target)?,
    })
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_ref_reveal(id: i64, path: String) -> Result<(), String> {
    let target = display_path_buf(resolve_ref_path(id, &path)?);
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", target.display()))
            .spawn()
            .map_err(|e| format!("打开资源管理器失败：{}", e))?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("打开 Finder 失败：{}", e))?;
        return Ok(());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let parent = target.parent().unwrap_or(&target);
        return open_in_file_manager(parent);
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_ref_open(id: i64, path: String) -> Result<(), String> {
    let target = display_path_buf(resolve_ref_path(id, &path)?);
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("rundll32.exe")
            .arg("url.dll,FileProtocolHandler")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("打开图片失败：{}", e))?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("打开图片失败：{}", e))?;
        return Ok(());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("打开图片失败：{}", e))?;
        return Ok(());
    }
}

// ===== 小红书笔记图导入 =====

/// 从文件名提取小红书页号与标签：页号取文件名中最后一个纯数字段（`001_<笔记id>_01_封面` / `<id>-02`），
/// 只接受 1..=99，防止把 IMG_1234 这类普通图片名误认成页号。
/// 标签取从页号段起的原文（各段按空白取首词、用 `_` 连接）：
/// `001_<id>_01_封面` → `01_封面`，`001_<id>_01` → `01`；页号不在标签里写死。
fn parse_xhs_page_label(file_name: &str) -> Option<(u32, String)> {
    let stem = std::path::Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if stem.is_empty() {
        return None;
    }
    let segments: Vec<&str> = stem
        .split(|c: char| c == '_' || c == '-')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let mut page = 0u32;
    let mut page_idx = None;
    for (i, seg) in segments.iter().enumerate().rev() {
        if seg.is_empty() || !seg.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        match seg.parse::<u32>() {
            Ok(n) if (1..=99).contains(&n) => {
                page = n;
                page_idx = Some(i);
                break;
            }
            _ => {}
        }
    }
    let idx = page_idx?;
    // 从页号段起取原文（含页号本身），重名副本如 "封面 (2)" 只取首词
    let label_parts: Vec<String> = segments[idx..]
        .iter()
        .map(|s| s.split_whitespace().next().unwrap_or("").to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if label_parts.is_empty() {
        return None;
    }
    Some((page, label_parts.join("_")))
}

/// (页号, 标签) → 目标文件夹名，如 (1, "01_封面") → `1-01_封面`、(1, "01") → `1-01`。
fn xhs_page_folder(page: u32, label: &str) -> String {
    format!("{}-{}", page, label)
}

#[derive(serde::Serialize)]
pub struct XhsImportResult {
    pub added: i64,
    /// 与目标已有文件同名而跳过的张数
    pub skipped_existing: i64,
    /// 本次涉及（含已存在）的页号文件夹，按页号排序
    pub folders: Vec<String>,
    /// 其中本次新建的文件夹
    pub created_folders: Vec<String>,
    /// 无法识别页号或复制失败的明细
    pub skipped: Vec<String>,
}

fn collect_files_recursive(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if file_type.is_dir() {
            collect_files_recursive(&path, out);
        } else if file_type.is_file() {
            out.push(path);
        }
    }
}

fn import_xhs_images(
    base: &std::path::Path,
    source: &std::path::Path,
) -> Result<XhsImportResult, String> {
    let mut files = Vec::new();
    collect_files_recursive(source, &mut files);
    files.sort_by(|a, b| {
        a.to_string_lossy()
            .to_lowercase()
            .cmp(&b.to_string_lossy().to_lowercase())
    });

    let mut added = 0i64;
    let mut skipped_existing = 0i64;
    let mut skipped: Vec<String> = Vec::new();
    // 文件夹名去重收集，导出前按数字前缀排序（同一页号可能对应不同标签，如 1-封面 / 1-01）
    let mut folders: Vec<String> = Vec::new();
    let mut created_folders: Vec<String> = Vec::new();
    let mut prepared = std::collections::HashMap::<String, std::path::PathBuf>::new();

    for src in files {
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if !is_supported_image(&src) {
            continue; // 非图片（txt/json 等）直接忽略，不占跳过明细
        }
        let (page, label) = match parse_xhs_page_label(&name) {
            Some(v) => v,
            None => {
                skipped.push(format!("{}：无法识别页号", name));
                continue;
            }
        };
        let folder = xhs_page_folder(page, &label);
        if !folders.contains(&folder) {
            folders.push(folder.clone());
        }
        let target_dir = match prepared.get(&folder) {
            Some(d) => d.clone(),
            None => {
                let target =
                    ensure_destination_within(base, std::path::Path::new(&folder))?;
                let existed = target.is_dir();
                std::fs::create_dir_all(&target)
                    .map_err(|e| format!("创建子目录失败：{}", e))?;
                if !existed && !created_folders.contains(&folder) {
                    created_folders.push(folder.clone());
                }
                // 创建后再校验一次，落定最终路径（依然限定在 references 内）
                let target =
                    ensure_destination_within(base, std::path::Path::new(&folder))?;
                prepared.insert(folder.clone(), target.clone());
                target
            }
        };
        let dest = target_dir.join(&name);
        if dest.symlink_metadata().is_ok() {
            // 目标已有同名文件：一律跳过，不覆盖、不改名
            skipped_existing += 1;
            continue;
        }
        match std::fs::copy(&src, &dest) {
            Ok(_) => added += 1,
            Err(e) => skipped.push(format!("{}：复制失败（{}）", name, e)),
        }
    }

    // 数字前缀按数值升序（与参考图页、成片流程的文件夹排序一致）
    folders.sort_by_key(|f| crate::workspace::folder_sort_key(f));
    created_folders.sort_by_key(|f| crate::workspace::folder_sort_key(f));
    Ok(XhsImportResult {
        added,
        skipped_existing,
        folders,
        created_folders,
        skipped,
    })
}

/// 导入小红书笔记图：把下载目录里的图片按文件名页号复制到 references/页号-标签（如 1-封面、1-01、2-02…）。
/// 源目录保持不动；目标已有同名文件一律跳过。
#[tauri::command(rename_all = "snake_case")]
pub async fn project_ref_import_xhs(
    id: i64,
    source_dir: String,
) -> Result<XhsImportResult, String> {
    let root = project_root_by_id(id)?;
    let source = std::path::PathBuf::from(source_dir.trim());
    if !source.is_dir() {
        return Err(format!("源目录不存在或不是目录：{}", source.display()));
    }
    let root_canon = root
        .canonicalize()
        .map_err(|e| format!("无法访问项目目录：{}", e))?;
    let source_canon = source
        .canonicalize()
        .map_err(|e| format!("无法访问源目录：{}", e))?;
    if source_canon.starts_with(&root_canon) {
        return Err("源目录位于项目目录内：不能把项目自身当作下载源（会把 references 再次导入）".to_string());
    }
    if root_canon.starts_with(&source_canon) {
        return Err("源目录包含项目目录：范围过大，会把项目自身也扫进来，请选择具体的下载目录".to_string());
    }
    let refs = ensure_references(&root)?;
    import_xhs_images(&refs, &source_canon)
}

#[cfg(test)]
mod project_tests {
    use super::*;
    use crate::schema::create_tables;
    use crate::task_scheduler::auto_pick_account_id;

    fn temp_project_dir(tag: &str) -> std::path::PathBuf {
        let stamp = Utc::now().timestamp_nanos_opt().unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "ai-image-project-test-{}-{}-{}",
            tag,
            std::process::id(),
            stamp
        ));
        std::fs::create_dir_all(dir.join("references")).unwrap();
        dir
    }

    fn touch(path: &std::path::Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn scan_counts_only_direct_images_per_folder() {
        let dir = temp_project_dir("scan");
        touch(&dir.join("references").join("a.png"));
        touch(&dir.join("references").join("note.txt"));
        touch(&dir.join("references").join("sub").join("b.jpg"));
        touch(&dir.join("references").join("sub").join("nested").join("c.webp"));
        touch(&dir.join("references").join("sub").join("nested").join("d.jpeg"));

        let stats = scan_reference_stats(&dir);

        // 根目录图片计入 total_images / root_images，但不再是抽取单元
        assert_eq!(stats.total_images, 4);
        assert_eq!(stats.root_images, 1);
        assert_eq!(stats.folder_count, 2);
        assert!(stats.folders.iter().all(|f| f.relative_path != "."));
        assert!(stats.folders.iter().all(|f| f.relative_path != ""));
        let sub = stats
            .folders
            .iter()
            .find(|f| f.relative_path == "sub")
            .unwrap();
        assert_eq!(sub.image_count, 1);
        let nested = stats
            .folders
            .iter()
            .find(|f| f.relative_path.ends_with("nested"))
            .unwrap();
        assert_eq!(nested.image_count, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_returns_empty_stats_when_no_references() {
        let dir = temp_project_dir("empty");
        let stats = scan_reference_stats(&dir);
        assert_eq!(stats.total_images, 0);
        assert_eq!(stats.root_images, 0);
        assert_eq!(stats.folder_count, 0);
        assert!(stats.folders.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_references_creates_and_resolves_root_references_dir() {
        let dir = temp_project_dir("open-refs");
        let _ = std::fs::remove_dir_all(dir.join("references"));
        let refs = ensure_references(&dir).unwrap();
        assert_eq!(refs, dir.join("references").canonicalize().unwrap());
        assert!(refs.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_subfolder_accepts_relative_children() {
        let rel = safe_subfolder("主图/2026/  ").unwrap();
        assert_eq!(rel, std::path::PathBuf::from("主图").join("2026"));
    }

    #[test]
    fn safe_subfolder_rejects_root_and_parent() {
        assert!(safe_subfolder(r"C:\evil").is_err());
        assert!(safe_subfolder("..").is_err());
        assert!(safe_subfolder("ok/../../evil").is_err());
        assert!(safe_subfolder("/").is_err());
    }

    fn memory_conn() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        create_tables(&conn).unwrap();
        conn
    }

    fn seed_account(
        conn: &rusqlite::Connection,
        id: i64,
        name: &str,
        status: &str,
        threshold: Option<i64>,
        order_index: i64,
    ) {
        conn.execute(
            "INSERT INTO accounts (id, name, user_data_dir, status, image_threshold, success_count, submit_count, last_used_at, order_index, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, 0, NULL, ?6, '2020-01-01T00:00:00Z')",
            rusqlite::params![id, name, format!("dir-{}", id), status, threshold, order_index],
        )
        .unwrap();
    }

    fn seed_verified_images(conn: &rusqlite::Connection, account_id: i64, task_id: i64, count: i64) {
        conn.execute(
            "INSERT INTO tasks (id, name, project_id, account_id, status, total_rounds, created_at, updated_at) VALUES (?1, 't', NULL, ?2, 'completed', 1, '2020', '2020')",
            rusqlite::params![task_id, account_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO task_rounds (id, task_id, round_number, status, success_count) VALUES (?1, ?2, 1, 'completed', ?3)",
            rusqlite::params![task_id * 100, task_id, count],
        )
        .unwrap();
        for image_index in 1..=count {
            conn.execute(
                "INSERT INTO task_images (task_round_id, image_index, download_status) VALUES (?1, ?2, 'verified')",
                rusqlite::params![task_id * 100, image_index],
            )
            .unwrap();
        }
        // 新口径：账号统计来自持久化列（模拟每轮完成时的固化）
        conn.execute(
            "UPDATE accounts SET persisted_verified_images = (SELECT COUNT(*) FROM task_images ti \
             JOIN task_rounds tr ON ti.task_round_id = tr.id JOIN tasks t ON tr.task_id = t.id \
             WHERE t.account_id = ?1 AND ti.download_status = 'verified'), \
             persisted_completed_rounds = (SELECT COUNT(*) FROM task_rounds tr JOIN tasks t ON tr.task_id = t.id \
             WHERE t.account_id = ?1 AND tr.status = 'completed') WHERE id = ?1",
            [account_id],
        )
        .unwrap();
    }

    #[test]
    fn auto_pick_skips_unlogged_and_rotates_in_order() {
        let conn = memory_conn();
        seed_account(&conn, 1, "a", "logged_in", None, 1);
        seed_account(&conn, 2, "b", "unknown", None, 2);
        seed_account(&conn, 3, "c", "logged_in", None, 3);

        let first = auto_pick_account_id(&conn).unwrap();
        let second = auto_pick_account_id(&conn).unwrap();
        let third = auto_pick_account_id(&conn).unwrap();

        assert_eq!((first, second, third), (1, 3, 1));
        // 未被选中的账号 2 从未加入轮换，且 cursor 持久化
        let cursor: String = conn
            .query_row("SELECT value FROM app_settings WHERE key = 'account_rotation_cursor'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cursor, "3");
    }

    #[test]
    fn auto_pick_errors_when_no_eligible() {
        let conn = memory_conn();
        seed_account(&conn, 9, "x", "unknown", None, 1);
        let err = auto_pick_account_id(&conn).unwrap_err();
        assert!(err.contains("没有可用账号"));
    }

    #[test]
    fn auto_pick_skips_over_threshold_account() {
        let conn = memory_conn();
        seed_account(&conn, 1, "hot", "logged_in", Some(2), 1);
        seed_verified_images(&conn, 1, 100, 2);
        seed_account(&conn, 2, "free", "logged_in", Some(0), 2);

        let pick1 = auto_pick_account_id(&conn).unwrap();
        let pick2 = auto_pick_account_id(&conn).unwrap();
        assert_eq!(pick1, 2);
        assert_eq!(pick2, 2);
    }

    #[test]
    fn auto_pick_skips_account_exhausted_today() {
        let conn = memory_conn();
        seed_account(&conn, 1, "used", "logged_in", None, 1);
        seed_account(&conn, 2, "free", "logged_in", None, 2);
        conn.execute(
            "UPDATE accounts SET quota_exhausted_on = ?1 WHERE id = 1",
            [crate::task_scheduler::local_today_date()],
        )
        .unwrap();

        let pick1 = auto_pick_account_id(&conn).unwrap();
        let pick2 = auto_pick_account_id(&conn).unwrap();
        assert_eq!(pick1, 2);
        assert_eq!(pick2, 2);
    }

    #[test]
    fn auto_pick_reuses_account_exhausted_yesterday() {
        let conn = memory_conn();
        seed_account(&conn, 1, "yesterday", "logged_in", None, 1);
        conn.execute("UPDATE accounts SET quota_exhausted_on = '2000-01-01' WHERE id = 1", [])
            .unwrap();

        assert_eq!(auto_pick_account_id(&conn).unwrap(), 1);
    }

    #[test]
    fn reorder_requires_all_accounts() {
        let conn = memory_conn();
        seed_account(&conn, 1, "a", "unknown", None, 1);
        seed_account(&conn, 2, "b", "unknown", None, 2);
        // 只给一个 id：完整性校验失败
        assert!(apply_reorder(&conn, &[1]).is_err());
        // 包含全部 id：成功
        apply_reorder(&conn, &[2, 1]).unwrap();
        let order: Vec<i64> = {
            let mut stmt = conn.prepare("SELECT order_index FROM accounts ORDER BY id").unwrap();
            stmt.query_map([], |row| row.get(0)).unwrap().filter_map(|r| r.ok()).collect()
        };
        assert_eq!(order, vec![2, 1]);
        // 不存在的 id 被拒绝
        assert!(apply_reorder(&conn, &[2, 999]).is_err());
    }

    #[test]
    fn validate_gen_params_rejects_unknown_values() {
        use crate::models::GenParams;
        let bad = GenParams {
            model: Some("Seedream 99 Pro".to_string()),
            ratio: None,
            style: None,
        };
        assert!(validate_gen_params(&bad).is_err());

        let bad2 = GenParams {
            model: Some("Seedream 5.0 Flash".to_string()),
            ratio: Some("5:7".to_string()),
            style: None,
        };
        assert!(validate_gen_params(&bad2).is_err());

        let ok = GenParams {
            model: Some("Seedream 5.0 Flash".to_string()),
            ratio: Some("1:1".to_string()),
            style: Some("油画".to_string()),
        };
        let v = validate_gen_params(&ok).expect("valid params should pass");
        assert_eq!(v.model.as_deref(), Some("Seedream 5.0 Flash"));
        assert_eq!(v.ratio.as_deref(), Some("1:1"));
        assert_eq!(v.style.as_deref(), Some("油画"));
    }

    #[test]
    fn validate_gen_params_empty_is_treated_as_unset() {
        use crate::models::GenParams;
        let p = GenParams {
            model: Some("".to_string()),
            ratio: None,
            style: Some("".to_string()),
        };
        let v = validate_gen_params(&p).expect("empty fields should be allowed");
        assert!(v.model.is_none());
        assert!(v.style.is_none());
    }

    #[test]
    fn account_name_validation_rejects_dangerous_names() {
        assert!(validate_account_name("").is_err());
        assert!(validate_account_name("  ").is_err());
        assert!(validate_account_name("a/b").is_err());
        assert!(validate_account_name("..").is_err());
        assert!(validate_account_name("CON").is_err());
        assert!(validate_account_name("acc-生图-01").is_ok());
        assert_eq!(validate_account_name("  普通账号  ").unwrap(), "普通账号");
    }

    #[test]
    fn parse_xhs_page_label_takes_page_and_suffix() {
        // 旧命名：页号带后缀标签 → 标签含页号原文
        assert_eq!(
            parse_xhs_page_label("001_6b30ce9b000000000a03d251_01_封面.jpg"),
            Some((1, "01_封面".to_string()))
        );
        // 新命名：纯页号，无后缀 → 标签就是页号原文
        assert_eq!(
            parse_xhs_page_label("001_6b3309c9000000002a00485c_01.jpg"),
            Some((1, "01".to_string()))
        );
        assert_eq!(
            parse_xhs_page_label("001_6b30ce9b000000000a03d251_02.jpg"),
            Some((2, "02".to_string()))
        );
        assert_eq!(
            parse_xhs_page_label("6b30ce9b000000000a03d251-03.jpg"),
            Some((3, "03".to_string()))
        );
        // 重名副本 " (2)" 只取首词，页号原文保留
        assert_eq!(
            parse_xhs_page_label("001_a_05_封面 (2).jpg"),
            Some((5, "05_封面".to_string()))
        );
        assert_eq!(parse_xhs_page_label("IMG_1234.jpg"), None);
        assert_eq!(parse_xhs_page_label("封面.jpg"), None);
        assert_eq!(parse_xhs_page_label("note.txt"), None);
    }

    #[test]
    fn xhs_page_folder_uses_label_not_hardcoded_cover() {
        assert_eq!(xhs_page_folder(1, "01_封面"), "1-01_封面");
        assert_eq!(xhs_page_folder(1, "01"), "1-01");
        assert_eq!(xhs_page_folder(2, "02"), "2-02");
        assert_eq!(xhs_page_folder(9, "09"), "9-09");
        assert_eq!(xhs_page_folder(10, "10"), "10-10");
    }

    #[test]
    fn import_xhs_images_groups_by_page_and_skips_same_name() {
        let project = temp_project_dir("xhs-import");
        let refs = ensure_references(&project).unwrap();
        let src = std::env::temp_dir().join(format!(
            "ai-image-xhs-src-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&src).unwrap();

        // 目标已有同名文件：1-01_封面 里放好 001 笔记的封面（内容 "old"）
        std::fs::create_dir_all(refs.join("1-01_封面")).unwrap();
        std::fs::write(
            refs.join("1-01_封面")
                .join("001_6b30ce9b000000000a03d251_01_封面.jpg"),
            b"old"
        )
        .unwrap();

        // 旧命名（带 _封面 后缀）→ 1-01_封面；新命名（纯页号）→ 1-01
        std::fs::write(
            src.join("001_6b30ce9b000000000a03d251_01_封面.jpg"),
            b"same-name"
        )
        .unwrap(); // 同名跳过，不覆盖
        std::fs::write(src.join("001_6b30ce9b000000000a03d251_02.jpg"), b"a").unwrap();
        std::fs::write(src.join("002_6b30a290000000001300798d_01.jpg"), b"b").unwrap();
        std::fs::write(src.join("002_6b30a290000000001300798d_02.jpg"), b"c").unwrap();
        std::fs::write(src.join("随拍图片.jpg"), b"x").unwrap(); // 无法识别页号
        std::fs::write(src.join("说明.txt"), b"note").unwrap(); // 非图片，忽略
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(
            src.join("sub")
                .join("003_6b30811d000000001b02860b_01_封面.jpg"),
            b"d"
        )
        .unwrap(); // 子目录也扫描

        let result = import_xhs_images(&refs, &src).unwrap();

        assert_eq!(result.added, 4);
        assert_eq!(result.skipped_existing, 1);
        assert_eq!(
            result.folders,
            vec![
                "1-01".to_string(),
                "1-01_封面".to_string(),
                "2-02".to_string()
            ]
        );
        assert_eq!(
            result.created_folders,
            vec!["1-01".to_string(), "2-02".to_string()]
        );
        assert_eq!(
            result.skipped,
            vec!["随拍图片.jpg：无法识别页号".to_string()]
        );

        // 同名跳过不覆盖：旧内容仍在
        assert_eq!(
            std::fs::read(
                refs.join("1-01_封面")
                    .join("001_6b30ce9b000000000a03d251_01_封面.jpg")
            )
            .unwrap(),
            b"old"
        );
        assert!(refs
            .join("2-02")
            .join("001_6b30ce9b000000000a03d251_02.jpg")
            .is_file());
        assert!(refs
            .join("1-01_封面")
            .join("003_6b30811d000000001b02860b_01_封面.jpg")
            .is_file());
        assert!(refs
            .join("1-01")
            .join("002_6b30a290000000001300798d_01.jpg")
            .is_file(),
            "纯页号命名应进 1-01，而不是带后缀的 1-01_封面"
        );
        assert!(!refs.join("3-03").exists(), "没有第 3 页图片就不应建 3-03");

        let _ = std::fs::remove_dir_all(&project);
        let _ = std::fs::remove_dir_all(&src);
    }

    #[test]
    fn unique_destination_renames_instead_of_overwriting() {
        let dir = temp_project_dir("unique");
        let dest = dir.join("references").join("photo.png");
        std::fs::write(&dest, b"1").unwrap();
        let candidate = unique_destination(&dest).expect("free name should be found");
        assert_eq!(candidate, dir.join("references").join("photo (2).png"));
        // 已存在文件仍不能被直接返回覆盖
        std::fs::write(&candidate, b"2").unwrap();
        let next = unique_destination(&dest).expect("second collision should bump index");
        assert_eq!(next, dir.join("references").join("photo (3).png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_output_path_keeps_lexical_layout_and_rejects_traversal() {
        let base = std::env::temp_dir().join(format!("aig-output-test-{}", std::process::id()));
        let task = base.join("task-a");
        std::fs::create_dir_all(&task).unwrap();
        assert_eq!(
            resolve_output_path(&base, std::path::Path::new("task-a")).unwrap(),
            task
        );
        assert!(resolve_output_path(&base, std::path::Path::new("..\\outside")).is_err());
        assert!(resolve_output_path(&base, std::path::Path::new("C:\\Windows")).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn ensure_within_rejects_paths_outside_references() {
        let dir = temp_project_dir("within");
        let base = canonical_references(&dir).unwrap();
        let outside = dir.join("secret.png");
        std::fs::write(&outside, b"x").unwrap();
        assert_eq!(
            ensure_within(&base, &outside).unwrap_err(),
            "路径不在项目参考图目录内"
        );
        let inside = dir.join("references").join("ok.png");
        std::fs::write(&inside, b"x").unwrap();
        assert_eq!(ensure_within(&base, &inside).unwrap(), inside.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_destination_within_resolves_nested_relative_paths() {
        let dir = temp_project_dir("destination");
        let base = canonical_references(&dir).unwrap();
        let target = ensure_destination_within(&base, std::path::Path::new("a/b/c")).unwrap();
        assert_eq!(target, base.join("a").join("b").join("c"));
        std::fs::create_dir_all(base.join("a").join("b")).unwrap();
        let again = ensure_destination_within(&base, std::path::Path::new("a/b/c")).unwrap();
        assert_eq!(again, base.join("a").join("b").join("c"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn relative_under_uses_forward_slashes() {
        let base = std::path::PathBuf::from("C:/proj/references");
        let target = std::path::PathBuf::from("C:/proj/references/sub/inner/a.png");
        assert_eq!(relative_under(&base, &target), "sub/inner/a.png");
    }

    #[test]
    fn list_reference_items_skips_unsupported() {
        let dir = temp_project_dir("list");
        touch(&dir.join("references").join("ok.webp"));
        touch(&dir.join("references").join("notes.txt"));
        touch(&dir.join("references").join("sub").join("ok2.JPG"));
        // 直接调用底层遍历逻辑：构造项目记录不可行，改为验证相对路径转换与扩展名判断
        assert!(is_supported_image(std::path::Path::new("ok2.JPG")));
        assert!(!is_supported_image(std::path::Path::new("notes.txt")));
        let target = canonical_references(&dir).unwrap().join("sub").join("ok2.JPG");
        assert_eq!(relative_under(&canonical_references(&dir).unwrap(), &target), "sub/ok2.JPG");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn account_list() -> Result<Vec<Account>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT a.id, a.name, a.user_data_dir, a.status, a.image_threshold, a.success_count, a.submit_count, a.last_used_at, a.created_at, a.order_index,
                    COALESCE(a.persisted_verified_images, 0) AS verified_images,
                    COALESCE(a.persisted_completed_rounds, 0) AS completed_rounds,
                    a.quota_exhausted_on
               FROM accounts a
              ORDER BY COALESCE(a.order_index, a.id) ASC, a.id ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(Account {
                id: row.get(0)?,
                name: row.get(1)?,
                user_data_dir: row.get(2)?,
                status: row.get(3)?,
                image_threshold: row.get(4)?,
                success_count: row.get(5)?,
                submit_count: row.get(6)?,
                last_used_at: row.get(7)?,
                created_at: row.get(8)?,
                order_index: row.get(9)?,
                verified_images: row.get(10)?,
                completed_rounds: row.get(11)?,
                quota_exhausted_on: row.get(12)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/** 校验账号名称：非空、长度、去掉 Windows 非法字符与保留设备名 */
fn validate_account_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("账号名称不能为空".to_string());
    }
    if trimmed.chars().count() > 64 {
        return Err("账号名称过长（最多 64 个字符）".to_string());
    }
    for ch in trimmed.chars() {
        match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => {
                return Err(r#"账号名称不能包含 \ / : * ? " < > |"#.to_string());
            }
            c if c.is_control() => return Err("账号名称不能包含控制字符".to_string()),
            _ => {}
        }
    }
    if trimmed == "." || trimmed == ".." {
        return Err("账号名称不能为 . 或 ..".to_string());
    }
    // Windows 保留设备名（大小写不敏感，取第一个 '.' 前的部分）
    let base = trimmed.split('.').next().unwrap_or("");
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL",
        "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.iter().any(|r| base.eq_ignore_ascii_case(r)) {
        return Err("账号名称不能使用系统保留名".to_string());
    }
    Ok(trimmed.to_string())
}

/** 排序：输入必须包含全部账号且都存在；单事务回填 1..N */
fn apply_reorder(conn: &rusqlite::Connection, order_ids: &[i64]) -> Result<(), String> {
    let existing: std::collections::HashSet<i64> = {
        let mut stmt = conn
            .prepare("SELECT id FROM accounts")
            .map_err(|e| e.to_string())?;
        let ids: Vec<i64> = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        ids.into_iter().collect()
    };
    if existing.len() != order_ids.len() {
        return Err(format!(
            "排序列表包含 {} 个账号，但数据库中有 {} 个，请刷新后重试",
            order_ids.len(),
            existing.len()
        ));
    }
    for id in order_ids {
        if !existing.contains(id) {
            return Err(format!("账号 id 不存在：{}", id));
        }
    }
    let mut seen = std::collections::HashSet::new();
    for id in order_ids {
        if !seen.insert(*id) {
            return Err(format!("账号 id 重复：{}", id));
        }
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    for (position, id) in order_ids.iter().enumerate() {
        tx.execute(
            "UPDATE accounts SET order_index = ?1 WHERE id = ?2",
            rusqlite::params![(position as i64) + 1, id],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn account_add(name: String) -> Result<Account, String> {
    let name = validate_account_name(&name)?;
    let conn = get_connection().map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;

    let duplicate: i64 = tx
        .query_row("SELECT COUNT(*) FROM accounts WHERE name = ?1", [&name], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if duplicate > 0 {
        return Err(format!("账号名称已存在：{}", name));
    }
    let next_order: i64 = tx
        .query_row("SELECT COALESCE(MAX(order_index), 0) + 1 FROM accounts", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    // user_data_dir 需要账号 id，先插入占位再回填，整体处于同一事务
    tx.execute(
        "INSERT INTO accounts (name, user_data_dir, status, success_count, submit_count, last_used_at, order_index, created_at) VALUES (?1, '', 'unknown', 0, 0, NULL, ?2, ?3)",
        rusqlite::params![name, next_order, now],
    )
    .map_err(|e| e.to_string())?;
    let last_id = tx.last_insert_rowid();

    let user_data_dir = crate::task_scheduler::app_data_dir()?
        .join("accounts")
        .join(last_id.to_string())
        .join("user-data")
        .to_string_lossy()
        .to_string();
    tx.execute(
        "UPDATE accounts SET user_data_dir = ?1 WHERE id = ?2",
        rusqlite::params![user_data_dir, last_id],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;

    Ok(Account {
        id: Some(last_id),
        name,
        user_data_dir,
        status: "unknown".to_string(),
        image_threshold: Some(0),
        success_count: Some(0),
        submit_count: Some(0),
        last_used_at: None,
        created_at: Some(now),
        order_index: Some(next_order),
        verified_images: Some(0),
        completed_rounds: Some(0),
        quota_exhausted_on: None,
    })
}

/** 按列表顺序回填 order_index；前端拖动排序后调用（必须包含全部账号） */
#[tauri::command(rename_all = "snake_case")]
pub async fn account_reorder(order_ids: Vec<i64>) -> Result<(), String> {
    if order_ids.is_empty() {
        return Err("排序列表为空".to_string());
    }
    let conn = get_connection().map_err(|e| e.to_string())?;
    apply_reorder(&conn, &order_ids)
}

/** 设置账号的自定义图片阈值；0 表示不限制 */
#[tauri::command(rename_all = "snake_case")]
pub async fn account_threshold_set(id: i64, threshold: i64) -> Result<(), String> {
    if threshold < 0 {
        return Err("阈值不能为负数".to_string());
    }
    let conn = get_connection().map_err(|e| e.to_string())?;
    let affected = conn
        .execute(
            "UPDATE accounts SET image_threshold = ?1 WHERE id = ?2",
            rusqlite::params![threshold, id],
        )
        .map_err(|e| e.to_string())?;
    if affected == 0 {
        return Err("账号不存在".to_string());
    }
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn account_delete(id: i64) -> Result<(), String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let blocking: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM tasks
              WHERE account_id = ?1
                AND status IN ('pending','preparing','selecting_images','waiting_confirmation','uploading','submitting','generating','downloading','verifying','paused','needs_manual_intervention')",
            [id],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if blocking > 0 {
        return Err(format!(
            "该账号有 {} 个未完成任务（含需人工处理），请先取消或完成它们再删除",
            blocking
        ));
    }
    conn.execute("DELETE FROM accounts WHERE id = ?1", rusqlite::params![id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn settings_get(key: String) -> Result<Option<String>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn.prepare("SELECT value FROM app_settings WHERE key = ?1").map_err(|e| e.to_string())?;
    let row = stmt.query_row([&key], |row| row.get::<_, String>(0));
    match row {
        Ok(v) => Ok(Some(v)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn settings_set(key: String, value: String) -> Result<(), String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO app_settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
        rusqlite::params![key, value],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/** 查询 auto_run 闸门状态（进程级，启动后默认 false；用户点击「开始」后启用） */
#[tauri::command(rename_all = "snake_case")]
pub async fn scheduler_auto_run_get(scheduler: State<'_, Arc<Scheduler>>) -> Result<bool, String> {
    Ok(scheduler.is_auto_run())
}

/** 设置 auto_run 闸门：关闭后主循环不再自动拣取 pending 任务；已排队任务需手动点「开始」 */
#[tauri::command(rename_all = "snake_case")]
pub async fn scheduler_auto_run_set(scheduler: State<'_, Arc<Scheduler>>, open: bool) -> Result<(), String> {
    if open {
        scheduler.enable_auto_run();
    } else {
        scheduler.disable_auto_run();
    }
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn task_list() -> Result<Vec<Task>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT id, name, project_id, account_id, status, interrupted_status, current_round, total_rounds, created_at, updated_at, started_at, completed_at FROM tasks ORDER BY created_at DESC")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(Task {
                id: row.get(0)?,
                name: row.get(1)?,
                project_id: row.get(2)?,
                account_id: row.get(3)?,
                status: row.get(4)?,
                interrupted_status: row.get(5)?,
                current_round: row.get(6)?,
                total_rounds: row.get(7)?,
                created_at: row.get(8)?,
                updated_at: row.get(9)?,
                started_at: row.get(10)?,
                completed_at: row.get(11)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/** 读取任务文件夹清单（task.meta.json）；缺失或解析失败返回 None */
fn read_task_meta(dir: &std::path::Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(dir.join("task.meta.json")).ok()?;
    serde_json::from_str::<serde_json::Value>(&text).ok()
}

fn is_image_file(path: &std::path::Path) -> bool {
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp")
}

fn count_round_images(round_dir: &std::path::Path) -> (i64, Option<String>) {
    let mut count = 0;
    let mut latest: Option<String> = None;
    if let Ok(entries) = std::fs::read_dir(round_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() && is_image_file(&path) {
                count += 1;
                if let Ok(meta) = entry.metadata() {
                    latest = modified_rfc3339(&meta).or(latest);
                }
            }
        }
    }
    (count, latest)
}

/** 文件夹派生状态：已转实况 / 生成中 / 待筛选 / 空任务 */
fn task_folder_status(meta: &serde_json::Value, folder: &str, has_images: bool) -> String {
    if meta.get("converted_at").and_then(|v| v.as_str()).is_some() {
        return "converted".to_string();
    }
    if let Ok(conn) = get_connection() {
        let running: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tasks WHERE output_folder = ?1 AND status IN ('preparing','selecting_images','waiting_confirmation','uploading','submitting','generating','downloading','verifying')",
                [folder],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if running > 0 {
            return "generating".to_string();
        }
    }
    if has_images { "pending_review" } else { "empty" }.to_string()
}

fn json_i64(v: &serde_json::Value, key: &str) -> Option<i64> {
    v.get(key).and_then(|x| x.as_i64())
}
fn json_str(v: &serde_json::Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(|s| s.to_string())
}

/**
 * 列出项目下所有「任务文件夹」：只认含 task.meta.json 的目录。
 * 磁盘是记录真相源——文件夹被删，这条记录自然消失。
 */
#[tauri::command(rename_all = "snake_case")]
pub async fn project_task_folders(project_id: i64) -> Result<Vec<TaskFolder>, String> {
    let root = project_root_by_id(project_id)?;
    let output = root.join("output");
    if !output.is_dir() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    for entry in std::fs::read_dir(&output).map_err(|e| e.to_string())?.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(meta) = read_task_meta(&dir) else { continue };
        let folder = entry.file_name().to_string_lossy().to_string();
        let mut round_count = 0;
        let mut image_count = 0;
        let mut latest: Option<String> = None;
        if let Ok(subs) = std::fs::read_dir(&dir) {
            for sub in subs.flatten() {
                let round_dir = sub.path();
                if !round_dir.is_dir() || !round_dir.join("task.json").is_file() {
                    continue;
                }
                round_count += 1;
                let (n, t) = count_round_images(&round_dir);
                image_count += n;
                latest = t.or(latest);
            }
        }
        let folder_updated = entry.metadata().ok().and_then(|m| modified_rfc3339(&m));
        items.push(TaskFolder {
            folder: folder.clone(),
            name: json_str(&meta, "folder").unwrap_or_else(|| folder.clone()),
            task_id: json_i64(&meta, "task_id"),
            project_id: json_i64(&meta, "project_id"),
            account_id: json_i64(&meta, "account_id"),
            total_rounds: json_i64(&meta, "total_rounds").unwrap_or(0),
            round_count,
            image_count,
            status: task_folder_status(&meta, &folder, image_count > 0),
            created_at: json_str(&meta, "created_at"),
            updated_at: latest.or(folder_updated),
            path: display_path_buf(dir).to_string_lossy().to_string(),
        });
    }
    items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(items)
}

/** 任务文件夹详情：轮次与图片直接从磁盘 task.json 读取 */
#[tauri::command(rename_all = "snake_case")]
pub async fn task_folder_detail(project_id: i64, folder: String) -> Result<TaskFolderDetail, String> {
    let root = project_root_by_id(project_id)?;
    let base = root.join("output");
    if !base.is_dir() {
        return Err("该项目尚无输出目录".to_string());
    }
    let base = base.canonicalize().map_err(|e| e.to_string())?;
    let dir = resolve_output_path(&base, std::path::Path::new(&folder))?;
    let meta = read_task_meta(&dir).ok_or_else(|| "任务清单缺失：task.meta.json".to_string())?;
    let mut rounds = Vec::new();
    for sub in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let round_dir = sub.path();
        if !round_dir.is_dir() || !round_dir.join("task.json").is_file() {
            continue;
        }
        let text = std::fs::read_to_string(round_dir.join("task.json")).unwrap_or_default();
        let round_json: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let recorded = round_json
            .get("images")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut images = Vec::new();
        for file in std::fs::read_dir(&round_dir).map_err(|e| e.to_string())?.flatten() {
            let path = file.path();
            if !path.is_file() || !is_image_file(&path) {
                continue;
            }
            let name = file.file_name().to_string_lossy().to_string();
            let rec = recorded.iter().find(|r| {
                r.get("file").and_then(|v| v.as_str()) == Some(name.as_str())
            });
            images.push(TaskFolderImage {
                file: name.clone(),
                path: display_path_buf(path).to_string_lossy().to_string(),
                index: rec.and_then(|r| json_i64(r, "index")),
                sha256: rec.and_then(|r| json_str(r, "sha256")),
                size: rec.and_then(|r| json_i64(r, "size")),
                format: rec.and_then(|r| json_str(r, "ext")),
                ok: rec.and_then(|r| r.get("ok").and_then(|v| v.as_bool())),
            });
        }
        images.sort_by_key(|i| i.index.unwrap_or(9999));
        rounds.push(TaskFolderRound {
            dir: sub.file_name().to_string_lossy().to_string(),
            round_number: json_i64(&round_json, "round_number"),
            prompt: json_str(&round_json, "prompt"),
            image_count: images.len() as i64,
            images,
        });
    }
    rounds.sort_by(|a, b| a.dir.cmp(&b.dir));
    let status = task_folder_status(&meta, &folder, rounds.iter().any(|r| r.image_count > 0));
    Ok(TaskFolderDetail {
        folder: folder.clone(),
        path: display_path_buf(dir).to_string_lossy().to_string(),
        total_rounds: json_i64(&meta, "total_rounds").unwrap_or(0),
        status,
        rounds,
    })
}

/**
 * 老项目兜底：为 output 下缺少 task.meta.json 的任务文件夹回填清单。
 * 老目录按「项目名-日期」复用，一个文件夹可能装多个任务；此时标记 legacy_batch=true，
 * 仍按一条文件夹记录展示，避免误拆用户已有产物。
 */
#[tauri::command(rename_all = "snake_case")]
pub async fn project_backfill_task_meta(project_id: i64) -> Result<i64, String> {
    let root = project_root_by_id(project_id)?;
    let output = root.join("output");
    if !output.is_dir() {
        return Ok(0);
    }
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut filled = 0;
    for entry in std::fs::read_dir(&output).map_err(|e| e.to_string())?.flatten() {
        let dir = entry.path();
        if !dir.is_dir() || dir.join("task.meta.json").exists() {
            continue;
        }
        let folder = entry.file_name().to_string_lossy().to_string();
        // 先从数据库按 output_folder 或清洗后的任务名找；再回落到轮次 task.json
        let mut row: Option<(i64, Option<i64>, Option<i64>, i64, String)> = conn.query_row(
            "SELECT id, project_id, account_id, total_rounds, created_at FROM tasks \
             WHERE output_folder = ?1 OR name = ?1 LIMIT 1",
            rusqlite::params![folder],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        ).ok();
        if row.is_none() {
            if let Ok(subs) = std::fs::read_dir(&dir) {
                for sub in subs.flatten() {
                    let tj = sub.path().join("task.json");
                    if !tj.is_file() { continue; }
                    if let Ok(text) = std::fs::read_to_string(&tj) {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                            let tid = v.get("task_id").and_then(|x| x.as_i64()).unwrap_or(0);
                            if tid > 0 {
                                row = Some((tid,
                                    v.get("project_id").and_then(|x| x.as_i64()),
                                    None, 1,
                                    v.get("finished_at").and_then(|x| x.as_str()).unwrap_or("").to_string()));
                                break;
                            }
                        }
                    }
                }
            }
        }
        let (task_id, pid, aid, rounds, created) = row.unwrap_or((0, Some(project_id), None, 0, String::new()));
        // 同名老目录可能对应多个任务：标注为批次，数据以文件夹扫描为准
        let legacy_batch = conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE output_folder = ?1 OR REPLACE(name, ':', '-') = ?1",
            rusqlite::params![folder], |r| r.get::<_, i64>(0),
        ).unwrap_or(0) > 1;
        let payload = serde_json::json!({
            "schema": 1,
            "task_id": if task_id > 0 { Some(task_id) } else { None },
            "project_id": pid,
            "account_id": aid,
            "folder": folder,
            "total_rounds": rounds,
            "created_at": if created.is_empty() { None } else { Some(created) },
            "legacy_batch": legacy_batch,
        });
        let _ = std::fs::write(dir.join("task.meta.json"), serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?);
        filled += 1;
    }
    Ok(filled)
}

/** 一次性维护：删除「文件夹已不存在」的任务记录（不动磁盘、不删现存文件夹） */
#[tauri::command(rename_all = "snake_case")]
pub async fn cleanup_stale_task_records() -> Result<i64, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let rows: Vec<(i64, String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT t.id, t.name, t.output_folder FROM tasks t WHERE t.output_folder IS NOT NULL OR t.status IN ('completed','cancelled','failed')",
        ).map_err(|e| e.to_string())?;
        let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in mapped {
            if let Ok(row) = row {
                out.push(row);
            }
        }
        out
    };
    let mut removed = 0;
    for (id, name, folder) in rows {
        let folder_name = folder.filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| task_scheduler::sanitize_dir_component(&name));
        let root_path: Option<String> = conn.query_row(
            "SELECT p.root_path FROM projects p JOIN tasks t ON t.project_id = p.id WHERE t.id = ?1",
            [id], |r| r.get(0)).ok();
        let folder_path: Option<String> = conn.query_row(
            "SELECT folder_path FROM tasks WHERE id = ?1",
            [id], |r| r.get::<_, Option<String>>(0)).ok().flatten();
        let exists = root_path
            .map(|root| {
                let base = std::path::PathBuf::from(root).join("output");
                match folder_path.filter(|s| !s.trim().is_empty()) {
                    Some(rel) => base
                        .join(crate::workspace::STAGING_DIR)
                        .join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
                        .join(&folder_name)
                        .is_dir(),
                    None => base.join(&folder_name).is_dir(),
                }
            })
            .unwrap_or(false);
        if !exists {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            let _ = tx.execute("DELETE FROM task_images WHERE task_round_id IN (SELECT id FROM task_rounds WHERE task_id = ?1)", [id]);
            let _ = tx.execute("DELETE FROM task_rounds WHERE task_id = ?1", [id]);
            let _ = tx.execute("DELETE FROM tasks WHERE id = ?1", [id]);
            let _ = tx.commit();
            removed += 1;
        }
    }
    Ok(removed)
}

/**
 * 解析 output 下已存在的路径，返回去掉 Windows `\\?\` 前缀的路径。
 *
 * 这里刻意保留 output 内软链接 / junction 的原始目录结构：用户可能把任务文件夹
 * 通过软链接挂载到项目之外，canonicalize 后再 starts_with 会把它们误判为逃逸。
 * 安全边界改为词法校验——拒绝绝对路径、盘符前缀与 `..` 逃逸；结果必须仍在 base 内。
 */
fn resolve_output_path(base: &std::path::Path, rel: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let deny = || "路径不在项目输出目录内，拒绝访问".to_string();
    if rel.is_absolute() {
        return Err(deny());
    }
    for component in rel.components() {
        match component {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return Err(deny()),
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    let joined = base.join(rel);
    if !joined.starts_with(base) {
        return Err(deny());
    }
    if !joined.exists() {
        return Err(format!("路径不存在：{}（软链接目标可能已失效）", joined.display()));
    }
    Ok(display_path_buf(joined))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn task_folder_open(
    project_id: i64,
    folder: String,
    round: Option<String>,
) -> Result<(), String> {
    let root = project_root_by_id(project_id)?;
    let base = root.join("output");
    if !base.is_dir() {
        return Err("该项目尚无输出目录".to_string());
    }
    let base = base.canonicalize().map_err(|e| e.to_string())?;
    let task_dir = resolve_output_path(&base, std::path::Path::new(&folder))?;
    let dir = match round {
        Some(r) if !r.trim().is_empty() => resolve_output_path(&task_dir, std::path::Path::new(&r))?,
        _ => task_dir,
    };
    open_in_file_manager(&dir)
}

/** 通知/旧入口用：由 task_id 定位它所在的项目与文件夹 */
#[tauri::command(rename_all = "snake_case")]
pub async fn task_folder_locator(task_id: i64) -> Result<Option<(i64, String)>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let row = conn.query_row(
        "SELECT project_id, output_folder FROM tasks WHERE id = ?1",
        [task_id],
        |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<String>>(1)?)),
    );
    match row {
        Ok((Some(project_id), Some(folder))) if !folder.trim().is_empty() => {
            Ok(Some((project_id, folder)))
        }
        _ => Ok(None),
    }
}

/**
 * 筛选阶段删除单张图片：删磁盘文件 + 重写 task.json 的 images 列表 + 清理仍存在的 DB 记录。
 * 文件夹是记录真相源，元数据必须与实际文件保持一致。
 */
#[tauri::command(rename_all = "snake_case")]
pub async fn task_folder_delete_image(
    project_id: i64,
    folder: String,
    round: String,
    file: String,
) -> Result<(), String> {
    let root = project_root_by_id(project_id)?;
    let base = root.join("output");
    if !base.is_dir() {
        return Err("该项目尚无输出目录".to_string());
    }
    let base = base.canonicalize().map_err(|e| e.to_string())?;
    let task_dir = resolve_output_path(&base, std::path::Path::new(&folder))?;
    let round_dir = resolve_output_path(&task_dir, std::path::Path::new(&round))?;
    let target = resolve_output_path(&round_dir, std::path::Path::new(&file))?;
    if !target.is_file() || !is_image_file(&target) {
        return Err("不是有效的图片文件".to_string());
    }
    std::fs::remove_file(&target).map_err(|e| format!("删除图片失败：{}", e))?;

    let round_json_path = round_dir.join("task.json");
    if let Ok(text) = std::fs::read_to_string(&round_json_path) {
        if let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(images) = value.get_mut("images").and_then(|v| v.as_array_mut()) {
                images.retain(|item| {
                    item.get("file").and_then(|v| v.as_str()) != Some(file.as_str())
                });
                if let Ok(pretty) = serde_json::to_string_pretty(&value) {
                    let _ = std::fs::write(&round_json_path, pretty);
                }
            }
        }
    }

    // 数据库记录可能还在（尚未转实况清理），同步删掉，避免统计口径不一致
    if let Ok(conn) = get_connection() {
        let path_text = target.to_string_lossy().to_string();
        let _ = conn.execute(
            "DELETE FROM task_images WHERE saved_path = ?1",
            rusqlite::params![path_text],
        );
        // 按文件夹名找到任务并刷新账号统计（若任务行仍在）
        if let Ok(account_id) = conn.query_row(
            "SELECT account_id FROM tasks WHERE output_folder = ?1",
            rusqlite::params![folder], |r| r.get::<_, Option<i64>>(0),
        ) {
            if let Some(account_id) = account_id {
                let _ = task_scheduler::refresh_account_persisted_stats(&conn, account_id);
            }
        }
    }
    Ok(())
}

/**
 * 生成唯一任务文件夹名：项目名-日期-时分秒-毫秒。
 * 一条任务对应一个文件夹；毫秒冲突时递增后缀。
 */
fn make_task_folder_name(project_name: &str) -> String {
    let trimmed = project_name.trim();
    let base = if trimmed.is_empty() { "任务" } else { trimmed };
    format!("{}-{}", base, Local::now().format("%Y-%m-%d-%H%M%S-%3f"))
}

fn allocate_task_folder(output_root: &std::path::Path, project_name: &str) -> String {
    let base = task_scheduler::sanitize_dir_component(&make_task_folder_name(project_name));
    let mut candidate = base.clone();
    let mut n = 1;
    while output_root.join(&candidate).exists() {
        candidate = format!("{}_{}", base, n);
        n += 1;
    }
    candidate
}

#[tauri::command(rename_all = "snake_case")]
pub async fn task_create(
    scheduler: State<'_, Arc<Scheduler>>,
    project_id: i64,
    account_id: Option<i64>,
    rounds: Option<i64>,
    folder: Option<String>,
) -> Result<Task, String> {
    let total_rounds = rounds.unwrap_or(1).clamp(1, 999);
    let conn = get_connection().map_err(|e| e.to_string())?;
    let (project_name, project_root): (String, String) = conn
        .query_row(
            "SELECT name, root_path FROM projects WHERE id = ?1",
            [project_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| "项目不存在".to_string())?;
    let project_root_buf = std::path::PathBuf::from(&project_root);

    // 旧「不指定文件夹」的流程已停用：任务必须绑定 references 子目录。
    let raw_folder = folder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "必须指定参考文件夹（旧的不绑定文件夹的任务已停用）".to_string())?;

    // 文件夹工作流（唯一入口）：校验文件夹真实存在、位于 references 内且有直接图片
    let folder_scope: String = {
        let rel = crate::workspace::normalize_rel(raw_folder)?;
        let refs = canonical_references(&project_root_buf)?;
        let dir = ensure_within(
            &refs,
            &refs.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)),
        )?;
        if !dir.is_dir() {
            return Err(format!("参考文件夹不存在：{}", rel));
        }
        let count = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| e.path().is_file() && is_supported_image(&e.path()))
                    .count()
            })
            .unwrap_or(0);
        if count == 0 {
            return Err(format!("该文件夹没有参考图片：{}", rel));
        }
        rel
    };

    // 账号：显式优先（单次任务指定优先账号）；否则按列表顺序自动轮换（跳过未登录或已达阈值的账号）
    let account_id = match account_id {
        Some(id) if id > 0 => {
            let exists: i64 = conn
                .query_row("SELECT COUNT(*) FROM accounts WHERE id = ?1", [id], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            if exists == 0 {
                return Err("账号不存在".to_string());
            }
            id
        }
        Some(_) => return Err("账号 id 非法，请传正整数或缺省（自动选择）".to_string()),
        None => crate::task_scheduler::auto_pick_account_id(&conn)?,
    };
    let base = std::path::Path::new(&folder_scope)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| folder_scope.clone());
    let name = format!("{}-{}-{}", project_name.trim(), base, Local::now().format("%Y-%m-%d"));
    // 文件夹任务的产物落在 output/待筛选/<参考文件夹>/ 下，唯一性在对应目录内判断
    let task_output_root = project_root_buf
        .join("output")
        .join(crate::workspace::STAGING_DIR)
        .join(folder_scope.replace('/', std::path::MAIN_SEPARATOR_STR));
    let folder_name = allocate_task_folder(&task_output_root, &project_name);
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO tasks (name, output_folder, folder_path, project_id, account_id, status, total_rounds, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7, ?7)",
        rusqlite::params![name, folder_name, folder_scope, project_id, account_id, total_rounds, now],
    )
    .map_err(|e| e.to_string())?;
    let last_id = conn.last_insert_rowid();

    // 创建即入队：开启调度闸门；队列空闲时调度器下一轮立即拣取该任务，
    // 已有任务执行中则保持 pending，按 created_at 顺序串行执行。
    scheduler.enable_auto_run();

    Ok(Task {
        id: Some(last_id),
        name,
        project_id: Some(project_id),
        account_id: Some(account_id),
        status: "pending".to_string(),
        interrupted_status: None,
        current_round: Some(0),
        total_rounds: Some(total_rounds),
        created_at: Some(now.clone()),
        updated_at: Some(now),
        started_at: None,
        completed_at: None,
    })
}

#[tauri::command(rename_all = "snake_case")]
pub async fn task_start(
    app: AppHandle,
    scheduler: State<'_, Arc<Scheduler>>,
    payload: TaskStartPayload,
) -> Result<(), String> {
    scheduler.clear_control(payload.task_id);
    scheduler.enable_auto_run();

    let conn = get_connection().map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE tasks SET status = 'pending', interrupted_status = NULL, current_round = 0, completed_at = NULL, updated_at = ?1 WHERE id = ?2",
        rusqlite::params![now, payload.task_id],
    )
    .map_err(|e| e.to_string())?;
    drop(conn);

    let scheduler_inner = scheduler.inner().clone();
    let app_clone = app.clone();
    tokio::spawn(async move {
        let _ = task_scheduler::trigger_task_start(app_clone, scheduler_inner, payload.task_id);
    });

    Ok(())
}

/**
 * 暂停任务：
 *   - 在数据库立即标记 paused（用户可看到即时反馈）；
 *   - 请求 sidecar 中止当前等待/下载（正在进行的单张下载允许安全结束）；
 *   - 执行线程在下一个检查点退出，不会继续提交新操作。
 */
#[tauri::command(rename_all = "snake_case")]
pub async fn task_pause(
    app: AppHandle,
    scheduler: State<'_, Arc<Scheduler>>,
    id: i64,
) -> Result<(), String> {
    scheduler.request_pause(id);
    if scheduler.is_current(id) {
        let _ = scheduler.send_sidecar_cmd(serde_json::json!({
            "cmd": "abort",
            "task_id": id,
            "reason": "pause",
        }));
    }
    let conn = get_connection().map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE tasks SET status = 'paused', updated_at = ?1 WHERE id = ?2",
        rusqlite::params![Utc::now().to_rfc3339(), id],
    )
    .map_err(|e| e.to_string())?;
    let _ = app.emit("task-status-changed", serde_json::json!({ "task_id": id, "status": "paused" }));
    Ok(())
}

/**
 * 继续暂停的任务：不直接重新提交，而是走 resume_task 的页面状态探测流程。
 */
#[tauri::command(rename_all = "snake_case")]
pub async fn task_resume(
    app: AppHandle,
    scheduler: State<'_, Arc<Scheduler>>,
    id: i64,
) -> Result<(), String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let status: String = conn
        .query_row("SELECT status FROM tasks WHERE id = ?1", [id], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    if status != "paused" {
        return Err(format!("当前状态（{}）不支持继续", status));
    }
    drop(conn);
    if scheduler.is_running() {
        return Err("任务仍在停止中或已有其他任务在执行，请稍后再试".to_string());
    }
    scheduler.clear_control(id);
    scheduler.enable_auto_run();
    let scheduler_inner = scheduler.inner().clone();
    tokio::spawn(async move {
        task_scheduler::resume_task(app, scheduler_inner, id).await;
    });
    Ok(())
}

/**
 * 人工干预后继续执行：检查豆包页面状态后接着完成（不盲目重新提交）。
 * 允许 needs_manual_intervention / failed / paused 状态的任务调用。
 */
#[tauri::command(rename_all = "snake_case")]
pub async fn task_continue(
    app: AppHandle,
    scheduler: State<'_, Arc<Scheduler>>,
    id: i64,
) -> Result<(), String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let status: String = conn
        .query_row("SELECT status FROM tasks WHERE id = ?1", [id], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    if status != "needs_manual_intervention" && status != "failed" && status != "paused" && status != "waiting_confirmation" {
        return Err(format!("当前状态（{}）不支持继续执行", status));
    }
    drop(conn);
    if scheduler.is_running() {
        return Err("任务仍在停止中或已有其他任务在执行，请稍后再试".to_string());
    }
    scheduler.clear_control(id);
    scheduler.enable_auto_run();

    let scheduler_inner = scheduler.inner().clone();
    tokio::spawn(async move {
        task_scheduler::resume_task(app, scheduler_inner, id).await;
    });
    Ok(())
}

/**
 * 取消任务：停止后续轮次，请求 sidecar 中止当前等待，已下载文件保留。
 */
#[tauri::command(rename_all = "snake_case")]
pub async fn task_cancel(
    app: AppHandle,
    scheduler: State<'_, Arc<Scheduler>>,
    id: i64,
) -> Result<(), String> {
    scheduler.request_cancel(id);
    if scheduler.is_current(id) {
        let _ = scheduler.send_sidecar_cmd(serde_json::json!({
            "cmd": "abort",
            "task_id": id,
            "reason": "cancel",
        }));
    }
    let conn = get_connection().map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE tasks SET status = 'cancelled', updated_at = ?1 WHERE id = ?2",
        rusqlite::params![Utc::now().to_rfc3339(), id],
    )
    .map_err(|e| e.to_string())?;
    let _ = app.emit("task-status-changed", serde_json::json!({ "task_id": id, "status": "cancelled" }));
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn task_detail(id: i64) -> Result<Option<Task>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn.prepare("SELECT id, name, project_id, account_id, status, interrupted_status, current_round, total_rounds, created_at, updated_at, started_at, completed_at FROM tasks WHERE id = ?1").map_err(|e| e.to_string())?;
    let row = stmt.query_row([id], |row| {
        Ok(Task {
            id: row.get(0)?,
            name: row.get(1)?,
            project_id: row.get(2)?,
            account_id: row.get(3)?,
            status: row.get(4)?,
            interrupted_status: row.get(5)?,
            current_round: row.get(6)?,
            total_rounds: row.get(7)?,
            created_at: row.get(8)?,
            updated_at: row.get(9)?,
            started_at: row.get(10)?,
            completed_at: row.get(11)?,
        })
    });
    match row {
        Ok(t) => Ok(Some(t)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn task_list_rounds(task_id: i64) -> Result<Vec<TaskRound>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT id, task_id, round_number, prompt_snapshot, references_json, output_dir, status, submitted_at, completed_at, success_count, failure_reason, expected_count FROM task_rounds WHERE task_id = ?1 ORDER BY round_number")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([task_id], |row| {
            Ok(TaskRound {
                id: row.get(0)?,
                task_id: row.get(1)?,
                round_number: row.get(2)?,
                prompt_snapshot: row.get(3)?,
                references_json: row.get(4)?,
                output_dir: row.get(5)?,
                status: row.get(6)?,
                submitted_at: row.get(7)?,
                completed_at: row.get(8)?,
                success_count: row.get(9)?,
                failure_reason: row.get(10)?,
                expected_count: row.get(11)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn round_open_output_dir(round_id: i64) -> Result<(), String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let output_dir: Option<String> = conn
        .query_row(
            "SELECT output_dir FROM task_rounds WHERE id = ?1",
            [round_id],
            |row| row.get(0),
        )
        .map_err(|e| format!("轮次不存在：{}", e))?;
    let dir = output_dir
        .filter(|d| !d.trim().is_empty())
        .ok_or_else(|| "该轮次没有输出目录记录".to_string())?;
    let path = std::path::PathBuf::from(&dir);
    if !path.is_dir() {
        return Err(format!("输出目录不存在或不可访问：{}", dir));
    }
    open_in_file_manager(&path)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn task_list_images(round_id: i64) -> Result<Vec<TaskImage>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT id, task_round_id, image_index, original_url, saved_path, sha256, file_size, format, download_status FROM task_images WHERE task_round_id = ?1 ORDER BY image_index")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([round_id], |row| {
            Ok(TaskImage {
                id: row.get(0)?,
                task_round_id: row.get(1)?,
                image_index: row.get(2)?,
                original_url: row.get(3)?,
                saved_path: row.get(4)?,
                sha256: row.get(5)?,
                file_size: row.get(6)?,
                format: row.get(7)?,
                download_status: row.get(8)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// 删除单张生成图片（质量不好时快速清理）：同时删除磁盘文件与数据库记录，并重算轮次成功数。
/// 路径必须位于该轮次的 output_dir 内，避免误删其他文件。不可逆，前端需先确认。
#[tauri::command(rename_all = "snake_case")]
pub async fn task_image_delete(id: i64) -> Result<i64, String> {
    let conn = get_connection()?;
    let (saved_path, round_id): (Option<String>, i64) = conn
        .query_row(
            "SELECT saved_path, task_round_id FROM task_images WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|e| format!("图片记录不存在：{}", e))?;

    let round_dir: Option<String> = conn
        .query_row(
            "SELECT output_dir FROM task_rounds WHERE id = ?1",
            [round_id],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    let round_dir = round_dir
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "该轮次没有输出目录，无法安全删除".to_string())?;

    // 安全校验：saved_path 的直接父目录必须就是轮次输出目录
    let path = saved_path
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
        .ok_or_else(|| "该图片没有保存路径，无法删除文件".to_string())?;
    let parent = path
        .parent()
        .ok_or_else(|| "图片路径无效".to_string())?;
    let norm = |p: &std::path::Path| -> String {
        p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase()
    };
    if norm(parent) != norm(std::path::Path::new(&round_dir)) {
        return Err("图片路径不在该轮次目录内，拒绝删除".to_string());
    }

    // 文件不存在时仍允许清理数据库记录（幂等）
    if path.is_file() {
        std::fs::remove_file(&path)
            .map_err(|e| format!("删除磁盘文件失败：{}", e))?;
    }

    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM task_images WHERE id = ?1", [id])
        .map_err(|e| e.to_string())?;
    let success_count: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM task_images WHERE task_round_id = ?1 AND download_status = 'verified'",
            [round_id],
            |row| row.get(0),
        )
        .unwrap_or(0);
    tx.execute(
        "UPDATE task_rounds SET success_count = ?1 WHERE id = ?2",
        rusqlite::params![success_count, round_id],
    )
    .map_err(|e| e.to_string())?;
    let _ = tx.execute(
        "INSERT INTO execution_logs (task_id, level, message, created_at) VALUES (NULL, 'info', ?1, ?2)",
        rusqlite::params![
            format!("删除图片 #{}（{}），轮次 #{} 剩余成功 {} 张", id, path.display(), round_id, success_count),
            Utc::now().to_rfc3339()
        ],
    );
    tx.commit().map_err(|e| e.to_string())?;
    // 删除已校验图片后同步账号持久化统计
    if let Ok(account_id) = conn.query_row(
        "SELECT t.account_id FROM task_rounds tr JOIN tasks t ON tr.task_id = t.id WHERE tr.id = ?1",
        [round_id], |r| r.get::<_, Option<i64>>(0),
    ) {
        if let Some(account_id) = account_id {
            let _ = task_scheduler::refresh_account_persisted_stats(&conn, account_id);
        }
    }
    Ok(success_count)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn account_get(id: i64) -> Result<Option<Account>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn.prepare(
        "SELECT a.id, a.name, a.user_data_dir, a.status, a.image_threshold, a.success_count, a.submit_count, a.last_used_at, a.created_at, a.order_index,
                COALESCE(a.persisted_verified_images, 0) AS verified_images,
                COALESCE(a.persisted_completed_rounds, 0) AS completed_rounds,
                a.quota_exhausted_on
           FROM accounts a
          WHERE a.id = ?1",
    ).map_err(|e| e.to_string())?;
    let row = stmt.query_row([id], |row| {
        Ok(Account {
            id: row.get(0)?,
            name: row.get(1)?,
            user_data_dir: row.get(2)?,
            status: row.get(3)?,
            image_threshold: row.get(4)?,
            success_count: row.get(5)?,
            submit_count: row.get(6)?,
            last_used_at: row.get(7)?,
            created_at: row.get(8)?,
            order_index: row.get(9)?,
            verified_images: row.get(10)?,
            completed_rounds: row.get(11)?,
            quota_exhausted_on: row.get(12)?,
        })
    });
    match row {
        Ok(a) => Ok(Some(a)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_get(id: i64) -> Result<Option<Project>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn.prepare("SELECT id, name, root_path, prompt_path, gen_params_json, created_at, updated_at FROM projects WHERE id = ?1").map_err(|e| e.to_string())?;
    let row = stmt.query_row([id], |row| {
        Ok(Project {
            id: row.get(0)?,
            name: row.get(1)?,
            root_path: row.get(2)?,
            prompt_path: row.get(3)?,
            gen_params_json: row.get(4)?,
            created_at: row.get(5)?,
            updated_at: row.get(6)?,
        })
    });
    match row {
        Ok(p) => Ok(Some(p)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/**
 * 打开账号的可见浏览器用于手动登录（不接收账号密码，仅启动持久化上下文）。
 */
#[tauri::command(rename_all = "snake_case")]
pub async fn account_open_login(
    app: AppHandle,
    scheduler: State<'_, Arc<Scheduler>>,
    id: i64,
) -> Result<(), String> {
    let account = account_get(id).await?.ok_or("账号不存在")?;
    let user_data_dir = account.user_data_dir.clone();
    manager_ensure_sidecar(&app, &scheduler).await?;
    let cmd = serde_json::json!({
        "cmd": "open_login",
        "account_id": id,
        "user_data_dir": user_data_dir,
    });
    scheduler.send_sidecar_cmd(cmd)?;
    // 更新账号状态为登录中
    let conn = get_connection().map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE accounts SET status = 'login_pending' WHERE id = ?1",
        rusqlite::params![id],
    ).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn dashboard_stats() -> Result<DashboardStats, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let total_projects: i64 = conn.query_row("SELECT COUNT(*) FROM projects", [], |r| r.get(0)).unwrap_or(0);
    let total_accounts: i64 = conn.query_row("SELECT COUNT(*) FROM accounts", [], |r| r.get(0)).unwrap_or(0);
    let total_tasks: i64 = conn.query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get(0)).unwrap_or(0);
    let completed_tasks: i64 = conn.query_row("SELECT COUNT(*) FROM tasks WHERE status = 'completed'", [], |r| r.get(0)).unwrap_or(0);
    let pending_tasks: i64 = conn.query_row("SELECT COUNT(*) FROM tasks WHERE status = 'pending'", [], |r| r.get(0)).unwrap_or(0);
    let failed_tasks: i64 = conn.query_row("SELECT COUNT(*) FROM tasks WHERE status = 'failed'", [], |r| r.get(0)).unwrap_or(0);
    let total_images: i64 = conn.query_row("SELECT COUNT(*) FROM task_images", [], |r| r.get(0)).unwrap_or(0);
    Ok(DashboardStats {
        total_projects,
        total_accounts,
        total_tasks,
        completed_tasks,
        total_images,
        pending_tasks,
        failed_tasks,
    })
}

#[tauri::command(rename_all = "snake_case")]
pub async fn execution_logs(limit: i64) -> Result<Vec<LogEntry>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT l.id, l.task_id, l.level, l.message, l.created_at, COALESCE(l.task_name, t.name)
               FROM execution_logs l
               LEFT JOIN tasks t ON l.task_id = t.id
              ORDER BY l.created_at DESC LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([limit], |row| {
            Ok(LogEntry {
                id: row.get(0)?,
                task_id: row.get(1)?,
                level: row.get(2)?,
                message: row.get(3)?,
                created_at: row.get(4)?,
                task_name: row.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

// ===== 日志筛选与导出 =====

#[derive(Deserialize)]
pub struct LogFilterPayload {
    pub task_id: Option<i64>,
    pub account_id: Option<i64>,
    pub level: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub limit: Option<i64>,
}

fn logs_query_with_conn(
    conn: &rusqlite::Connection,
    filter: &LogFilterPayload,
) -> Result<Vec<LogEntry>, String> {
    let limit = filter.limit.unwrap_or(500).clamp(1, 5000);
    let mut sql = String::from(
        "SELECT l.id, l.task_id, l.level, l.message, l.created_at, COALESCE(l.task_name, t.name)
           FROM execution_logs l
           LEFT JOIN tasks t ON l.task_id = t.id
          WHERE 1 = 1",
    );
    let mut params: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(task_id) = filter.task_id {
        sql.push_str(" AND l.task_id = ?");
        params.push(rusqlite::types::Value::Integer(task_id));
    }
    if let Some(account_id) = filter.account_id {
        sql.push_str(" AND t.account_id = ?");
        params.push(rusqlite::types::Value::Integer(account_id));
    }
    if let Some(level) = &filter.level {
        let trimmed = level.trim();
        if !trimmed.is_empty() {
            sql.push_str(" AND l.level = ?");
            params.push(rusqlite::types::Value::Text(trimmed.to_string()));
        }
    }
    if let Some(from) = &filter.from {
        sql.push_str(" AND l.created_at >= ?");
        params.push(rusqlite::types::Value::Text(from.clone()));
    }
    if let Some(to) = &filter.to {
        sql.push_str(" AND l.created_at <= ?");
        params.push(rusqlite::types::Value::Text(to.clone()));
    }
    sql.push_str(" ORDER BY l.created_at DESC LIMIT ?");
    params.push(rusqlite::types::Value::Integer(limit));
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok(LogEntry {
                id: row.get(0)?,
                task_id: row.get(1)?,
                level: row.get(2)?,
                message: row.get(3)?,
                created_at: row.get(4)?,
                task_name: row.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn logs_query(filter: LogFilterPayload) -> Result<Vec<LogEntry>, String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    logs_query_with_conn(&conn, &filter)
}

/// CSV 字段转义：含逗号/引号/换行时包裹引号并加倍引号
fn csv_field(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') || value.contains('\r') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// CSV 单元格：先做公式注入转义（首个非空白字符为 = + - @ 时加上前缀 '，防止 Excel 执行），再做字段转义
fn csv_cell(value: &str) -> String {
    let trimmed = value.trim_start();
    let needs_prefix = trimmed
        .chars()
        .next()
        .map(|c| matches!(c, '=' | '+' | '-' | '@'))
        .unwrap_or(false);
    if needs_prefix {
        csv_field(&format!("'{}", value))
    } else {
        csv_field(value)
    }
}

/** 渲染日志为 CSV：BOM + 表头（Excel 正确识别 UTF-8 中文）+ 每行一条，字段按 csv_cell 规则转义 */
fn render_logs_csv(rows: &[LogEntry]) -> String {
    let mut out = String::from("\u{FEFF}时间,级别,任务ID,任务名称,消息\n");
    for row in rows {
        out.push_str(&format!(
            "{},{},{},{},{}\n",
            csv_cell(row.created_at.as_deref().unwrap_or("")),
            csv_cell(&row.level),
            csv_cell(&row.task_id.map(|id| id.to_string()).unwrap_or_default()),
            csv_cell(row.task_name.as_deref().unwrap_or("")),
            csv_cell(&row.message)
        ));
    }
    out
}

#[tauri::command(rename_all = "snake_case")]
pub async fn logs_export(filter: LogFilterPayload, file_path: String) -> Result<i64, String> {
    let trimmed = file_path.trim();
    if trimmed.is_empty() {
        return Err("导出路径不能为空".to_string());
    }
    let conn = get_connection().map_err(|e| e.to_string())?;
    let rows = logs_query_with_conn(&conn, &filter)?;
    let out = render_logs_csv(&rows);
    let parent = std::path::Path::new(trimmed)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(&parent).map_err(|e| format!("创建导出目录失败：{}", e))?;
    }
    std::fs::write(trimmed, out).map_err(|e| format!("写入导出文件失败：{}", e))?;
    Ok(rows.len() as i64)
}

// ===== 通知中心 =====

use crate::models::Notification;

fn notification_row(row: &rusqlite::Row) -> Result<Notification, rusqlite::Error> {
    let read_i64: i64 = row.get(6)?;
    Ok(Notification {
        id: row.get(0)?,
        kind: row.get(1)?,
        title: row.get(2)?,
        message: row.get(3)?,
        level: row.get(4)?,
        task_id: row.get(5)?,
        read: Some(read_i64 != 0),
        created_at: row.get(7)?,
    })
}

#[tauri::command(rename_all = "snake_case")]
pub async fn notification_list(limit: Option<i64>) -> Result<Vec<Notification>, String> {
    let limit = limit.unwrap_or(50).clamp(1, 500);
    let conn = get_connection().map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT id, kind, title, message, level, task_id, read, created_at FROM notifications ORDER BY id DESC LIMIT ?1")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([limit], notification_row)
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn notification_create(
    kind: String,
    title: String,
    message: String,
    level: Option<String>,
    task_id: Option<i64>,
) -> Result<Notification, String> {
    let title = title.trim();
    let message = message.trim();
    if title.is_empty() || message.is_empty() {
        return Err("通知标题与内容不能为空".to_string());
    }
    // 限制长度与 level 枚举，防止 DB 膨胀与意外值
    let title: String = title.chars().take(120).collect();
    let message: String = message.chars().take(1000).collect();
    let kind: String = kind.trim().chars().take(64).collect::<String>();
    let kind = if kind.is_empty() { "general".to_string() } else { kind };
    let level = level
        .map(|v| v.trim().to_string())
        .unwrap_or_else(|| "info".to_string());
    let level = match level.as_str() {
        "info" | "success" | "warn" | "error" => level,
        _ => "info".to_string(),
    };
    let conn = get_connection().map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    let task_name: Option<String> = match task_id {
        Some(id) => conn.query_row("SELECT name FROM tasks WHERE id = ?1", [id], |r| r.get(0)).ok(),
        None => None,
    };
    conn.execute(
        "INSERT INTO notifications (kind, title, message, level, task_id, task_name, read, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
        rusqlite::params![kind, title, message, level, task_id, task_name, now],
    )
    .map_err(|e| e.to_string())?;
    let id = conn.last_insert_rowid();
    Ok(Notification {
        id: Some(id),
        kind,
        title: title.to_string(),
        message: message.to_string(),
        level,
        task_id,
        read: Some(false),
        created_at: Some(now),
    })
}

#[tauri::command(rename_all = "snake_case")]
pub async fn notification_mark_read(id: i64) -> Result<(), String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    let affected = conn
        .execute("UPDATE notifications SET read = 1 WHERE id = ?1", [id])
        .map_err(|e| e.to_string())?;
    if affected == 0 {
        return Err("通知不存在".to_string());
    }
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn notification_mark_all_read() -> Result<(), String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    conn.execute("UPDATE notifications SET read = 1 WHERE read = 0", [])
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn notification_clear() -> Result<(), String> {
    let conn = get_connection().map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM notifications", [])
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// 启动「生成实况图片」：把任务文件夹下所有轮次图片交给 AI Image Process 转成实况图片。
/// 同步完成所有校验后立即返回 job_id；CLI 在后台线程运行，进度/终态通过事件推送。
#[tauri::command(rename_all = "snake_case")]
pub async fn live_photo_generate(app: AppHandle, task_id: i64) -> Result<String, String> {
    if !crate::live_photo::try_acquire() {
        return Err("已有实况图片任务在运行，请等待其完成".to_string());
    }
    let aip_root = settings_get("aip_root_dir".to_string()).await?.unwrap_or_default();
    let prepared = match crate::live_photo::prepare(task_id, aip_root) {
        Ok(p) => p,
        Err(e) => {
            crate::live_photo::release();
            return Err(e);
        }
    };
    let job_id = prepared.job_id.clone();
    let input_dir = prepared.input_dir.clone();
    let app_for_thread = app.clone();
    std::thread::spawn(move || {
        let mut result = crate::live_photo::execute(&app_for_thread, prepared);
        if result.ok {
            match crate::live_photo::cleanup_task_records(result.task_id, &input_dir, result.originals_deleted) {
                Ok(()) => {
                    result.records_cleaned = true;
                    result.cleanup_note = Some("任务文件夹已删除，任务记录已清理".to_string());
                }
                Err(e) => {
                    result.cleanup_note = Some(e.clone());
                    let _ = app_for_thread.emit("live-photo-progress", serde_json::json!({
                        "task_id": result.task_id,
                        "job_id": result.job_id,
                        "line": format!("保留任务记录：{}", e),
                    }));
                }
            }
        }
        let _ = app_for_thread.emit("live-photo-finished", serde_json::json!(result));
        crate::live_photo::write_notification(&result);
        crate::live_photo::release();
    });
    Ok(job_id)
}

/// 设置页「测试」按钮：校验 AI Image Process 目录能找到 CLI 与默认输出目录。
#[tauri::command(rename_all = "snake_case")]
pub async fn live_photo_probe() -> Result<serde_json::Value, String> {
    let raw = settings_get("aip_root_dir".to_string()).await?.unwrap_or_default();
    let root = std::path::PathBuf::from(raw.trim());
    if root.as_os_str().is_empty() || !root.is_dir() {
        return Err("请先在设置页配置有效的 AI Image Process 目录".to_string());
    }
    let cli = crate::live_photo::resolve_cli(&root)?;
    let cfg = crate::live_photo::load_aip_config(&root)?;
    let output_dir = crate::live_photo::default_output_dir(&cfg, &root)?;
    Ok(serde_json::json!({
        "cli": cli.program.to_string_lossy(),
        "output_dir": output_dir.to_string_lossy(),
    }))
}

#[cfg(test)]
mod tests {
    use super::{make_task_folder_name, allocate_task_folder, read_task_meta, count_round_images, task_folder_status, json_i64, csv_field, csv_cell, render_logs_csv, rewrite_path_prefix, validate_project_folder_name, delete_project_records, project_dependents, validate_project_dir_for_deletion, LogEntry};
    use chrono::Utc;

    #[test]
    fn csv_field_escapes_comma_quote_and_newline() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("line1\nline2"), "\"line1\nline2\"");
    }

    #[test]
    fn csv_cell_neutralizes_formula_prefix() {
        assert_eq!(csv_cell("=1+1"), "'=1+1");
        assert_eq!(csv_cell("+cmd"), "'+cmd");
        assert_eq!(csv_cell("-10"), "'-10");
        assert_eq!(csv_cell("@SUM(A1)"), "'@SUM(A1)");
        assert_eq!(csv_cell("  =1+1"), "'  =1+1");
        assert_eq!(csv_cell("plain"), "plain");
        assert_eq!(csv_cell("a,b"), "\"a,b\"");
    }


    #[test]
    fn project_folder_name_accepts_normal_names() {
        assert_eq!(validate_project_folder_name("  奶瓶收纳盒生图  ").unwrap(), "奶瓶收纳盒生图");
        assert_eq!(validate_project_folder_name("my-project_v2").unwrap(), "my-project_v2");
        assert_eq!(validate_project_folder_name("项目.备份").unwrap(), "项目.备份");
    }

    #[test]
    fn project_folder_name_rejects_path_and_illegal_names() {
        assert!(validate_project_folder_name("  ").is_err());
        assert!(validate_project_folder_name(".").is_err());
        assert!(validate_project_folder_name("..").is_err());
        assert!(validate_project_folder_name("a/b").is_err());
        assert!(validate_project_folder_name("a\\b").is_err());
        assert!(validate_project_folder_name("a:b*c?d\"e<f>g|h").is_err());
        assert!(validate_project_folder_name("项目.").is_err());
        assert!(validate_project_folder_name("CON").is_err());
        assert!(validate_project_folder_name("com1.txt").is_err());
        assert!(validate_project_folder_name("LPT9").is_err());
    }

    /// 开启外键后用真实表结构复现「FOREIGN KEY constraint failed」：
    /// 级联清理必须按 task_images → task_rounds → logs/notifications → tasks → pool → projects 顺序。
    #[test]
    fn delete_project_cascades_dependents_with_foreign_keys_on() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::schema::create_tables(&conn).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        conn.execute_batch(
            r#"
            INSERT INTO projects (id, name, root_path, created_at, updated_at) VALUES (1, 'p', 'D:\\p', 't', 't');
            INSERT INTO accounts (id, name, user_data_dir, created_at) VALUES (1, 'a', 'D:\\a', 't');
            INSERT INTO tasks (id, name, project_id, account_id, status, created_at, updated_at) VALUES (10, 'task', 1, 1, 'completed', 't', 't');
            INSERT INTO task_rounds (id, task_id, round_number, status) VALUES (100, 10, 1, 'completed');
            INSERT INTO task_images (task_round_id, image_index) VALUES (100, 1);
            INSERT INTO image_pool_records (project_id, image_path, sha256) VALUES (1, 'D:\\p\\references\\a.jpg', 'abc');
            INSERT INTO execution_logs (task_id, level, message, created_at) VALUES (10, 'info', 'x', 't');
            INSERT INTO notifications (kind, title, message, created_at, task_id) VALUES ('k', 'title', 'msg', 't', 10);
            "#,
        )
        .unwrap();
        let before = project_dependents(&conn, 1).unwrap();
        assert_eq!(before.tasks, 1);
        assert_eq!(before.rounds, 1);
        assert_eq!(before.images, 1);
        assert_eq!(before.pool_records, 1);
        assert_eq!(before.logs, 1);
        assert_eq!(before.notifications, 1);

        let tx = conn.transaction().unwrap();
        delete_project_records(&tx, 1).unwrap();
        tx.commit().unwrap();

        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM projects WHERE id=1"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM tasks WHERE project_id=1"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM task_rounds WHERE task_id=10"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM task_images WHERE task_round_id=100"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM image_pool_records WHERE project_id=1"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM execution_logs WHERE task_id=10"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM notifications WHERE task_id=10"), 0);
        // 其他项目的数据不能被波及
        conn.execute("INSERT INTO projects (id, name, root_path, created_at, updated_at) VALUES (2, 'p2', 'D:\\p2', 't', 't')", []).unwrap();
        assert_eq!(count("SELECT COUNT(*) FROM projects"), 1);
    }

    #[test]
    fn validate_project_dir_for_deletion_accepts_project_and_rejects_unsafe_paths() {
        let base = std::env::temp_dir().join(format!(
            "ai-image-generate-del-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_millis()
        ));
        let project = base.join("项目A");
        std::fs::create_dir_all(project.join("references")).unwrap();
        std::fs::create_dir_all(project.join("output")).unwrap();
        // 典型项目目录：通过
        assert!(validate_project_dir_for_deletion(&project, None).is_ok());
        // 工作区根目录本身：拒绝（即使它含有 references/output）
        assert!(validate_project_dir_for_deletion(&project, Some(&project)).is_err());
        // 空目录不像项目：拒绝
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(validate_project_dir_for_deletion(&empty, None).is_err());
        // 不存在的路径：拒绝
        assert!(validate_project_dir_for_deletion(&base.join("missing"), None).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn rewrite_path_prefix_only_matches_whole_directories() {
        let old = r"D:\work\旧项目";
        let new = r"D:\work\新项目";
        assert_eq!(
            rewrite_path_prefix(r"D:\work\旧项目\references\a.jpg", old, new),
            Some(r"D:\work\新项目\references\a.jpg".to_string())
        );
        assert_eq!(
            rewrite_path_prefix(old, old, new),
            Some(new.to_string())
        );
        assert_eq!(
            rewrite_path_prefix(r"D:\WORK\旧项目\output", old, new).is_some(),
            true,
            "Windows 路径大小写不敏感"
        );
        assert_eq!(rewrite_path_prefix(r"D:\work\旧项目2\a.jpg", old, new), None);
        assert_eq!(rewrite_path_prefix(r"D:\other\a.jpg", old, new), None);
    }

    #[test]
    fn task_folder_name_includes_timestamp() {
        let a = make_task_folder_name("  奶瓶收纳盒生图  ");
        assert!(a.starts_with("奶瓶收纳盒生图-"));
        // 带日期-时分秒-毫秒，至少比「项目名-日期」长；唯一性由 allocate_task_folder 的磁盘检测保证
        assert!(a.chars().count() >= "奶瓶收纳盒生图-2026-11-06-000000-000".chars().count());
    }

    #[test]
    fn allocate_task_folder_avoids_existing_directories() {
        let root = std::env::temp_dir().join(format!(
            "ai-image-generate-folder-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_millis()
        ));
        let output = root.join("output");
        std::fs::create_dir_all(&output).unwrap();
        let first = allocate_task_folder(&output, "奶瓶收纳盒生图");
        std::fs::create_dir_all(output.join(&first)).unwrap();
        let second = allocate_task_folder(&output, "奶瓶收纳盒生图");
        assert_ne!(first, second, "已存在的目录名不能被再次分配");
        assert!(!output.join(&second).exists(), "分配结果必须尚未占用");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn task_folder_scan_reads_meta_and_counts_images() {
        let root = std::env::temp_dir().join(format!(
            "ai-image-generate-scan-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_millis()
        ));
        let folder = root.join("output").join("奶瓶收纳盒生图-2026-11-24-142434-207");
        let round = folder.join("20261124_142500_100");
        std::fs::create_dir_all(&round).unwrap();
        std::fs::write(
            folder.join("task.meta.json"),
            r#"{"schema":1,"task_id":42,"folder":"奶瓶收纳盒生图-2026-11-24-142434-207","total_rounds":2,"created_at":"2026-11-24T00:00:00Z"}"#,
        ).unwrap();
        std::fs::write(round.join("task.json"), r#"{"round_number":1}"#).unwrap();
        std::fs::write(round.join("001.png"), b"fake").unwrap();
        std::fs::write(round.join("prompt.txt"), b"prompt").unwrap();

        let meta = read_task_meta(&folder).unwrap();
        assert_eq!(json_i64(&meta, "task_id"), Some(42));
        let (count, _) = count_round_images(&round);
        assert_eq!(count, 1, "元数据文件不能计入图片数");
        assert_eq!(task_folder_status(&meta, "奶瓶收纳盒生图-2026-11-24-142434-207", count > 0), "pending_review");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn render_logs_csv_writes_bom_and_escapes_rows() {
        let rows = vec![
            LogEntry {
                id: Some(1),
                task_id: Some(18),
                level: "info".to_string(),
                message: "已提交，等待生成完成".to_string(), // 全角逗号，不需要引号
                created_at: Some("2026-11-09T04:19:32+00:00".to_string()),
                task_name: Some("镊子-2026-11-09".to_string()),
            },
            LogEntry {
                id: Some(2),
                task_id: None,
                level: "error".to_string(),
                message: "含半角,逗号 \"引号\"\n换行".to_string(),
                created_at: Some("2026-11-09T04:20:00+00:00".to_string()),
                task_name: None,
            },
            LogEntry {
                id: Some(3),
                task_id: Some(99),
                level: "warn".to_string(),
                message: "=1+1".to_string(), // 公式注入：前缀 ' 中和
                created_at: None,
                task_name: Some("".to_string()),
            },
        ];
        let out = render_logs_csv(&rows);
        assert!(out.starts_with('\u{FEFF}'), "必须带 BOM 供 Excel 识别 UTF-8");
        let body = out.trim_start_matches('\u{FEFF}');
        assert!(body.starts_with("时间,级别,任务ID,任务名称,消息\n"));
        // 全角逗号原文直出（CSV 只认半角逗号）
        assert!(out.contains("2026-11-09T04:19:32+00:00,info,18,镊子-2026-11-09,已提交，等待生成完成\n"));
        // 半角逗号+引号+换行 → 整体加引号、引号加倍
        assert!(out.contains(",\"含半角,逗号 \"\"引号\"\"\n换行\"\n"));
        // 缺 task_id / created_at / task_name → 空字段
        assert!(out.contains(",error,,,"));
        assert!(out.contains("2026-11-09T04:20:00+00:00,error,,,\"含半角"));
        // 公式注入被前缀 ' 中和（整行含引号是因为 csv_field 处理换行）
        assert!(out.contains("'=1+1\n"));
    }

    #[test]
    fn csv_field_quotes_only_when_needed_and_doubles_quotes() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("line1\nline2"), "\"line1\nline2\"");
        assert_eq!(csv_field("a\rb"), "\"a\rb\"");
    }

    #[test]
    fn csv_cell_neutralizes_formula_injection() {
        assert_eq!(csv_cell("=1+1"), "'=1+1");
        assert!(csv_cell("+cmd").starts_with('\''));
        assert!(csv_cell("-2+3").starts_with('\''));
        assert!(csv_cell("@SUM(A1)").starts_with('\''));
        assert!(csv_cell("  =1+1").starts_with('\'')); // 首个非空白字符仍为 =
        assert!(csv_cell("=a,b").starts_with("\"'")); // 前缀后含逗号 → 整体再被 csv_field 加引号
        assert_eq!(csv_cell("正常消息"), "正常消息");
        assert_eq!(csv_cell("100"), "100");
        assert_eq!(csv_cell("-"), "'-");
        assert_eq!(csv_cell(" "), " ");
    }
}
