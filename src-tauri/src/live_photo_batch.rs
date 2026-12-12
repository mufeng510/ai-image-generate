/**
 * src-tauri/src/live_photo_batch.rs
 *
 * 项目级「生成实况图片」：把 _livephoto/<批次>/ 里的图片整体交给
 * AI Image Process 转成 Apple Live Photo（JPG + MOV）。
 *
 * 与旧的「任务级」实况生成（live_photo.rs）的区别：
 *   - 输入是组装好的批次目录，图片已经按 001… 顺序命名并移出成片库；
 *   - 输出写到 AIP 默认输出目录下的同名批次子目录，避免不同批次撞名；
 *   - 成功后依赖 AIP 的 --delete-originals 删除输入文件夹；失败时不做任何清理。
 */

use chrono::Utc;
use serde::Serialize;
use serde_json::json;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

use crate::db::get_connection;
use crate::live_photo::{
    build_run_config, decode_cli_output, default_output_dir, detect_delete_support,
    load_aip_config, resolve_cli, verify_path_safety, ResolvedCli,
};
use crate::workspace::{batch_by_id, Batch};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static JOB_SEQ: AtomicU64 = AtomicU64::new(1);

fn new_job_id() -> String {
    format!(
        "lpb-{}-{}",
        Utc::now().timestamp_millis(),
        JOB_SEQ.fetch_add(1, Ordering::SeqCst)
    )
}

/// 终态事件载荷（前端 `BatchFinished` 对应）。
#[derive(Serialize, Clone)]
pub struct BatchFinished {
    pub batch_id: i64,
    pub job_id: String,
    pub ok: bool,
    pub success: i64,
    pub failed: i64,
    pub preflight_failed: bool,
    pub preflight_error: Option<String>,
    pub output_dir: Option<String>,
    pub error: Option<String>,
    pub originals_deleted: Option<i64>,
    pub originals_failed: Option<i64>,
    pub cleanup_note: Option<String>,
}

pub struct PreparedBatch {
    pub job_id: String,
    pub batch: Batch,
    pub cli: ResolvedCli,
    pub input_dir: PathBuf,
    pub output_dir: PathBuf,
    pub config_path: PathBuf,
}

fn read_setting(key: &str) -> Option<String> {
    get_connection().ok().and_then(|conn| {
        conn.query_row("SELECT value FROM app_settings WHERE key = ?1", [key], |r| {
            r.get::<_, String>(0)
        })
        .ok()
    })
}

/// 同步校验 + 准备；全部通过后才启动后台线程。
pub fn prepare(batch_id: i64, aip_root_str: &str) -> Result<PreparedBatch, String> {
    let root = PathBuf::from(aip_root_str.trim());
    if root.as_os_str().is_empty() || !root.is_dir() {
        return Err("请先在设置页配置有效的 AI Image Process 目录".to_string());
    }
    let batch = batch_by_id(batch_id)?;
    match batch.status.as_str() {
        "assembled" | "failed" => {}
        "running" => return Err(format!("批次 #{} 正在生成实况，请等待完成", batch_id)),
        "converted" => return Err(format!("批次 #{} 已转换完成", batch_id)),
        "assembling" => return Err(format!("批次 #{} 尚未完成组装", batch_id)),
        other => return Err(format!("批次 #{} 当前状态（{}）不支持生成", batch_id, other)),
    }
    let input_dir = PathBuf::from(&batch.input_dir);
    if !input_dir.is_dir() {
        return Err(format!("批次目录不存在：{}", input_dir.display()));
    }
    let has_images = std::fs::read_dir(&input_dir)
        .map(|entries| {
            entries
                .flatten()
                .any(|e| e.path().is_file() && crate::commands::is_supported_image(&e.path()))
        })
        .unwrap_or(false);
    if !has_images {
        return Err("批次目录里没有图片".to_string());
    }

    let cli = resolve_cli(&root)?;
    if !detect_delete_support(&cli) {
        return Err(
            "生成实况需要 AI Image Process 0.10 及以上版本（成功后自动删除输入文件夹）。请先升级 AI Image Process。"
                .to_string(),
        );
    }
    let aip_cfg = load_aip_config(&root)?;
    // AIP 自己会在 -o 下创建本次运行的子目录（带时间戳/来源名）。这里只传它的默认输出根目录，
    // 不再套一层批次名，避免出现 <默认目录>/<批次名>/<AIP 子目录> 的双层嵌套。
    let output_dir = default_output_dir(&aip_cfg, &root)?;
    verify_path_safety(&input_dir, &output_dir)?;

    let job_id = new_job_id();
    let config_path = build_run_config(&aip_cfg, &output_dir, &job_id)?;
    Ok(PreparedBatch {
        job_id,
        batch,
        cli,
        input_dir,
        output_dir,
        config_path,
    })
}

