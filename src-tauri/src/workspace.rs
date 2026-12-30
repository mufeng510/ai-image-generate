/**
 * src-tauri/src/workspace.rs
 *
 * 文件夹工作流：参考文件夹 → 待筛选 → 成片库 → 实况批次。
 *
 * 规则（详见 docs/FOLDER_WORKFLOW.md）：
 *   - references/ 只读：任何产物都写到 output/ 下；
 *   - 生成按参考文件夹进行，每个文件夹有自己的提示词列表/参数（项目根 folder_profiles.json）；
 *     提示词可配多条，每轮生成随机抽取一条（列表为空则用项目 prompt.txt）；
 *     只支持 references 子目录，根目录图片不参与任何流程；
 *   - 一轮生成的结果落在 output/待筛选/<文件夹>/，筛选后整体移动到 output/成片库/<文件夹>/；
 *   - 组装时按文件夹顺序轮转取图，移动到 output/_livephoto/<项目名-MMDD-hhmm>/，
 *     文件按 001… 顺序命名，清单写入数据库；
 *   - 实况转换成功后由 AI Image Process 删除输入文件夹；失败保留原样。
 */

use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::commands::{
    canonical_references, ensure_within, is_supported_image, modified_rfc3339,
    open_in_file_manager, project_root_by_id, relative_under, scan_reference_stats,
    unique_destination, validate_gen_params,
};
use crate::db::get_connection;

pub(crate) const STAGING_DIR: &str = "待筛选";
pub(crate) const LIBRARY_DIR: &str = "成片库";
pub(crate) const LIVEPHOTO_DIR: &str = "_livephoto";
pub(crate) const PROFILES_FILE: &str = "folder_profiles.json";

// ===== 每文件夹配置（项目根 JSON） =====

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct FolderProfile {
    /// 旧版单条提示词：只为兼容历史 folder_profiles.json，读取时已合并进 `prompts`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// 该文件夹的提示词列表：每轮生成随机抽取一条；为空则回退到项目 prompt.txt
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompts: Vec<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub ratio: Option<String>,
    #[serde(default)]
    pub style: Option<String>,
    /// 每轮从该文件夹抽取的参考图数量
    #[serde(default)]
    pub reference_count: Option<i64>,
    /// 每轮预期生成张数
    #[serde(default)]
    pub expected_images: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ProfilesFile {
    #[serde(default = "profiles_version")]
    version: i64,
    #[serde(default)]
    folders: BTreeMap<String, FolderProfile>,
}

fn profiles_version() -> i64 {
    1
}

impl Default for ProfilesFile {
    fn default() -> Self {
        Self {
            version: profiles_version(),
            folders: BTreeMap::new(),
        }
    }
}

/// 读取项目根 folder_profiles.json；缺失或损坏时返回空配置（不覆盖用户文件）。
/// 旧版 `prompt` 字段在这里合并进 `prompts`，下游只认提示词列表。
fn load_profiles(root: &Path) -> ProfilesFile {
    let path = root.join(PROFILES_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => return ProfilesFile::default(),
    };
    let mut file = serde_json::from_str::<ProfilesFile>(&text).unwrap_or_default();
    for profile in file.folders.values_mut() {
        profile.prompts = merged_prompts(profile.prompts.clone(), profile.prompt.as_deref());
        profile.prompt = None;
    }
    file
}

/// 规范化提示词列表：逐条去首尾空白、丢掉空条目、去重（保留首次出现顺序）。
fn normalize_prompts(list: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list {
        let text = item.trim().to_string();
        if text.is_empty() || out.contains(&text) {
            continue;
        }
        out.push(text);
    }
    out
}

/// 合并旧版单条提示词：列表为空时用 legacy 兜底，最后整体规范化。
fn merged_prompts(list: Vec<String>, legacy: Option<&str>) -> Vec<String> {
    let mut all = list;
    if let Some(text) = legacy {
        all.push(text.to_string());
    }
    normalize_prompts(all)
}

/// 文件夹当前可用的提示词列表（空表示回退到项目 prompt.txt）。
pub(crate) fn profile_prompts(profile: &FolderProfile) -> Vec<String> {
    merged_prompts(profile.prompts.clone(), profile.prompt.as_deref())
}

/// 每轮随机抽取一条提示词；没有可用提示词时返回 None（由调用方回退项目提示词）。
pub(crate) fn pick_folder_prompt(profile: &FolderProfile) -> Option<String> {
    let list = profile_prompts(profile);
    if list.is_empty() {
        return None;
    }
    let index = random_index(list.len());
    list.get(index).cloned()
}

/// 轻量随机数（不引入额外依赖）：用纳秒时间戳做种子的 splitmix64。
fn random_index(len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = nanos ^ ((len as u64) << 32);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^= x >> 31;
    (x % len as u64) as usize
}

fn save_profiles(root: &Path, file: &ProfilesFile) -> Result<(), String> {
    let path = root.join(PROFILES_FILE);
    let text = serde_json::to_string_pretty(file).map_err(|e| format!("序列化配置失败：{}", e))?;
    std::fs::write(&path, text).map_err(|e| format!("写入 {} 失败：{}", path.display(), e))
}

/// 单个文件夹的配置（缺失返回默认值）。
pub(crate) fn folder_profile(root: &Path, rel: &str) -> FolderProfile {
    load_profiles(root)
        .folders
        .get(rel)
        .cloned()
        .unwrap_or_default()
}

// ===== 路径与文件工具 =====

/// 归一化参考文件夹相对路径：统一 `/`、拒绝绝对路径与 `..`。
pub(crate) fn normalize_rel(rel: &str) -> Result<String, String> {
    let trimmed = rel.trim().replace('\\', "/");
    let trimmed = trimmed.trim_matches('/');
    if trimmed.is_empty() {
        return Err("文件夹不能为空".to_string());
    }
    if trimmed == "." {
        return Err("不支持参考图根目录，请选择子文件夹".to_string());
    }
    let mut parts: Vec<String> = Vec::new();
    for part in trimmed.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(format!("文件夹路径不合法（不允许上级目录）：{}", rel));
        }
        if part.contains(':') {
            return Err(format!("文件夹路径不合法（不允许盘符）：{}", rel));
        }
        parts.push(part.to_string());
    }
    if parts.is_empty() {
        return Err("文件夹不能为空".to_string());
    }
    Ok(parts.join("/"))
}

fn rel_to_path(rel: &str) -> PathBuf {
    PathBuf::from(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
}

fn output_dir(root: &Path, kind: &str, rel: &str) -> PathBuf {
    root.join("output").join(kind).join(rel_to_path(rel))
}

fn path_key(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// 直接包含在当前目录里的图片（按文件名排序）。
fn direct_images(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && is_supported_image(p))
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| {
        a.file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .cmp(&b.file_name().map(|n| n.to_string_lossy().to_lowercase()))
    });
    out
}

fn recursive_images(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let ft = match entry.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            if ft.is_dir() {
                walk(&path, out);
            } else if ft.is_file() && is_supported_image(&path) {
                out.push(path);
            }
        }
    }
    if dir.is_dir() {
        walk(dir, &mut out);
    }
    out.sort_by(|a, b| path_key(a).cmp(&path_key(b)));
    out
}

fn count_recursive_images(dir: &Path) -> i64 {
    recursive_images(dir).len() as i64
}

fn known_meta_file(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()).unwrap_or(""),
        "prompt.txt" | "references.json" | "task.json" | "task.meta.json"
    )
}

fn timestamp_prefix(name: &str) -> Option<String> {
    // 轮次目录：yyyyMMdd_HHmmss_fff（允许 _N 冲突后缀）
    let bytes = name.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let base = &name[..19];
    let mut chars = base.chars();
    for (i, ch) in chars.by_ref().enumerate() {
        if i == 8 || i == 15 {
            if ch != '_' {
                return None;
            }
        } else if !ch.is_ascii_digit() {
            return None;
        }
    }
    let rest = &name[19..];
    if rest.is_empty() || (rest.starts_with('_') && rest[1..].chars().all(|c| c.is_ascii_digit())) {
        Some(base.to_string())
    } else {
        None
    }
}

