import { invoke } from '@tauri-apps/api/core'

export interface Project {
  id?: number
  name: string
  root_path: string
  prompt_path?: string
  created_at?: string
  updated_at?: string
}

export interface ReferenceFolder {
  relative_path: string
  path: string
  image_count: number
}

export interface ProjectReferenceStats {
  references_root: string
  total_images: number
  /** references 根目录的图片数（不参与生成/组装，仅用于提示） */
  root_images: number
  folder_count: number
  folders: ReferenceFolder[]
}

export interface ProjectHistoryItem {
  task_id: number
  name: string
  status: string
  total_rounds: number
  current_round: number
  success_images: number
  created_at: string
  completed_at?: string
}

export interface ReferenceItem {
  name: string
  path: string
  relative_path: string
  folder: string
  size: number
  modified?: string
}

export interface ReferenceDetail {
  name: string
  path: string
  relative_path: string
  size: number
  modified?: string
  sha256: string
}

export interface Account {
  id?: number
  name: string
  user_data_dir: string
  status: string
  image_threshold?: number
  success_count?: number
  submit_count?: number
  last_used_at?: string
  created_at?: string
  order_index?: number
  /** 实际下载并校验通过的图片数 */
  verified_images?: number
  /** 成功完成的轮次数 */
  completed_rounds?: number
  /** 豆包提示今日额度用完的本地日期（YYYY-MM-DD）；当天不再使用该账号 */
  quota_exhausted_on?: string
}

export interface Task {
  id?: number
  name: string
  project_id?: number
  account_id?: number
  status: string
  interrupted_status?: string
  current_round?: number
  total_rounds?: number
  created_at?: string
  updated_at?: string
  started_at?: string
  completed_at?: string
}

export interface TaskRound {
  id?: number
  task_id?: number
  round_number?: number
  prompt_snapshot?: string
  references_json?: string
  output_dir?: string | null
  status?: string
  submitted_at?: string
  completed_at?: string
  success_count?: number
  failure_reason?: string
  /** 本轮预期生成张数；null/缺省 = 未知（旧数据） */
  expected_count?: number | null
}

export interface TaskImage {
  id?: number
  task_round_id?: number
  image_index?: number
  original_url?: string
  saved_path?: string
  sha256?: string
  file_size?: number
  format?: string
  download_status?: string
}

/** 任务详情定位：文件夹是记录真相源，task_id 仅供仍存在的运行中任务操作使用 */
export interface FolderSelection {
  projectId: number
  folder: string
  taskId?: number
}

/** 一条「文件夹即任务」记录：由后端扫描项目 output 目录得到 */
export interface TaskFolder {
  folder: string
  name: string
  task_id?: number
  project_id?: number
  account_id?: number
  total_rounds: number
  round_count: number
  image_count: number
  /** generating / pending_review / converted / empty */
  status: string
  created_at?: string
  updated_at?: string
  path: string
}

export interface TaskFolderImage {
  file: string
  path: string
  index?: number
  sha256?: string
  size?: number
  format?: string
  ok?: boolean
}

export interface TaskFolderRound {
  dir: string
  round_number?: number
  prompt?: string
  image_count: number
  images: TaskFolderImage[]
}

export interface TaskFolderDetail {
  folder: string
  path: string
  total_rounds: number
  status: string
  rounds: TaskFolderRound[]
}

export interface Setting {
  key: string
  value: string
}

export interface GenParams {
  model?: string | null
  ratio?: string | null
  style?: string | null
}

export const GEN_MODEL_OPTIONS = [
  'Seedream 5.0 Pro',
  'Seedream 5.0 Flash',
  'Seedream 4.5',
  'Seedream 4.0',
] as const
export const GEN_RATIO_OPTIONS = [
  '自动',
  '9:16',
  '2:3',
  '3:4',
  '1:1',
  '4:3',
  '3:2',
  '16:9',
] as const
export const GEN_STYLE_OPTIONS = [
  '人像摄影', '电影写真', '中国风', '动漫', '3D渲染', '赛博朋克', 'CG 动画', '水墨画', '油画', '古典', '水彩画', '卡通',
  '平面插画', '风景', '港风动漫', '像素风格', '荧光绘画', '彩铅画', '手办', '儿童绘画', '抽象', '锐笔插画', '二次元',
  '油墨印刷', '版画', '莫奈', '毕加索', '伦勃朗', '马蒂斯', '巴洛克', '复古动漫', '绘本',
] as const