fn mark_running(batch_id: i64) -> Result<(), String> {
    let conn = get_connection()?;
    conn.execute(
        "UPDATE live_photo_batches SET status = 'running', error = NULL WHERE id = ?1",
        [batch_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn finish_batch(batch_id: i64, result: &BatchFinished) {
    if let Ok(conn) = get_connection() {
        let status = if result.ok { "converted" } else { "failed" };
        let error = result
            .error
            .clone()
            .or_else(|| result.preflight_error.clone());
        let _ = conn.execute(
            "UPDATE live_photo_batches SET status = ?1, output_dir = ?2, success = ?3, failed = ?4,
                    error = ?5, originals_deleted = ?6, finished_at = ?7 WHERE id = ?8",
            rusqlite::params![
                status,
                result.output_dir,
                result.success,
                result.failed,
                error,
                result.originals_deleted,
                Utc::now().to_rfc3339(),
                batch_id
            ],
        );
    }
}

fn write_notification(batch_name: &str, result: &BatchFinished) {
    let title = if result.ok {
        format!("实况图片生成完成（{} 张）", result.success)
    } else {
        "实况图片生成失败".to_string()
    };
    let detail = result
        .error
        .clone()
        .or_else(|| result.preflight_error.clone())
        .unwrap_or_else(|| {
            format!(
                "批次：{}\n输出目录：{}",
                batch_name,
                result.output_dir.clone().unwrap_or_default()
            )
        });
    let title: String = title.chars().take(120).collect();
    let detail: String = detail.chars().take(1000).collect();
    let level = if result.ok { "success" } else { "error" };
    if let Ok(conn) = get_connection() {
        let _ = conn.execute(
            "INSERT INTO notifications (kind, title, message, level, task_id, task_name, read, created_at)
             VALUES ('live_photo', ?1, ?2, ?3, NULL, ?4, 0, ?5)",
            rusqlite::params![title, detail, level, batch_name, Utc::now().to_rfc3339()],
        );
    }
}

/// 后台执行 AIP，返回终态（调用方负责发事件、通知和释放闸门）。
pub fn execute(app: &AppHandle, prepared: PreparedBatch) -> BatchFinished {
    let PreparedBatch {
        job_id,
        batch,
        cli,
        input_dir,
        output_dir,
        config_path,
    } = prepared;
    let batch_id = batch.id;

    let mut cmd = Command::new(&cli.program);
    for arg in &cli.pre_args {
        cmd.arg(arg);
    }
    cmd.arg(&input_dir)
        .arg("-o")
        .arg(&output_dir)
        .arg("--config")
        .arg(&config_path)
        .arg("--enable-live-photo")
        .arg("--video-source")
        .arg("local_motion")
        // 单次使用：成功后由 AIP 删除输入文件夹；失败时 AIP 自身不会删除
        .arg("--delete-originals")
        .arg("--json-summary")
        .current_dir(&cli.cwd)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let _ = app.emit(
        "live-photo-progress",
        json!({
            "batch_id": batch_id,
            "job_id": job_id,
            "line": format!("开始调用 AI Image Process：{}", input_dir.display()),
        }),
    );

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&config_path);
            let result = failure(&job_id, batch_id, &output_dir, format!("启动 AI Image Process 失败：{}", e));
            finish_batch(batch_id, &result);
            return result;
        }
    };

    // stderr 并发读取，避免管道缓冲区填满阻塞子进程
    let tail: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let stderr_app = app.clone();
    let stderr_tail = Arc::clone(&tail);
    let stderr_job = job_id.clone();
    let stderr = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        if let Some(stderr) = stderr {
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                let n = reader.read_until(b'\n', &mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                let line = decode_cli_output(&buf)
                    .trim_end_matches(|c| c == '\r' || c == '\n')
                    .to_string();
                if !line.trim().is_empty() {
                    let _ = stderr_app.emit(
                        "live-photo-progress",
                        json!({ "batch_id": batch_id, "job_id": stderr_job, "line": line.clone() }),
                    );
                    let mut guard = stderr_tail.lock().unwrap();
                    if guard.len() >= 30 {
                        guard.pop_front();
                    }
                    guard.push_back(line);
                }
            }
        }
    });

    let mut stdout_bytes = Vec::new();
    let stdout_result = child
        .stdout
        .take()
        .ok_or_else(|| "无法读取 AI Image Process 的 stdout".to_string())
        .and_then(|mut stdout| {
            stdout
                .read_to_end(&mut stdout_bytes)
                .map_err(|e| format!("读取 AI Image Process 输出失败：{}", e))
        });
    let status = child.wait().map_err(|e| e.to_string());
    let _ = stderr_handle.join();
    let _ = std::fs::remove_file(&config_path);

    if let Err(e) = stdout_result {
        let result = failure(&job_id, batch_id, &output_dir, e);
        finish_batch(batch_id, &result);
        return result;
    }
    let code = match status {
        Ok(s) => s.code().unwrap_or(-1),
        Err(e) => {
            let result = failure(&job_id, batch_id, &output_dir, format!("等待 AI Image Process 结束失败：{}", e));
            finish_batch(batch_id, &result);
            return result;
        }
    };

    let stdout_text = decode_cli_output(&stdout_bytes);
    let summary: serde_json::Value = match serde_json::from_str(stdout_text.trim()) {
        Ok(v) => v,
        Err(_) => {
            let tail_text = tail
                .lock()
                .unwrap()
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            let result = failure(
                &job_id,
                batch_id,
                &output_dir,
                format!(
                    "无法解析 AI Image Process 的结果（退出码 {}）。stderr 末尾：\n{}",
                    code,
                    if tail_text.is_empty() { "<空>" } else { &tail_text }
                ),
            );
            finish_batch(batch_id, &result);
            return result;
        }
    };

    let num = |key: &str| summary.get(key).and_then(|v| v.as_i64()).unwrap_or(0);
    let success = num("success");
    let failed = num("failed");
    let preflight_failed = summary
        .get("preflight_failed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let preflight_error = summary
        .get("preflight_error")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let originals_deleted = summary.get("originals_deleted").and_then(|v| v.as_i64());
    let originals_failed = summary.get("originals_failed").and_then(|v| v.as_i64());

    let mut error: Option<String> = None;
    if preflight_failed {
        error = Some(preflight_error.clone().unwrap_or_else(|| "预检未通过".to_string()));
    } else if code == 1 {
        error = Some(format!("部分文件处理失败（{} 张）", failed));
    } else if code != 0 {
        error = Some(format!("AI Image Process 退出码异常：{}", code));
    } else if success == 0 {
        error = Some("AI Image Process 报告成功但没有产出文件".to_string());
    }

    let ok = error.is_none();
    // AIP 总是把产物发布到 -o 目录下的时间戳子目录里；摘要里有 outputs 时记录实际产物目录
    let actual_output_dir = resolve_actual_output_dir(&output_dir, &summary);
    let mut cleanup_note: Option<String> = None;
    // AIP 成功后会自行删除输入文件夹；若它没删（安全规则跳过），在确认全部成功时兜底删除
    if ok && failed == 0 && input_dir.exists() {
        match std::fs::remove_dir_all(&input_dir) {
            Ok(()) => cleanup_note = Some("输入批次文件夹已清理".to_string()),
            Err(e) => {
                cleanup_note = Some(format!(
                    "转换成功，但输入批次文件夹未能删除（可手动清理）：{}",
                    e
                ))
            }
        }
    }

    let result = BatchFinished {
        batch_id,
        job_id,
        ok,
        success,
        failed,
        preflight_failed,
        preflight_error,
        output_dir: Some(actual_output_dir.to_string_lossy().to_string()),
        error,
        originals_deleted,
        originals_failed,
        cleanup_note,
    };
    finish_batch(batch_id, &result);
    result
}