fn mtime_prefix(path: &Path) -> String {
    path.metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .map(|t| {
            chrono::DateTime::<Local>::from(t)
                .format("%Y%m%d_%H%M%S_%3f")
                .to_string()
        })
        .unwrap_or_else(|| Local::now().format("%Y%m%d_%H%M%S_%3f").to_string())
}

// ===== 文件夹排序（数字前缀优先，与 sidecar 抽图规则一致） =====

fn numeric_prefix(name: &str) -> Option<u64> {
    let digits: String = name.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let rest = &name[digits.len()..];
    if rest.is_empty() || rest.starts_with([' ', '.', '_', '-']) {
        digits.parse().ok()
    } else {
        None
    }
}

/// 排序键：编号文件夹按数值升序在前，其余按路径字典序在后。
pub(crate) fn folder_sort_key(rel: &str) -> (u8, u64, String) {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    match numeric_prefix(base) {
        Some(n) => (0, n, rel.to_lowercase()),
        None => (1, 0, rel.to_lowercase()),
    }
}

pub(crate) fn sort_folder_rels(rels: &mut [String]) {
    rels.sort_by_key(|rel| folder_sort_key(rel));
}

// ===== 工作文件夹总览 =====

#[derive(Clone, Serialize)]
pub struct WorkFolder {
    pub relative_path: String,
    pub path: String,
    pub in_references: bool,
    pub reference_count: i64,
    pub staging_count: i64,
    pub library_count: i64,
    pub profile: FolderProfile,
    pub active_task_id: Option<i64>,
    pub active_task_status: Option<String>,
}

fn active_task_for_folder(conn: &rusqlite::Connection, rel: &str) -> Option<(i64, String)> {
    conn.query_row(
        "SELECT id, status FROM tasks WHERE folder_path = ?1 AND status NOT IN ('completed','failed','cancelled') ORDER BY id DESC LIMIT 1",
        [rel],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )
    .ok()
}

/// 递归列出成片库里“直接包含图片”的文件夹；根目录（"."）不算文件夹。
/// 根目录残留文件按约定忽略：不删除、不展示、不参与组装。
fn library_folders_fs(root: &Path) -> Vec<(String, PathBuf, i64)> {
    let base = root.join("output").join(LIBRARY_DIR);
    let mut out = Vec::new();
    fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf, i64)>) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return,
        };
        let mut subdirs = Vec::new();
        let mut images = 0i64;
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(t) if t.is_dir() => subdirs.push(path),
                Ok(t) if t.is_file() && is_supported_image(&path) => images += 1,
                _ => {}
            }
        }
        if images > 0 && dir != base {
            let rel = relative_under(base, dir);
            out.push((rel, dir.to_path_buf(), images));
        }
        for sub in subdirs {
            walk(&sub, base, out);
        }
    }
    if base.is_dir() {
        walk(&base, &base, &mut out);
    }
    out
}

#[tauri::command(rename_all = "snake_case")]
pub async fn project_work_folders(project_id: i64) -> Result<Vec<WorkFolder>, String> {
    let root = project_root_by_id(project_id)?;
    let stats = scan_reference_stats(&root);
    let profiles = load_profiles(&root);
    let mut map: BTreeMap<String, WorkFolder> = BTreeMap::new();

    // 只支持 references 子目录：根目录（"."）与非法相对路径直接跳过
    for folder in &stats.folders {
        let rel = match normalize_rel(&folder.relative_path) {
            Ok(rel) => rel,
            Err(_) => continue,
        };
        map.insert(
            rel.clone(),
            WorkFolder {
                relative_path: rel,
                path: folder.path.clone(),
                in_references: true,
                reference_count: folder.image_count,
                staging_count: 0,
                library_count: 0,
                profile: FolderProfile::default(),
                active_task_id: None,
                active_task_status: None,
            },
        );
    }
    for (rel, path, images) in library_folders_fs(&root) {
        let entry = map.entry(rel.clone()).or_insert(WorkFolder {
            relative_path: rel.clone(),
            path: display_to_string(&path),
            in_references: false,
            reference_count: 0,
            staging_count: 0,
            library_count: 0,
            profile: FolderProfile::default(),
            active_task_id: None,
            active_task_status: None,
        });
        entry.library_count = images;
    }

    let mut out: Vec<WorkFolder> = map.into_values().collect();
    let conn = get_connection().ok();
    for item in &mut out {
        item.profile = profiles.folders.get(&item.relative_path).cloned().unwrap_or_default();
        item.staging_count = count_recursive_images(&output_dir(&root, STAGING_DIR, &item.relative_path));
        // 成片库只认该文件夹自己的直接图片（完成移动时是扁平的）
        item.library_count = item.library_count.max(direct_images(&output_dir(&root, LIBRARY_DIR, &item.relative_path)).len() as i64);
        let active = conn
            .as_ref()
            .and_then(|c| active_task_for_folder(c, &item.relative_path));
        item.active_task_id = active.as_ref().map(|(id, _)| *id);
        item.active_task_status = active.map(|(_, status)| status);
    }
    out.sort_by_key(|f| folder_sort_key(&f.relative_path));
    Ok(out)
}