export interface DashboardStats {
  total_projects: number
  total_accounts: number
  total_tasks: number
  completed_tasks: number
  total_images: number
  pending_tasks: number
  failed_tasks: number
}

export interface LogEntry {
  id?: number
  task_id?: number
  level: string
  message: string
  created_at?: string
  task_name?: string
}

export interface LogFilter {
  task_id?: number | null
  account_id?: number | null
  level?: string | null
  from?: string | null
  to?: string | null
  limit?: number
}

export interface Notification {
  id?: number
  kind: string
  title: string
  message: string
  level: string
  task_id?: number
  read?: boolean
  created_at?: string
}

export async function greet(name: string): Promise<string> {
  return invoke('greet', { name })
}

export async function projectList(): Promise<Project[]> {
  return invoke('project_list')
}

export interface ProjectImportCandidate {
  name: string
  path: string
}

/** 新建项目：后端在设置页配置的工作区下按名称创建同名文件夹 */
export async function projectCreate(name: string): Promise<Project> {
  return invoke('project_create', { name })
}

/** 列出工作区根目录下可导入的子文件夹（已导入的由后端排除） */
export async function projectImportCandidates(): Promise<ProjectImportCandidate[]> {
  return invoke('project_import_candidates')
}

export async function projectDelete(id: number): Promise<void> {
  return invoke('project_delete', { id })
}

/** 删除项目前的预览：关联记录数量与磁盘目录状态（camelCase 来自后端 serde） */
export interface ProjectDeletePreview {
  tasks: number
  rounds: number
  images: number
  poolRecords: number
  logs: number
  notifications: number
  rootPath: string
  diskExists: boolean
  diskDeleted: boolean
  diskError: string | null
}

export async function projectDeletePreview(id: number): Promise<ProjectDeletePreview> {
  return invoke('project_delete_preview', { id })
}

/** 强制删除：事务内级联清理数据库；removeDisk=true 时同时永久删除磁盘项目文件夹。
 *  注意：Rust 命令声明为 snake_case，IPC 键必须用 remove_disk（不能用 camelCase）。 */
export async function projectForceDelete(id: number, removeDisk: boolean): Promise<ProjectDeletePreview> {
  return invoke('project_force_delete', { id, remove_disk: removeDisk })
}

export async function projectGenParamsGet(id: number): Promise<GenParams> {
  return invoke('project_gen_params_get', { id })
}

export async function projectGenParamsSet(id: number, params: GenParams): Promise<GenParams> {
  return invoke('project_gen_params_set', { id, params })
}

export async function projectExpectedImagesGet(id: number): Promise<number | null> {
  return invoke('project_expected_images_get', { id })
}

export async function projectExpectedImagesSet(id: number, value: number | null): Promise<number | null> {
  return invoke('project_expected_images_set', { id, value })
}

export async function projectReferenceImagesGet(id: number): Promise<number | null> {
  return invoke('project_reference_images_get', { id })
}

export async function projectReferenceImagesSet(id: number, value: number | null): Promise<number | null> {
  return invoke('project_reference_images_set', { id, value })
}

export async function projectImport(name: string | null, root_path: string): Promise<Project> {
  return invoke('project_import', { name, root_path })
}

/** 重命名项目：后端同步移动磁盘文件夹并返回更新后的项目（含新路径） */
export async function projectRename(id: number, name: string): Promise<Project> {
  return invoke('project_rename', { id, name })
}

export async function projectOpenFolder(id: number): Promise<void> {
  return invoke('project_open_folder', { id })
}

/** 打开项目 references 目录（参考图根目录，缺失时自动创建） */
export async function projectOpenReferencesFolder(id: number): Promise<void> {
  return invoke('project_open_references_folder', { id })
}

export async function projectPromptGet(id: number): Promise<string> {
  return invoke('project_prompt_get', { id })
}