/// AIP 的 `-o` 只是根目录：真正的产物在它下面的时间戳子目录里。
/// 摘要里有 outputs 且都指向同一个父目录时，返回该父目录；否则返回传入的根目录。
fn resolve_actual_output_dir(output_dir: &Path, summary: &serde_json::Value) -> PathBuf {
    let Some(outputs) = summary.get("outputs").and_then(|v| v.as_array()) else {
        return output_dir.to_path_buf();
    };
    let parents: Vec<PathBuf> = outputs
        .iter()
        .filter_map(|o| o.get("output").and_then(|v| v.as_str()))
        .filter_map(|p| Path::new(p).parent().map(|d| d.to_path_buf()))
        .collect();
    match parents.first() {
        Some(first) if parents.iter().all(|p| p == first) => first.clone(),
        _ => output_dir.to_path_buf(),
    }
}

fn failure(job_id: &str, batch_id: i64, output_dir: &Path, message: String) -> BatchFinished {
    BatchFinished {
        batch_id,
        job_id: job_id.to_string(),
        ok: false,
        success: 0,
        failed: 0,
        preflight_failed: false,
        preflight_error: None,
        output_dir: Some(output_dir.to_string_lossy().to_string()),
        error: Some(message),
        originals_deleted: None,
        originals_failed: None,
        cleanup_note: None,
    }
}