fn display_to_string(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

fn validate_count(value: Option<i64>, label: &str) -> Result<Option<i64>, String> {
    match value {
        Some(v) if !(1..=20).contains(&v) => Err(format!("{}必须在 1-20 之间", label)),
        other => Ok(other),
    }
}

/// 保存单个文件夹的提示词/参数配置；文件夹必须真实存在于 references 下。
#[tauri::command(rename_all = "snake_case")]
pub async fn folder_profile_set(
    project_id: i64,
    folder: String,
    profile: FolderProfile,
) -> Result<FolderProfile, String> {
    let root = project_root_by_id(project_id)?;
    let rel = normalize_rel(&folder)?;
    let refs = canonical_references(&root)?;
    let target = ensure_within(&refs, &refs.join(rel_to_path(&rel)))?;
    if !target.is_dir() {
        return Err(format!("参考文件夹不存在：{}", rel));
    }

    let mut cleaned = profile;
    // 一个文件夹可以有多个提示词，每轮随机抽取一条；旧版单条 prompt 合并进列表后清空
    cleaned.prompts = merged_prompts(std::mem::take(&mut cleaned.prompts), cleaned.prompt.as_deref());
    cleaned.prompt = None;
    let gen = validate_gen_params(&crate::models::GenParams {
        model: cleaned.model.clone(),
        ratio: cleaned.ratio.clone(),
        style: cleaned.style.clone(),
    })?;
    cleaned.model = gen.model;
    cleaned.ratio = gen.ratio;
    cleaned.style = gen.style;
    cleaned.reference_count = validate_count(cleaned.reference_count, "参考图数量")?;
    cleaned.expected_images = validate_count(cleaned.expected_images, "预期生成张数")?;

    let mut file = load_profiles(&root);
    file.version = profiles_version();
    file.folders.insert(rel, cleaned.clone());
    save_profiles(&root, &file)?;
    Ok(cleaned)
}

// ===== 待筛选 =====

#[derive(Clone, Serialize)]
pub struct StagingImage {
    pub file: String,
    pub relative_path: String,
    pub path: String,
    pub size: i64,
    pub modified: Option<String>,
    /// 最近一层轮次目录名（便于分组展示）
    pub round: Option<String>,
}

fn staging_base(root: &Path, rel: &str) -> PathBuf {
    output_dir(root, STAGING_DIR, rel)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn staging_images(project_id: i64, folder: String) -> Result<Vec<StagingImage>, String> {
    let root = project_root_by_id(project_id)?;
    let rel = normalize_rel(&folder)?;
    let base = staging_base(&root, &rel);
    if !base.is_dir() {
        return Ok(Vec::new());
    }
    let base_canon = base.canonicalize().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for path in recursive_images(&base_canon) {
        let canonical = match path.canonicalize() {
            Ok(p) => p,
            Err(_) => continue,
        };
        if !canonical.starts_with(&base_canon) {
            continue;
        }
        let metadata = match std::fs::metadata(&canonical) {
            Ok(m) => m,
            Err(_) => continue,
        };
        out.push(StagingImage {
            file: canonical
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            relative_path: relative_under(&base_canon, &canonical),
            path: canonical.to_string_lossy().to_string(),
            size: metadata.len() as i64,
            modified: modified_rfc3339(&metadata),
            round: canonical
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string()),
        });
    }
    out.sort_by(|a, b| a.relative_path.to_lowercase().cmp(&b.relative_path.to_lowercase()));
    Ok(out)
}

/// 从轮次 task.json 的 images 列表里移除被删文件（保持元数据与磁盘一致）。
fn remove_from_round_meta(round_dir: &Path, file_name: &str) {
    let meta_path = round_dir.join("task.json");
    let text = match std::fs::read_to_string(&meta_path) {
        Ok(t) => t,
        Err(_) => return,
    };
    let mut value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return,
    };
    if let Some(images) = value.get_mut("images").and_then(|v| v.as_array_mut()) {
        images.retain(|item| item.get("file").and_then(|v| v.as_str()) != Some(file_name));
        if let Ok(pretty) = serde_json::to_string_pretty(&value) {
            let _ = std::fs::write(&meta_path, pretty);
        }
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn staging_delete_image(project_id: i64, folder: String, path: String) -> Result<(), String> {
    let root = project_root_by_id(project_id)?;
    let rel = normalize_rel(&folder)?;
    let base = staging_base(&root, &rel)
        .canonicalize()
        .map_err(|_| "待筛选目录不存在".to_string())?;
    let target = ensure_within(&base, Path::new(&path))?;
    if !target.is_file() || !is_supported_image(&target) {
        return Err("不是有效的图片文件".to_string());
    }
    std::fs::remove_file(&target).map_err(|e| format!("删除图片失败：{}", e))?;

    let key = path_key(&target);
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut round_dir = target.parent().map(|p| p.to_path_buf());
    // 向上找含 task.json 的轮次目录
    while let Some(dir) = round_dir.clone() {
        if !dir.starts_with(&base) || dir == base {
            round_dir = None;
            break;
        }
        if dir.join("task.json").is_file() {
            break;
        }
        round_dir = dir.parent().map(|p| p.to_path_buf());
    }
    if let Some(dir) = round_dir {
        remove_from_round_meta(&dir, &file_name);
    }

    if let Ok(conn) = get_connection() {
        let row: Option<(i64, i64)> = conn
            .query_row(
                "SELECT id, task_round_id FROM task_images WHERE lower(replace(saved_path, '\\', '/')) = ?1 LIMIT 1",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        if let Some((image_id, round_id)) = row {
            let _ = conn.execute("DELETE FROM task_images WHERE id = ?1", [image_id]);
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM task_images WHERE task_round_id = ?1 AND download_status = 'verified'",
                    [round_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let _ = conn.execute(
                "UPDATE task_rounds SET success_count = ?1 WHERE id = ?2",
                rusqlite::params![count, round_id],
            );
            let account_id: Option<i64> = conn
                .query_row(
                    "SELECT t.account_id FROM task_rounds tr JOIN tasks t ON tr.task_id = t.id WHERE tr.id = ?1",
                    [round_id],
                    |r| r.get(0),
                )
                .ok()
                .flatten();
            if let Some(account_id) = account_id {
                let _ = crate::task_scheduler::refresh_account_persisted_stats(&conn, account_id);
            }
        }
    }
    Ok(())
}

#[derive(Serialize)]
pub struct StagingCompleteResult {
    pub moved: i64,
    pub library_dir: String,
}

/// 清理移动后只剩元数据的轮次/任务目录（不删除任何图片，也不删除未知文件）。
fn prune_dir_chain(base: &Path, start: &Path) {
    let mut cur = start.to_path_buf();
    while cur != base && cur.starts_with(base) {
        let entries: Vec<std::path::PathBuf> = match std::fs::read_dir(&cur) {
            Ok(e) => e.flatten().map(|x| x.path()).collect(),
            Err(_) => return,
        };
        let has_dir = entries.iter().any(|p| p.is_dir());
        let has_image = entries.iter().any(|p| p.is_file() && is_supported_image(p));
        let has_unknown = entries
            .iter()
            .any(|p| p.is_file() && !is_supported_image(p) && !known_meta_file(p));
        if has_dir || has_image || has_unknown {
            return;
        }
        for entry in &entries {
            if entry.is_file() && known_meta_file(entry) {
                let _ = std::fs::remove_file(entry);
            }
        }
        if std::fs::remove_dir(&cur).is_err() {
            return;
        }
        cur = match cur.parent() {
            Some(p) => p.to_path_buf(),
            None => return,
        };
    }
}

/// 把待筛选里的图片全部移动到成片库（文件名带生成时间前缀）。
/// 不删除任何图片；移动后只剩元数据的轮次目录会被清理。
pub(crate) fn staging_complete_impl(
    root: &Path,
    rel: &str,
    conn: &rusqlite::Connection,
) -> Result<StagingCompleteResult, String> {
    if let Some((task_id, _)) = active_task_for_folder(conn, rel) {
        return Err(format!("该文件夹还有任务在执行（#{}），请等待完成后再点「完成」", task_id));
    }
    let base = staging_base(root, rel);
    let dest_dir = output_dir(root, LIBRARY_DIR, rel);
    if !base.is_dir() {
        return Ok(StagingCompleteResult {
            moved: 0,
            library_dir: dest_dir.to_string_lossy().to_string(),
        });
    }
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("创建成片库目录失败：{}", e))?;
    let base_canon = base.canonicalize().map_err(|e| e.to_string())?;

    let mut moved = 0i64;
    for source in recursive_images(&base_canon) {
        let canonical = match source.canonicalize() {
            Ok(p) => p,
            Err(_) => continue,
        };
        if !canonical.starts_with(&base_canon) || !canonical.is_file() {
            continue;
        }
        let parent_name = canonical
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let prefix = timestamp_prefix(&parent_name).unwrap_or_else(|| mtime_prefix(&canonical));
        let stem = canonical
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "image".to_string());
        let ext = canonical
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let desired = dest_dir.join(format!("{}_{}{}", prefix, stem, ext));
        let target = match unique_destination(&desired) {
            Some(t) => t,
            None => return Err(format!("成片库同名文件过多：{}", desired.display())),
        };
        std::fs::rename(&canonical, &target)
            .map_err(|e| format!("移动到成片库失败（已移动 {} 张）：{}", moved, e))?;
        moved += 1;
        let old_key = path_key(&canonical);
        let _ = conn.execute(
            "UPDATE task_images SET saved_path = ?1 WHERE lower(replace(saved_path, '\\', '/')) = ?2",
            rusqlite::params![target.to_string_lossy().to_string(), old_key],
        );
        if let Some(parent) = canonical.parent() {
            prune_dir_chain(&base_canon, parent);
        }
    }

    Ok(StagingCompleteResult {
        moved,
        library_dir: dest_dir.to_string_lossy().to_string(),
    })
}

#[tauri::command(rename_all = "snake_case")]
pub async fn staging_complete(project_id: i64, folder: String) -> Result<StagingCompleteResult, String> {
    let root = project_root_by_id(project_id)?;
    let rel = normalize_rel(&folder)?;
    let conn = get_connection()?;
    staging_complete_impl(&root, &rel, &conn)
}

// ===== 成片库 =====

#[derive(Clone, Serialize)]
pub struct LibraryFolder {
    pub relative_path: String,
    pub path: String,
    pub image_count: i64,
}

#[derive(Clone, Serialize)]
pub struct LibraryImage {
    pub file: String,
    pub path: String,
    pub size: i64,
    pub modified: Option<String>,
}

#[tauri::command(rename_all = "snake_case")]
pub async fn library_folders(project_id: i64) -> Result<Vec<LibraryFolder>, String> {
    let root = project_root_by_id(project_id)?;
    let mut items: Vec<LibraryFolder> = library_folders_fs(&root)
        .into_iter()
        .map(|(rel, path, count)| LibraryFolder {
            relative_path: rel,
            path: display_to_string(&path),
            image_count: count,
        })
        .collect();
    items.sort_by_key(|f| folder_sort_key(&f.relative_path));
    Ok(items)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn library_images(project_id: i64, folder: String) -> Result<Vec<LibraryImage>, String> {
    let root = project_root_by_id(project_id)?;
    let rel = normalize_rel(&folder)?;
    let dir = output_dir(&root, LIBRARY_DIR, &rel);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let base = dir.canonicalize().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for path in direct_images(&base) {
        let metadata = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        out.push(LibraryImage {
            file: path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            path: path.to_string_lossy().to_string(),
            size: metadata.len() as i64,
            modified: modified_rfc3339(&metadata),
        });
    }
    Ok(out)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn library_delete_image(project_id: i64, folder: String, path: String) -> Result<(), String> {
    let root = project_root_by_id(project_id)?;
    let rel = normalize_rel(&folder)?;
    let base = output_dir(&root, LIBRARY_DIR, &rel)
        .canonicalize()
        .map_err(|_| "成片库目录不存在".to_string())?;
    let target = ensure_within(&base, Path::new(&path))?;
    if !target.is_file() || !is_supported_image(&target) {
        return Err("不是有效的图片文件".to_string());
    }
    std::fs::remove_file(&target).map_err(|e| format!("删除图片失败：{}", e))
}

// ===== 旧文件夹数据迁移（参考文件夹改名后） =====

#[derive(Serialize)]
pub struct FolderMigrateResult {
    pub moved_staging: i64,
    pub moved_library: i64,
    pub profile_migrated: bool,
    pub records_updated: i64,
}

/// 把 src 下的图片扁平移动到 dst（保留时间戳顺序），并清理空的轮次目录。
/// keep_name=true 用于成片库（文件名本身已带时间戳）；false 用于待筛选。
fn move_images_flat(src: &Path, dst: &Path, keep_name: bool) -> Result<i64, String> {
    if !src.is_dir() {
        return Ok(0);
    }
    std::fs::create_dir_all(dst).map_err(|e| format!("创建目标目录失败：{}", e))?;
    let src_canon = src.canonicalize().map_err(|e| e.to_string())?;
    let dst_canon = dst.canonicalize().map_err(|e| e.to_string())?;
    let mut moved = 0i64;
    for source in recursive_images(&src_canon) {
        let canonical = match source.canonicalize() {
            Ok(p) => p,
            Err(_) => continue,
        };
        if !canonical.starts_with(&src_canon) || !canonical.is_file() {
            continue;
        }
        let parent_name = canonical
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let stem = canonical
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "image".to_string());
        let ext = canonical
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let desired = if keep_name {
            dst_canon.join(
                canonical
                    .file_name()
                    .map(|n| n.to_os_string())
                    .unwrap_or_else(|| std::ffi::OsString::from(format!("{}{}", stem, ext))),
            )
        } else {
            let prefix = timestamp_prefix(&parent_name).unwrap_or_else(|| mtime_prefix(&canonical));
            dst_canon.join(format!("{}_{}{}", prefix, stem, ext))
        };
        let target = unique_destination(&desired)
            .ok_or_else(|| format!("同名文件过多：{}", desired.display()))?;
        std::fs::rename(&canonical, &target)
            .map_err(|e| format!("移动失败（已移动 {} 张）：{}", moved, e))?;
        moved += 1;
        if let Some(parent) = canonical.parent() {
            prune_dir_chain(&src_canon, parent);
        }
    }
    let _ = std::fs::remove_dir(&src_canon);
    Ok(moved)
}

/// 参考文件夹改名后，把旧路径下的配置/待筛选/成片库合并到新路径。
/// 仅做移动，不删除任何图片；旧路径必须已经不在 references 中。
pub(crate) fn migrate_folder_data_impl(
    root: &Path,
    from: &str,
    to: &str,
    conn: &rusqlite::Connection,
) -> Result<FolderMigrateResult, String> {
    let from = normalize_rel(from)?;
    let to = normalize_rel(to)?;
    if from == to {
        return Err("旧文件夹与新文件夹相同".to_string());
    }
    let refs = root.join("references");
    if refs.join(rel_to_path(&from)).exists() {
        return Err(format!("旧文件夹仍在参考图目录里：{}", from));
    }
    if !refs.join(rel_to_path(&to)).is_dir() {
        return Err(format!("目标参考文件夹不存在：{}", to));
    }
    if let Some((task_id, _)) = active_task_for_folder(conn, &from) {
        return Err(format!("旧文件夹还有任务在执行（#{}），请等待完成", task_id));
    }
    if let Some((task_id, _)) = active_task_for_folder(conn, &to) {
        return Err(format!("目标文件夹还有任务在执行（#{}），请等待完成", task_id));
    }

    let moved_staging = move_images_flat(
        &output_dir(root, STAGING_DIR, &from),
        &output_dir(root, STAGING_DIR, &to),
        false,
    )?;
    let moved_library = move_images_flat(
        &output_dir(root, LIBRARY_DIR, &from),
        &output_dir(root, LIBRARY_DIR, &to),
        true,
    )?;

    let mut profile_migrated = false;
    let mut profiles = load_profiles(root);
    if let Some(old) = profiles.folders.remove(&from) {
        let entry = profiles.folders.entry(to.clone()).or_default();
        if entry.prompts.is_empty() {
            entry.prompts = profile_prompts(&old);
        }
        if entry.model.is_none() {
            entry.model = old.model;
        }
        if entry.ratio.is_none() {
            entry.ratio = old.ratio;
        }
        if entry.style.is_none() {
            entry.style = old.style;
        }
        if entry.reference_count.is_none() {
            entry.reference_count = old.reference_count;
        }
        if entry.expected_images.is_none() {
            entry.expected_images = old.expected_images;
        }
        profile_migrated = true;
        save_profiles(root, &profiles)?;
    }

    let old_staging = output_dir(root, STAGING_DIR, &from).to_string_lossy().to_string();
    let new_staging = output_dir(root, STAGING_DIR, &to).to_string_lossy().to_string();
    let old_library = output_dir(root, LIBRARY_DIR, &from).to_string_lossy().to_string();
    let new_library = output_dir(root, LIBRARY_DIR, &to).to_string_lossy().to_string();
    let mut records_updated = 0i64;
    records_updated += conn
        .execute("UPDATE tasks SET folder_path = ?1 WHERE folder_path = ?2", rusqlite::params![to, from])
        .unwrap_or(0) as i64;
    for (table, column, old_prefix, new_prefix) in [
        ("task_rounds", "output_dir", &old_staging, &new_staging),
        ("task_images", "saved_path", &old_staging, &new_staging),
        ("task_images", "saved_path", &old_library, &new_library),
        ("live_photo_batch_images", "source_path", &old_library, &new_library),
    ] {
        let sql = format!(
            "UPDATE {} SET {} = replace({}, ?1, ?2) WHERE {} LIKE ?3",
            table, column, column, column
        );
        records_updated += conn
            .execute(&sql, rusqlite::params![old_prefix, new_prefix, format!("{}%", old_prefix)])
            .unwrap_or(0) as i64;
    }

    Ok(FolderMigrateResult {
        moved_staging,
        moved_library,
        profile_migrated,
        records_updated,
    })
}

/// 参考文件夹改名后，把旧路径下的配置与成片数据迁移到新文件夹（仅移动，不删除图片）。
#[tauri::command(rename_all = "snake_case")]
pub async fn folder_data_migrate(
    project_id: i64,
    from: String,
    to: String,
) -> Result<FolderMigrateResult, String> {
    let root = project_root_by_id(project_id)?;
    let conn = get_connection()?;
    migrate_folder_data_impl(&root, &from, &to, &conn)
}

// ===== 组装 =====

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlannedImage {
    pub seq: i64,
    pub group_no: i64,
    pub folder: String,
    pub file_name: String,
}

/// 纯函数：按文件夹顺序轮转规划一批图片。
/// folders 必须已按展示顺序排好，每个文件夹的候选文件已排序；
/// 每个元组为（相对路径，每组抽取张数，候选文件）。
/// 每组内每个文件夹抽取对应张数，组数上限为各文件夹「剩余数量 ÷ 每组张数」的最小值。
pub(crate) fn plan_assembly(
    folders: &[(String, i64, Vec<String>)],
    groups: i64,
) -> Result<(i64, Vec<PlannedImage>), String> {
    if folders.is_empty() {
        return Err("成片库里没有可组装的文件夹".to_string());
    }
    if groups < 1 {
        return Err("组数至少为 1".to_string());
    }
    if let Some((rel, _, _)) = folders.iter().find(|(_, _, files)| files.is_empty()) {
        return Err(format!("请先补这个文件夹：{}", rel));
    }
    let max_groups = folders
        .iter()
        .map(|(_, per_group, files)| (files.len() as i64) / (*per_group).max(1))
        .min()
        .unwrap_or(0);
    let actual = groups.min(max_groups);
    let mut items = Vec::new();
    let mut seq = 0i64;
    for group in 1..=actual {
        for (folder, per_group, files) in folders {
            for j in 0..*per_group {
                seq += 1;
                let idx = ((group - 1) * per_group + j) as usize;
                if idx >= files.len() {
                    return Err(format!("文件夹 {} 的成片不足，无法抽取第 {} 组", folder, group));
                }
                items.push(PlannedImage {
                    seq,
                    group_no: group,
                    folder: folder.clone(),
                    file_name: files[idx].clone(),
                });
            }
        }
    }
    Ok((actual, items))
}

#[derive(Serialize)]
pub struct AssembleResult {
    pub batch_id: i64,
    pub name: String,
    pub input_dir: String,
    pub groups: i64,
    pub folder_count: i64,
    pub total_images: i64,
    pub max_groups: i64,
    pub clamped: bool,
}

/// 分配批次目录名：项目名-MMDD-hhmm，冲突时追加 -2、-3…
pub(crate) fn allocate_batch_name(
    project_name: &str,
    stamp: &str,
    taken: &BTreeSet<String>,
) -> String {
    let base = format!(
        "{}-{}",
        crate::task_scheduler::sanitize_dir_component(project_name),
        stamp
    );
    let mut candidate = base.clone();
    let mut n = 2;
    while taken.contains(&candidate.to_lowercase()) {
        candidate = format!("{}-{}", base, n);
        n += 1;
    }
    candidate
}

fn batch_names_taken(conn: &rusqlite::Connection, root: &Path) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Ok(mut stmt) = conn.prepare("SELECT name FROM live_photo_batches") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for name in rows.flatten() {
                set.insert(name.to_lowercase());
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(root.join("output").join(LIVEPHOTO_DIR)) {
        for entry in entries.flatten() {
            set.insert(entry.file_name().to_string_lossy().to_lowercase());
        }
    }
    set
}

/// 一组可用成片：library 下的文件夹 + 每组抽取张数 + 已排序的文件名。
fn library_folder_files(
    root: &Path,
    allocs: &[(String, i64)],
) -> Result<Vec<(String, i64, Vec<String>)>, String> {
    let mut out = Vec::new();
    for (rel, per_group) in allocs {
        let rel = normalize_rel(rel)?;
        let dir = output_dir(root, LIBRARY_DIR, &rel);
        let files: Vec<String> = direct_images(&dir)
            .iter()
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
            .collect();
        out.push((rel, *per_group, files));
    }
    Ok(out)
}

fn all_library_rels(root: &Path) -> Vec<String> {
    let mut rels: Vec<String> = library_folders_fs(root)
        .into_iter()
        .map(|(rel, _, _)| rel)
        .collect();
    sort_folder_rels(&mut rels);
    rels
}

/// 组装一批（可测试的核心实现）：把成片库里的图移动到 _livephoto/<批次>/，
/// 顺序命名 001…，清单入库。任何一步移动失败都会尝试把已移动的文件移回原处。
/// per_group：文件夹 → 每组抽取张数（未指定的文件夹默认 1）。
pub(crate) fn assemble_batch_impl(
    root: &Path,
    project_id: i64,
    project_name: &str,
    folders: &[String],
    per_group: &HashMap<String, i64>,
    groups: i64,
    conn: &rusqlite::Connection,
) -> Result<AssembleResult, String> {
    let mut rels: Vec<String> = if folders.is_empty() {
        all_library_rels(&root)
    } else {
        folders
            .iter()
            .map(|f| normalize_rel(f))
            .collect::<Result<Vec<_>, _>>()?
    };
    if rels.is_empty() {
        return Err("成片库里没有可组装的文件夹".to_string());
    }
    sort_folder_rels(&mut rels);
    rels.dedup();
    // 键与前端的相对路径一致，但统一归一化后匹配，容错大小写/斜杠差异
    let mut per_group_norm: HashMap<String, i64> = HashMap::new();
    for (rel, count) in per_group {
        if *count < 1 {
            return Err(format!("文件夹 {} 的每组抽取数量至少为 1", rel));
        }
        per_group_norm.insert(normalize_rel(rel)?, *count);
    }
    let allocs: Vec<(String, i64)> = rels
        .iter()
        .map(|rel| (rel.clone(), per_group_norm.get(rel).copied().unwrap_or(1)))
        .collect();
    let folder_files = library_folder_files(root, &allocs)?;
    let max_groups = folder_files
        .iter()
        .map(|(_, per, f)| (f.len() as i64) / (*per).max(1))
        .min()
        .unwrap_or(0);
    let (actual_groups, plan) = plan_assembly(&folder_files, groups)?;
    let clamped = groups > actual_groups;

    let stamp = Local::now().format("%m%d-%H%M").to_string();
    let name = allocate_batch_name(project_name, &stamp, &batch_names_taken(conn, root));
    let input_dir = root.join("output").join(LIVEPHOTO_DIR).join(&name);
    std::fs::create_dir_all(&input_dir).map_err(|e| format!("创建批次目录失败：{}", e))?;

    // 先把批次与清单写入数据库（崩溃后可据此对账），再移动文件
    let batch_id = {
        conn.execute(
            "INSERT INTO live_photo_batches (project_id, name, input_dir, status, groups, folder_count, total_images, created_at)
             VALUES (?1, ?2, ?3, 'assembling', ?4, ?5, ?6, ?7)",
            rusqlite::params![
                project_id,
                name,
                input_dir.to_string_lossy().to_string(),
                actual_groups,
                rels.len() as i64,
                plan.len() as i64,
                Utc::now().to_rfc3339()
            ],
        )
        .map_err(|e| e.to_string())?;
        let id = conn.last_insert_rowid();
        for item in &plan {
            let source = output_dir(root, LIBRARY_DIR, &item.folder).join(&item.file_name);
            conn.execute(
                "INSERT INTO live_photo_batch_images (batch_id, seq, group_no, folder, source_path, file_name, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'planned')",
                rusqlite::params![
                    id,
                    item.seq,
                    item.group_no,
                    item.folder,
                    source.to_string_lossy().to_string(),
                    format!(
                        "{:03}{}",
                        item.seq,
                        Path::new(&item.file_name)
                            .extension()
                            .map(|e| format!(".{}", e.to_string_lossy()))
                            .unwrap_or_default()
                    )
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        id
    };

    // 移动文件：失败时把已移动的移回
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for item in &plan {
        let source = output_dir(root, LIBRARY_DIR, &item.folder).join(&item.file_name);
        let target_name = format!(
            "{:03}{}",
            item.seq,
            Path::new(&item.file_name)
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default()
        );
        let target = input_dir.join(&target_name);
        match std::fs::rename(&source, &target) {
            Ok(()) => {
                moved.push((source, target));
                let _ = conn.execute(
                    "UPDATE live_photo_batch_images SET status = 'moved' WHERE batch_id = ?1 AND seq = ?2",
                    rusqlite::params![batch_id, item.seq],
                );
            }
            Err(e) => {
                // 回滚已移动的文件
                let mut rolled_back = true;
                for (src, dst) in moved.iter().rev() {
                    if std::fs::rename(dst, src).is_err() {
                        rolled_back = false;
                    }
                }
                if rolled_back {
                    let _ = conn.execute("DELETE FROM live_photo_batch_images WHERE batch_id = ?1", [batch_id]);
                    let _ = conn.execute("DELETE FROM live_photo_batches WHERE id = ?1", [batch_id]);
                    let _ = std::fs::remove_dir(&input_dir);
                    return Err(format!("移动图片失败，已全部还原：{}", e));
                }
                let _ = conn.execute(
                    "UPDATE live_photo_batches SET status = 'failed', error = ?1, finished_at = ?2 WHERE id = ?3",
                    rusqlite::params![format!("移动图片失败且未能全部还原：{}", e), Utc::now().to_rfc3339(), batch_id],
                );
                return Err(format!(
                    "移动图片失败，且未能全部还原。批次 #{} 保留在 _livephoto 中，请手动检查：{}",
                    batch_id, e
                ));
            }
        }
    }
    let _ = conn.execute(
        "UPDATE live_photo_batches SET status = 'assembled' WHERE id = ?1",
        [batch_id],
    );

    Ok(AssembleResult {
        batch_id,
        name,
        input_dir: input_dir.to_string_lossy().to_string(),
        groups: actual_groups,
        folder_count: rels.len() as i64,
        total_images: plan.len() as i64,
        max_groups,
        clamped,
    })
}

#[tauri::command(rename_all = "snake_case")]
pub async fn live_photo_assemble(
    project_id: i64,
    folders: Vec<String>,
    groups: i64,
    per_group: Option<HashMap<String, i64>>,
) -> Result<AssembleResult, String> {
    let root = project_root_by_id(project_id)?;
    let conn = get_connection()?;
    let project_name: String = conn
        .query_row("SELECT name FROM projects WHERE id = ?1", [project_id], |r| r.get(0))
        .map_err(|_| "项目不存在".to_string())?;
    let per_group = per_group.unwrap_or_default();
    assemble_batch_impl(&root, project_id, &project_name, &folders, &per_group, groups, &conn)
}

// ===== 批次记录 =====

#[derive(Clone, Serialize)]
pub struct Batch {
    pub id: i64,
    pub project_id: i64,
    pub name: String,
    pub input_dir: String,
    pub output_dir: Option<String>,
    pub status: String,
    pub groups: i64,
    pub folder_count: i64,
    pub total_images: i64,
    pub success: i64,
    pub failed: i64,
    pub error: Option<String>,
    pub originals_deleted: Option<i64>,
    pub created_at: String,
    pub finished_at: Option<String>,
}

fn batch_row(row: &rusqlite::Row) -> rusqlite::Result<Batch> {
    Ok(Batch {
        id: row.get(0)?,
        project_id: row.get(1)?,
        name: row.get(2)?,
        input_dir: row.get(3)?,
        output_dir: row.get(4)?,
        status: row.get(5)?,
        groups: row.get(6)?,
        folder_count: row.get(7)?,
        total_images: row.get(8)?,
        success: row.get(9)?,
        failed: row.get(10)?,
        error: row.get(11)?,
        originals_deleted: row.get(12)?,
        created_at: row.get(13)?,
        finished_at: row.get(14)?,
    })
}

const BATCH_COLUMNS: &str = "id, project_id, name, input_dir, output_dir, status, groups, folder_count, total_images, success, failed, error, originals_deleted, created_at, finished_at";

pub(crate) fn batch_by_id(id: i64) -> Result<Batch, String> {
    let conn = get_connection()?;
    conn.query_row(
        &format!("SELECT {} FROM live_photo_batches WHERE id = ?1", BATCH_COLUMNS),
        [id],
        batch_row,
    )
    .map_err(|e| format!("批次不存在：{}", e))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn live_photo_batches(project_id: i64) -> Result<Vec<Batch>, String> {
    let conn = get_connection()?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {} FROM live_photo_batches WHERE project_id = ?1 ORDER BY id DESC",
            BATCH_COLUMNS
        ))
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map([project_id], batch_row).map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn live_photo_batch_open(batch_id: i64) -> Result<(), String> {
    let batch = batch_by_id(batch_id)?;
    let dir = PathBuf::from(&batch.input_dir);
    if !dir.is_dir() {
        return Err(format!("批次目录不存在：{}", dir.display()));
    }
    open_in_file_manager(&dir)
}

/// 启动对账：上次组装到一半的批次，按清单继续移动或标记失败。
/// 绝不重新复制文件，也绝不删除源文件。
pub fn reconcile_assembling_batches() -> Result<(), String> {
    let conn = get_connection()?;
    let batches: Vec<(i64, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, input_dir FROM live_photo_batches WHERE status = 'assembling'")
            .map_err(|e| e.to_string())?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        rows
    };
    for (batch_id, input_dir) in batches {
        let input = PathBuf::from(&input_dir);
        let rows: Vec<(i64, String, String)> = {
            let mut stmt = conn
                .prepare("SELECT seq, source_path, file_name FROM live_photo_batch_images WHERE batch_id = ?1 ORDER BY seq")
                .map_err(|e| e.to_string())?;
            let mapped = stmt.query_map([batch_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            mapped
        };
        let mut problem: Option<String> = None;
        for (seq, source, file_name) in &rows {
            let src = PathBuf::from(source);
            let dst = input.join(file_name);
            if src.is_file() && !dst.exists() {
                if let Err(e) = std::fs::rename(&src, &dst) {
                    problem = Some(format!("#{} 移动失败：{}", seq, e));
                    break;
                }
            } else if !src.exists() && dst.is_file() {
                // 已完成
            } else if src.exists() && dst.exists() {
                problem = Some(format!("#{} 源文件与目标文件同时存在", seq));
                break;
            } else {
                problem = Some(format!("#{} 源文件与目标文件都不存在", seq));
                break;
            }
        }
        match problem {
            None => {
                let _ = conn.execute(
                    "UPDATE live_photo_batches SET status = 'assembled' WHERE id = ?1",
                    [batch_id],
                );
            }
            Some(msg) => {
                let _ = conn.execute(
                    "UPDATE live_photo_batches SET status = 'failed', error = ?1, finished_at = ?2 WHERE id = ?3",
                    rusqlite::params![format!("启动对账失败：{}", msg), Utc::now().to_rfc3339(), batch_id],
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aig-workspace-{}-{}-{}",
            tag,
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn normalize_rel_rejects_escape_and_accepts_nested() {
        assert_eq!(normalize_rel("1-主图").unwrap(), "1-主图");
        assert_eq!(normalize_rel("a\\b/./c").unwrap(), "a/b/c");
        assert!(normalize_rel("..").is_err());
        assert!(normalize_rel("a/../../b").is_err());
        assert!(normalize_rel("C:/x").is_err());
        assert!(normalize_rel("   ").is_err());
    }

    #[test]
    fn folder_order_puts_numbered_first_by_value() {
        let mut rels = vec![
            "其他".to_string(),
            "10-细节".to_string(),
            "2-侧面".to_string(),
            "1-主图".to_string(),
        ];
        sort_folder_rels(&mut rels);
        assert_eq!(rels, vec!["1-主图", "2-侧面", "10-细节", "其他"]);
    }

    #[test]
    fn plan_assembly_round_robins_folders_in_order() {
        let folders = vec![
            ("1-主图".to_string(), 1, vec!["a1".into(), "a2".into(), "a3".into()]),
            ("2-侧面".to_string(), 1, vec!["b1".into(), "b2".into()]),
        ];
        let (groups, plan) = plan_assembly(&folders, 5).unwrap();
        assert_eq!(groups, 2, "组数取最小值");
        assert_eq!(plan.len(), 4);
        assert_eq!(plan[0].seq, 1);
        assert_eq!(plan[0].folder, "1-主图");
        assert_eq!(plan[1].seq, 2);
        assert_eq!(plan[1].folder, "2-侧面");
        assert_eq!(plan[2].group_no, 2);
        assert_eq!(plan[3].file_name, "b2");
    }

    #[test]
    fn plan_assembly_takes_per_folder_counts_within_each_group() {
        // 1-主图每组抽取 2 张，2-侧面每组抽取 3 张
        let folders = vec![
            ("1-主图".to_string(), 2, vec!["a1".into(), "a2".into(), "a3".into(), "a4".into()]),
            ("2-侧面".to_string(), 3, vec!["b1".into(), "b2".into(), "b3".into(), "b4".into(), "b5".into(), "b6".into()]),
        ];
        let (groups, plan) = plan_assembly(&folders, 2).unwrap();
        assert_eq!(groups, 2);
        assert_eq!(plan.len(), 10, "2 组 ×（2+3）张");
        let names: Vec<&str> = plan.iter().map(|p| p.file_name.as_str()).collect();
        assert_eq!(
            names,
            vec!["a1", "a2", "b1", "b2", "b3", "a3", "a4", "b4", "b5", "b6"]
        );
        assert!(plan[..5].iter().all(|p| p.group_no == 1));
        assert!(plan[5..].iter().all(|p| p.group_no == 2));
        // 组数上限受最大抽取数量限制：2-侧面剩余 6 ÷ 3 = 2 组
        let (clamped, plan) = plan_assembly(&folders, 5).unwrap();
        assert_eq!(clamped, 2);
        assert_eq!(plan.len(), 10);
    }

    #[test]
    fn plan_assembly_blocks_on_empty_folder() {
        let folders = vec![
            ("1-主图".to_string(), 1, vec!["a".into()]),
            ("2-侧面".to_string(), 1, vec![]),
        ];
        let err = plan_assembly(&folders, 1).unwrap_err();
        assert!(err.contains("请先补这个文件夹"), "{}", err);
        assert!(err.contains("2-侧面"), "{}", err);
    }

    #[test]
    fn plan_assembly_rejects_no_folders_and_zero_groups() {
        assert!(plan_assembly(&[], 1).is_err());
        let folders = vec![("a".to_string(), 1, vec!["x".into()])];
        assert!(plan_assembly(&folders, 0).is_err());
    }

    #[test]
    fn batch_name_uses_project_stamp_and_collision_suffix() {
        let mut taken = BTreeSet::new();
        let first = allocate_batch_name("兔耳帽", "1212-1530", &taken);
        assert_eq!(first, "兔耳帽-1212-1530");
        taken.insert(first.to_lowercase());
        let second = allocate_batch_name("兔耳帽", "1212-1530", &taken);
        assert_eq!(second, "兔耳帽-1212-1530-2");
        // 非法字符被清洗
        assert!(!allocate_batch_name("a/b:c", "1212-1530", &taken).contains('/'));
    }

    #[test]
    fn timestamp_prefix_only_accepts_round_dirs() {
        assert_eq!(timestamp_prefix("20261212_153000_123"), Some("20261212_153000_123".to_string()));
        assert_eq!(timestamp_prefix("20261212_153000_123_1"), Some("20261212_153000_123".to_string()));
        assert_eq!(timestamp_prefix("兔耳帽-2026-12-12"), None);
        assert_eq!(timestamp_prefix("20261212_153000"), None);
    }

    #[test]
    fn library_folders_ignore_root_level_files() {
        // 成片库根目录的残留文件不算工作文件夹：只忽略，不删除、不展示
        let root = temp_root("lib-root");
        let lib = root.join("output").join(LIBRARY_DIR);
        touch(&lib.join("orphan.png"));
        touch(&lib.join("1-主图").join("a.png"));
        let items = library_folders_fs(&root);
        let rels: Vec<&str> = items.iter().map(|(r, _, _)| r.as_str()).collect();
        assert_eq!(rels, vec!["1-主图"]);
        assert!(lib.join("orphan.png").is_file(), "根目录文件保持原样");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn profiles_round_trip_and_bad_json_falls_back() {
        let root = temp_root("profiles");
        let mut file = ProfilesFile::default();
        file.folders.insert(
            "1-主图".to_string(),
            FolderProfile {
                prompts: vec!["主图提示词A".to_string(), "主图提示词B".to_string()],
                model: Some("Seedream 4.5".to_string()),
                reference_count: Some(3),
                ..Default::default()
            },
        );
        save_profiles(&root, &file).unwrap();
        let loaded = load_profiles(&root);
        let profile = loaded.folders.get("1-主图").unwrap();
        assert_eq!(profile.prompts, vec!["主图提示词A".to_string(), "主图提示词B".to_string()]);
        assert_eq!(profile.reference_count, Some(3));

        std::fs::write(root.join(PROFILES_FILE), b"{ not json").unwrap();
        assert!(load_profiles(&root).folders.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_single_prompt_is_merged_into_prompt_list() {
        let root = temp_root("legacy-prompt");
        // 历史版本只写 prompt 字段
        std::fs::write(
            root.join(PROFILES_FILE),
            r#"{"version":1,"folders":{"1-主图":{"prompt":"  旧提示词  "}}}"#.as_bytes(),
        )
        .unwrap();
        let loaded = load_profiles(&root);
        let profile = loaded.folders.get("1-主图").unwrap();
        assert_eq!(profile.prompt, None, "旧字段读取后清空");
        assert_eq!(profile.prompts, vec!["旧提示词".to_string()]);

        // 再保存一次也不会把旧字段写回文件
        save_profiles(&root, &loaded).unwrap();
        let text = std::fs::read_to_string(root.join(PROFILES_FILE)).unwrap();
        assert!(!text.contains("\"prompt\""), "旧字段不再落盘：{}", text);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prompt_list_is_trimmed_deduped_and_random_pick_stays_in_list() {
        let profile = FolderProfile {
            prompts: vec![
                "  甲  ".to_string(),
                "".to_string(),
                "乙".to_string(),
                "甲".to_string(),
            ],
            ..Default::default()
        };
        assert_eq!(profile_prompts(&profile), vec!["甲".to_string(), "乙".to_string()]);
        for _ in 0..50 {
            let picked = pick_folder_prompt(&profile).expect("应能抽到提示词");
            assert!(picked == "甲" || picked == "乙", "抽出意外值：{}", picked);
        }
        assert_eq!(pick_folder_prompt(&FolderProfile::default()), None);
    }

    #[test]
    fn staging_complete_moves_via_real_impl_and_updates_db() {
        let root = temp_root("staging");
        let round = root
            .join("output")
            .join(STAGING_DIR)
            .join("1-主图")
            .join("task-a")
            .join("20261212_153000_123");
        touch(&round.join("001.png"));
        touch(&round.join("002.jpg"));
        std::fs::write(round.join("task.json"), b"{}").unwrap();

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::schema::create_tables(&conn).unwrap();
        conn.execute(
            "INSERT INTO tasks (id, name, created_at, updated_at) VALUES (1, 't', 't', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO task_rounds (id, task_id, round_number) VALUES (1, 1, 1)",
            [],
        )
        .unwrap();
        let source = round.join("001.png").canonicalize().unwrap();
        conn.execute(
            "INSERT INTO task_images (task_round_id, image_index, saved_path, download_status) VALUES (1, 1, ?1, 'verified')",
            [source.to_string_lossy().to_string()],
        )
        .unwrap();

        let result = staging_complete_impl(&root, "1-主图", &conn).unwrap();
        assert_eq!(result.moved, 2);
        let dest = root.join("output").join(LIBRARY_DIR).join("1-主图");
        assert!(dest.join("20261212_153000_123_001.png").is_file());
        assert!(dest.join("20261212_153000_123_002.jpg").is_file());
        // 只剩元数据的轮次目录被清理
        assert!(!round.exists());
        // 数据库里的 saved_path 跟着更新
        let saved: String = conn
            .query_row("SELECT saved_path FROM task_images WHERE task_round_id = 1", [], |r| r.get(0))
            .unwrap();
        assert!(saved.ends_with("20261212_153000_123_001.png"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_folder_data_moves_profile_staging_library_and_records() {
        let root = temp_root("migrate");
        std::fs::create_dir_all(root.join("references").join("1-新名")).unwrap();
        let lib_old = root.join("output").join(LIBRARY_DIR).join("1-旧名");
        touch(&lib_old.join("20261212_153000_123_001.png"));
        let round = root
            .join("output")
            .join(STAGING_DIR)
            .join("1-旧名")
            .join("task-a")
            .join("20261212_160000_000");
        touch(&round.join("001.png"));
        std::fs::write(round.join("task.json"), b"{}").unwrap();

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::schema::create_tables(&conn).unwrap();
        conn.execute(
            "INSERT INTO tasks (id, name, folder_path, status, created_at, updated_at) VALUES (1, 't', '1-旧名', 'completed', 't', 't')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO task_rounds (id, task_id, round_number, output_dir) VALUES (1, 1, 1, ?1)",
            [round.to_string_lossy().to_string()],
        )
        .unwrap();

        let mut file = ProfilesFile::default();
        file.folders.insert(
            "1-旧名".to_string(),
            FolderProfile {
                reference_count: Some(3),
                ..Default::default()
            },
        );
        save_profiles(&root, &file).unwrap();

        let result = migrate_folder_data_impl(&root, "1-旧名", "1-新名", &conn).unwrap();
        assert_eq!(result.moved_staging, 1);
        assert_eq!(result.moved_library, 1);
        assert!(result.profile_migrated);

        let target_lib = root.join("output").join(LIBRARY_DIR).join("1-新名");
        assert!(target_lib.join("20261212_153000_123_001.png").is_file());
        let target_staging = root.join("output").join(STAGING_DIR).join("1-新名");
        assert_eq!(recursive_images(&target_staging).len(), 1);
        assert!(!round.exists(), "只剩元数据的轮次目录应被清理");

        let loaded = load_profiles(&root);
        assert!(loaded.folders.get("1-旧名").is_none());
        assert_eq!(loaded.folders.get("1-新名").unwrap().reference_count, Some(3));

        let folder_path: Option<String> = conn
            .query_row("SELECT folder_path FROM tasks WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(folder_path.as_deref(), Some("1-新名"));
        let out_dir: String = conn
            .query_row("SELECT output_dir FROM task_rounds WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert!(out_dir.contains("1-新名"), "{}", out_dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn assemble_batch_takes_per_folder_counts_per_group() {
        let root = temp_root("assemble-per-group");
        let lib = root.join("output").join(LIBRARY_DIR);
        for f in ["a1", "a2", "a3", "a4"] {
            touch(&lib.join("1-主图").join(format!("{}.png", f)));
        }
        for f in ["b1", "b2", "b3"] {
            touch(&lib.join("2-侧面").join(format!("{}.jpg", f)));
        }

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::schema::create_tables(&conn).unwrap();
        conn.execute(
            "INSERT INTO projects (id, name, root_path, created_at, updated_at) VALUES (7, '兔耳帽', ?1, 't', 't')",
            [root.to_string_lossy().to_string()],
        )
        .unwrap();

        // 1-主图每组 2 张，2-侧面每组 3 张，1 组 → 共 5 张；顺序：a1 a2 b1 b2 b3
        let mut per_group = HashMap::new();
        per_group.insert("1-主图".to_string(), 2);
        per_group.insert("2-侧面".to_string(), 3);
        let result = assemble_batch_impl(
            &root,
            7,
            "兔耳帽",
            &["1-主图".to_string(), "2-侧面".to_string()],
            &per_group,
            1,
            &conn,
        )
        .unwrap();

        assert_eq!(result.total_images, 5);
        let input = root.join("output").join(LIVEPHOTO_DIR).join(&result.name);
        let names: Vec<String> = {
            let mut v: Vec<String> = std::fs::read_dir(&input)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect();
            v.sort();
            v
        };
        assert_eq!(names, vec!["001.png", "002.png", "003.jpg", "004.jpg", "005.jpg"]);
        // 1-主图取走 2 张剩 2 张（a3、a4），2-侧面取走 3 张后为空
        assert_eq!(direct_images(&lib.join("1-主图")).len(), 2);
        assert!(direct_images(&lib.join("2-侧面")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn assemble_batch_moves_in_folder_order_and_records_manifest() {
        let root = temp_root("assemble");
        let lib = root.join("output").join(LIBRARY_DIR);
        touch(&lib.join("1-主图").join("a1.png"));
        touch(&lib.join("1-主图").join("a2.png"));
        touch(&lib.join("2-侧面").join("b1.jpg"));
        touch(&lib.join("2-侧面").join("b2.jpg"));
        touch(&lib.join("2-侧面").join("b3.jpg"));

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::schema::create_tables(&conn).unwrap();
        conn.execute(
            "INSERT INTO projects (id, name, root_path, created_at, updated_at) VALUES (7, '兔耳帽', ?1, 't', 't')",
            [root.to_string_lossy().to_string()],
        )
        .unwrap();

        let result = assemble_batch_impl(
            &root,
            7,
            "兔耳帽",
            &["2-侧面".to_string(), "1-主图".to_string()],
            &HashMap::new(),
            5,
            &conn,
        )
        .unwrap();

        // 两个文件夹各至少 2 张 → 最多 2 组（每组抽取数量均为 1）；顺序按数字前缀，与传入顺序无关
        assert_eq!(result.groups, 2);
        assert_eq!(result.total_images, 4);
        assert!(result.clamped);
        let input = root.join("output").join(LIVEPHOTO_DIR).join(&result.name);
        assert!(input.join("001.png").is_file());
        assert!(input.join("002.jpg").is_file());
        assert!(input.join("003.png").is_file());
        assert!(input.join("004.jpg").is_file());
        // 源文件被移走，成片库只剩第三张 b3
        assert!(!lib.join("1-主图").join("a1.png").exists());
        assert!(lib.join("2-侧面").join("b3.jpg").exists());

        let batch_status: String = conn
            .query_row("SELECT status FROM live_photo_batches WHERE id = ?1", [result.batch_id], |r| r.get(0))
            .unwrap();
        assert_eq!(batch_status, "assembled");
        let manifest: Vec<(i64, i64, String, String)> = {
            let mut stmt = conn
                .prepare("SELECT seq, group_no, folder, file_name FROM live_photo_batch_images WHERE batch_id = ?1 ORDER BY seq")
                .unwrap();
            let rows = stmt
                .query_map([result.batch_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .unwrap()
                .flatten()
                .collect();
            rows
        };
        assert_eq!(manifest.len(), 4);
        assert_eq!(manifest[0], (1, 1, "1-主图".to_string(), "001.png".to_string()));
        assert_eq!(manifest[1], (2, 1, "2-侧面".to_string(), "002.jpg".to_string()));
        assert_eq!(manifest[3].1, 2, "第二组");
        let _ = std::fs::remove_dir_all(&root);
    }

}