export async function projectPromptSet(id: number, content: string): Promise<void> {
  return invoke('project_prompt_set', { id, content })
}

export async function projectReferenceStats(id: number): Promise<ProjectReferenceStats> {
  return invoke('project_reference_stats', { id })
}

export async function projectTaskHistory(id: number, limit = 20): Promise<ProjectHistoryItem[]> {
  return invoke('project_task_history', { id, limit })
}

export async function projectRefList(id: number): Promise<ReferenceItem[]> {
  return invoke('project_ref_list', { id })
}

export async function projectRefAdd(id: number, source_paths: string[], subfolder?: string | null): Promise<{ added: number; skipped: string[] }> {
  return invoke('project_ref_add', { id, source_paths, subfolder: subfolder ?? null })
}

export async function projectRefDelete(id: number, path: string): Promise<void> {
  return invoke('project_ref_delete', { id, path })
}

export async function projectRefCreateFolder(id: number, subfolder: string): Promise<void> {
  return invoke('project_ref_create_folder', { id, subfolder })
}

export async function projectRefDetail(id: number, path: string): Promise<ReferenceDetail> {
  return invoke('project_ref_detail', { id, path })
}

export async function projectRefReveal(id: number, path: string): Promise<void> {
  return invoke('project_ref_reveal', { id, path })
}

export async function projectRefOpen(id: number, path: string): Promise<void> {
  return invoke('project_ref_open', { id, path })
}

export interface XhsImportResult {
  added: number
  skipped_existing: number
  folders: string[]
  created_folders: string[]
  skipped: string[]
}

/** 导入小红书笔记图：把下载目录里的图片按文件名页号复制到 references/1-封面、2-02…；同名一律跳过，源目录不动 */
export async function projectRefImportXhs(id: number, sourceDir: string): Promise<XhsImportResult> {
  return invoke('project_ref_import_xhs', { id, source_dir: sourceDir })
}

export async function accountList(): Promise<Account[]> {
  return invoke('account_list')
}

export async function accountAdd(name: string): Promise<Account> {
  return invoke('account_add', { name })
}

export async function accountOpenLogin(id: number): Promise<void> {
  return invoke('account_open_login', { id })
}

export async function accountReorder(order_ids: number[]): Promise<void> {
  return invoke('account_reorder', { order_ids })
}

export async function accountThresholdSet(id: number, threshold: number): Promise<void> {
  return invoke('account_threshold_set', { id, threshold })
}

export async function accountDelete(id: number): Promise<void> {
  return invoke('account_delete', { id })
}

export async function settingsGet(key: string): Promise<string | null> {
  return invoke('settings_get', { key })
}

export async function settingsSet(key: string, value: string): Promise<void> {
  return invoke('settings_set', { key, value })
}

export async function schedulerAutoRunGet(): Promise<boolean> {
  return invoke('scheduler_auto_run_get')
}

export async function schedulerAutoRunSet(open: boolean): Promise<void> {
  return invoke('scheduler_auto_run_set', { open })
}

export async function taskList(): Promise<Task[]> {
  return invoke('task_list')
}

export async function projectTaskFolders(projectId: number): Promise<TaskFolder[]> {
  return invoke('project_task_folders', { project_id: projectId })
}

export async function taskFolderDetail(projectId: number, folder: string): Promise<TaskFolderDetail> {
  return invoke('task_folder_detail', { project_id: projectId, folder })
}

export async function taskFolderOpen(projectId: number, folder: string, round?: string): Promise<void> {
  return invoke('task_folder_open', { project_id: projectId, folder, round: round ?? null })
}

export async function taskFolderLocator(taskId: number): Promise<[number, string] | null> {
  return invoke('task_folder_locator', { task_id: taskId })
}

/** 一次性维护：为老任务文件夹回填 task.meta.json，返回回填数量 */
export async function projectBackfillTaskMeta(projectId: number): Promise<number> {
  return invoke('project_backfill_task_meta', { project_id: projectId })
}

/** 一次性维护：清理文件夹已不存在的任务记录，返回清理数量 */
export async function cleanupStaleTaskRecords(): Promise<number> {
  return invoke('cleanup_stale_task_records')
}