/// 启动批次实况生成：同步校验后立即返回 job_id，进度与终态通过事件推送。
#[tauri::command(rename_all = "snake_case")]
pub async fn live_photo_batch_generate(app: AppHandle, batch_id: i64) -> Result<String, String> {
    if !crate::live_photo::try_acquire() {
        return Err("已有实况图片任务在运行，请等待其完成".to_string());
    }
    let aip_root = read_setting("aip_root_dir").unwrap_or_default();
    let prepared = match prepare(batch_id, &aip_root) {
        Ok(p) => p,
        Err(e) => {
            crate::live_photo::release();
            return Err(e);
        }
    };
    if let Err(e) = mark_running(batch_id) {
        crate::live_photo::release();
        return Err(e);
    }
    let job_id = prepared.job_id.clone();
    let batch_name = prepared.batch.name.clone();
    let app_for_thread = app.clone();
    std::thread::spawn(move || {
        let result = execute(&app_for_thread, prepared);
        let _ = app_for_thread.emit("live-photo-finished", json!(result));
        write_notification(&batch_name, &result);
        crate::live_photo::release();
    });
    Ok(job_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn actual_output_dir_prefers_the_leaf_run_folder() {
        let root = Path::new(r"C:\AIP\out\兔耳帽-1212-1530");
        let summary = json!({
            "outputs": [
                { "output": r"C:\AIP\out\兔耳帽-1212-1530\1212-2101-兔耳帽\001.JPG" },
                { "output": r"C:\AIP\out\兔耳帽-1212-1530\1212-2101-兔耳帽\002.JPG" }
            ]
        });
        assert_eq!(
            resolve_actual_output_dir(root, &summary),
            PathBuf::from(r"C:\AIP\out\兔耳帽-1212-1530\1212-2101-兔耳帽")
        );
    }

    #[test]
    fn actual_output_dir_falls_back_when_uncertain() {
        let root = Path::new(r"C:\AIP\out\batch");
        assert_eq!(resolve_actual_output_dir(root, &json!({})), root);
        let mixed = json!({ "outputs": [
            { "output": r"C:\AIP\out\batch\a\001.JPG" },
            { "output": r"C:\AIP\out\batch\b\002.JPG" }
        ]});
        assert_eq!(resolve_actual_output_dir(root, &mixed), root);
    }
}