export async function taskFolderDeleteImage(
  projectId: number,
  folder: string,
  round: string,
  file: string,
): Promise<void> {
  return invoke('task_folder_delete_image', { project_id: projectId, folder, round, file })
}

export async function taskCreate(project_id: number, account_id: number | null, rounds: number, folder: string): Promise<Task> {
  return invoke('task_create', { project_id, account_id, rounds, folder })
}

export async function taskStart(id: number): Promise<void> {
  return invoke('task_start', { payload: { task_id: id } })
}

export async function taskPause(id: number): Promise<void> {
  return invoke('task_pause', { id })
}

export async function taskResume(id: number): Promise<void> {
  return invoke('task_resume', { id })
}

export async function taskContinue(id: number): Promise<void> {
  return invoke('task_continue', { id })
}

export async function taskCancel(id: number): Promise<void> {
  return invoke('task_cancel', { id })
}

export async function taskDetail(id: number): Promise<Task | null> {
  return invoke('task_detail', { id })
}

export async function taskListRounds(task_id: number): Promise<TaskRound[]> {
  return invoke('task_list_rounds', { task_id })
}

export async function roundOpenOutputDir(round_id: number): Promise<void> {
  return invoke('round_open_output_dir', { round_id })
}

export async function taskListImages(round_id: number): Promise<TaskImage[]> {
  return invoke('task_list_images', { round_id })
}

/** 删除单张生成图片（磁盘文件 + 数据库记录），返回该轮次剩余成功数。不可逆。 */
export async function taskImageDelete(id: number): Promise<number> {
  return invoke('task_image_delete', { id })
}

export async function dashboardStats(): Promise<DashboardStats> {
  return invoke('dashboard_stats')
}

export async function executionLogs(limit: number = 100): Promise<LogEntry[]> {
  return invoke('execution_logs', { limit })
}

export async function logsQuery(filter: LogFilter): Promise<LogEntry[]> {
  return invoke('logs_query', { filter })
}

export async function logsExport(filter: LogFilter, file_path: string): Promise<number> {
  return invoke('logs_export', { filter, file_path })
}

export async function notificationList(limit = 50): Promise<Notification[]> {
  return invoke('notification_list', { limit })
}

export async function notificationCreate(kind: string, title: string, message: string, level?: string, task_id?: number): Promise<Notification> {
  return invoke('notification_create', { kind, title, message, level: level ?? null, task_id: task_id ?? null })
}

export async function notificationMarkRead(id: number): Promise<void> {
  return invoke('notification_mark_read', { id })
}

export async function notificationMarkAllRead(): Promise<void> {
  return invoke('notification_mark_all_read')
}

export async function notificationClear(): Promise<void> {
  return invoke('notification_clear')
}

/** 实况图片生成终态（对应后端 live-photo-finished 事件） */
export interface LivePhotoFinished {
  task_id: number
  job_id: string
  ok: boolean
  success: number
  failed: number
  preflight_failed: boolean
  preflight_error: string | null
  output_dir: string | null
  error?: string | null
  /** AIP 0.10+ 摘要里的删除统计；null = 旧版或运行失败 */
  originals_deleted?: number | null
  originals_failed?: number | null
  records_cleaned?: boolean
  cleanup_note?: string | null
}

/** 启动「生成实况图片」：把该任务所有轮次的图片交给 AI Image Process 转成实况图片。
 *  立即返回 job_id，进度与终态通过 Tauri 事件推送。 */
export async function livePhotoGenerate(task_id: number): Promise<string> {
  return invoke('live_photo_generate', { task_id })
}

/** 设置页测试：校验 AI Image Process 目录与默认输出目录 */
export async function livePhotoProbe(): Promise<{ cli: string; output_dir: string }> {
  return invoke('live_photo_probe')
}

// ===== 文件夹工作流：参考文件夹 → 待筛选 → 成片库 → 实况批次 =====

export interface FolderProfile {
  prompt?: string | null
  /** 该文件夹的提示词列表：每轮生成随机抽取一条；为空则用项目 prompt.txt */
  prompts?: string[] | null
  model?: string | null
  ratio?: string | null
  style?: string | null
  reference_count?: number | null
  expected_images?: number | null
}

export interface WorkFolder {
  relative_path: string
  path: string
  in_references: boolean
  reference_count: number
  staging_count: number
  library_count: number
  profile: FolderProfile
  active_task_id?: number | null
  active_task_status?: string | null
}

export interface StagingImage {
  file: string
  relative_path: string
  path: string
  size: number
  modified?: string
  round?: string
}

export interface StagingCompleteResult {
  moved: number
  library_dir: string
}

export interface LibraryFolder {
  relative_path: string
  path: string
  image_count: number
}

export interface LibraryImage {
  file: string
  path: string
  size: number
  modified?: string
}

export interface AssembleResult {
  batch_id: number
  name: string
  input_dir: string
  groups: number
  folder_count: number
  total_images: number
  max_groups: number
  clamped: boolean
}

export interface Batch {
  id: number
  project_id: number
  name: string
  input_dir: string
  output_dir?: string | null
  status: string
  groups: number
  folder_count: number
  total_images: number
  success: number
  failed: number
  error?: string | null
  originals_deleted?: number | null
  created_at: string
  finished_at?: string | null
}

/** 实况批次终态（对应后端 live-photo-finished 事件） */
export interface BatchFinished {
  batch_id: number
  job_id: string
  ok: boolean
  success: number
  failed: number
  preflight_failed: boolean
  preflight_error: string | null
  output_dir: string | null
  error?: string | null
  originals_deleted?: number | null
  originals_failed?: number | null
  cleanup_note?: string | null
}

export async function projectWorkFolders(project_id: number): Promise<WorkFolder[]> {
  return invoke('project_work_folders', { project_id })
}

export async function folderProfileSet(project_id: number, folder: string, profile: FolderProfile): Promise<FolderProfile> {
  return invoke('folder_profile_set', { project_id, folder, profile })
}

export async function stagingImages(project_id: number, folder: string): Promise<StagingImage[]> {
  return invoke('staging_images', { project_id, folder })
}

export async function stagingDeleteImage(project_id: number, folder: string, path: string): Promise<void> {
  return invoke('staging_delete_image', { project_id, folder, path })
}

export async function stagingComplete(project_id: number, folder: string): Promise<StagingCompleteResult> {
  return invoke('staging_complete', { project_id, folder })
}

export async function libraryFolders(project_id: number): Promise<LibraryFolder[]> {
  return invoke('library_folders', { project_id })
}

export async function libraryImages(project_id: number, folder: string): Promise<LibraryImage[]> {
  return invoke('library_images', { project_id, folder })
}

export async function libraryDeleteImage(project_id: number, folder: string, path: string): Promise<void> {
  return invoke('library_delete_image', { project_id, folder, path })
}

/** 组装实况批次：folders 为参与文件夹，groups 为组数，
 *  per_group 为「文件夹 → 每组抽取张数」（未指定的文件夹默认 1） */
export async function livePhotoAssemble(
  project_id: number,
  folders: string[],
  groups: number,
  per_group?: Record<string, number>,
): Promise<AssembleResult> {
  return invoke('live_photo_assemble', { project_id, folders, groups, per_group })
}

export async function livePhotoBatches(project_id: number): Promise<Batch[]> {
  return invoke('live_photo_batches', { project_id })
}

export async function livePhotoBatchOpen(batch_id: number): Promise<void> {
  return invoke('live_photo_batch_open', { batch_id })
}

export async function livePhotoBatchGenerate(batch_id: number): Promise<string> {
  return invoke('live_photo_batch_generate', { batch_id })
}

/** 参考文件夹改名后，把旧路径下的配置/待筛选/成片库合并到新文件夹（只移动，不删除图片） */
export interface FolderMigrateResult {
  moved_staging: number
  moved_library: number
  profile_migrated: boolean
  records_updated: number
}

export async function folderDataMigrate(project_id: number, from: string, to: string): Promise<FolderMigrateResult> {
  return invoke('folder_data_migrate', { project_id, from, to })
}
