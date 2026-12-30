/**
 * src/pages/FolderWorkflow.tsx
 *
 * 文件夹工作流：参考文件夹 → 待筛选 → 成片库 → 组装 → 实况批次。
 * 目录与批次状态由后端扫描/记录，本页只做展示与操作。
 */

import { useCallback, useEffect, useMemo, useState } from 'react'
import { convertFileSrc } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { useI18n } from '@/i18n'
import { askConfirm, notify } from '@/utils/dialog'
import { formatDateTime } from '@/utils/datetime'
import {
  accountList,
  folderDataMigrate,
  folderProfileSet,
  libraryDeleteImage,
  libraryImages,
  livePhotoAssemble,
  livePhotoBatchGenerate,
  livePhotoBatches,
  livePhotoBatchOpen,
  projectWorkFolders,
  stagingComplete,
  stagingDeleteImage,
  stagingImages,
  taskCancel,
  taskContinue,
  taskCreate,
  taskPause,
  GEN_MODEL_OPTIONS,
  GEN_RATIO_OPTIONS,
  GEN_STYLE_OPTIONS,
  type Account,
  type Batch,
  type BatchFinished,
  type FolderProfile,
  type LibraryImage,
  type StagingImage,
  type WorkFolder,
} from '@/hooks/api'

type Viewer = { folder: string; kind: 'staging' | 'library' }

const cardStyle: React.CSSProperties = {
  background: '#fff',
  border: '1px solid #e5e5e5',
  borderRadius: '12px',
  padding: '20px',
}

const btnStyle: React.CSSProperties = {
  padding: '6px 12px',
  border: '1px solid #d1d5db',
  borderRadius: '6px',
  background: '#fff',
  cursor: 'pointer',
  fontSize: '13px',
}

const primaryStyle: React.CSSProperties = {
  ...btnStyle,
  background: '#166534',
  color: '#fff',
  border: '1px solid #166534',
}

const hintStyle: React.CSSProperties = { fontSize: '12px', color: '#6b7280' }

const BATCH_STATUS_COLORS: Record<string, string> = {
  assembling: '#6b7280',
  assembled: '#2563eb',
  running: '#d97706',
  converted: '#16a34a',
  failed: '#dc2626',
}

// 单个文件夹生成的默认轮数（打开配置面板与批量生成时的初始值）
const DEFAULT_ROUNDS = 10

// 组装勾选与「每组抽取张数」按项目保存在本机：离开页面/重启后保持不变，只有用户手动调整才会改变
const SELECTED_STORAGE_PREFIX = 'folderWorkflow.selected.'
const COUNTS_STORAGE_PREFIX = 'folderWorkflow.counts.'

function loadSelected(projectId: number): Set<string> {
  try {
    const raw = localStorage.getItem(SELECTED_STORAGE_PREFIX + projectId)
    if (!raw) return new Set()
    const paths: unknown = JSON.parse(raw)
    return new Set(Array.isArray(paths) ? paths.filter((p): p is string => typeof p === 'string') : [])
  } catch {
    return new Set()
  }
}

function saveSelected(projectId: number, selected: Set<string>) {
  try {
    localStorage.setItem(SELECTED_STORAGE_PREFIX + projectId, JSON.stringify([...selected]))
  } catch {
    /* localStorage 不可用时忽略，仅影响下次进入时的勾选恢复 */
  }
}

function loadCounts(projectId: number): Record<string, number> {
  try {
    const raw = localStorage.getItem(COUNTS_STORAGE_PREFIX + projectId)
    const obj: unknown = raw ? JSON.parse(raw) : null
    if (obj && typeof obj === 'object' && !Array.isArray(obj)) {
      const out: Record<string, number> = {}
      for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
        if (typeof v === 'number' && Number.isInteger(v) && v >= 1) out[k] = v
      }
      return out
    }
  } catch {
    /* 解析失败回退为空配置，全部文件夹默认每组 1 张 */
  }
  return {}
}

function saveCounts(projectId: number, counts: Record<string, number>) {
  try {
    localStorage.setItem(COUNTS_STORAGE_PREFIX + projectId, JSON.stringify(counts))
  } catch {
    /* localStorage 不可用时忽略，仅影响下次进入时的数量恢复 */
  }
}

export default function FolderWorkflow({ projectId }: { projectId: number }) {
  const { t } = useI18n()
  const [folders, setFolders] = useState<WorkFolder[]>([])
  const [batches, setBatches] = useState<Batch[]>([])
  const [accounts, setAccounts] = useState<Account[]>([])
  const [message, setMessage] = useState('')
  const [busy, setBusy] = useState<string | null>(null)

  // 生成配置编辑
  const [expanded, setExpanded] = useState<string | null>(null)
  const [draft, setDraft] = useState<FolderProfile>({})
  const [rounds, setRounds] = useState(String(DEFAULT_ROUNDS))
  const [accountId, setAccountId] = useState('')

  // 图片查看器
  const [viewer, setViewer] = useState<Viewer | null>(null)
  const [images, setImages] = useState<(StagingImage | LibraryImage)[]>([])
  const [previewIndex, setPreviewIndex] = useState<number | null>(null)

  // 孤立文件夹（参考图里已不存在，可能改过名）→ 迁移目标
  const [migrateTargets, setMigrateTargets] = useState<Record<string, string>>({})

  // 组装：勾选完全由用户控制，不自动勾选/取消；从本机存储恢复
  const [selected, setSelected] = useState<Set<string>>(() => loadSelected(projectId))
  const [groups, setGroups] = useState('1')
  // 每个文件夹每组抽取的张数（默认 1），按项目保存在本机
  const [counts, setCounts] = useState<Record<string, number>>(() => loadCounts(projectId))

  // 实况进度
  const [batchJob, setBatchJob] = useState<{ batchId: number; jobId: string } | null>(null)
  const [batchLines, setBatchLines] = useState<string[]>([])

  const load = useCallback(async () => {
    try {
      const [folderList, batchList] = await Promise.all([
        projectWorkFolders(projectId),
        livePhotoBatches(projectId),
      ])
      // 只支持 references 子目录；防御性过滤根目录（"."）条目
      setFolders(folderList.filter((f) => f.relative_path !== '.'))
      setBatches(batchList)
    } catch (e) {
      setMessage(t('flow.loadFailed') + String(e))
    }
  }, [projectId, t])

  useEffect(() => {
    load()
    accountList().then(setAccounts).catch(() => {})
  }, [load])

  // 有任务/批次在跑时自动刷新
  useEffect(() => {
    const active =
      folders.some((f) => f.active_task_id != null) ||
      batches.some((b) => b.status === 'running' || b.status === 'assembling')
    if (!active) return
    const timer = window.setInterval(() => {
      load()
    }, 4000)
    return () => window.clearInterval(timer)
  }, [folders, batches, load])

  useEffect(() => {
    saveSelected(projectId, selected)
  }, [projectId, selected])

  useEffect(() => {
    saveCounts(projectId, counts)
  }, [projectId, counts])

  // 文件夹被重命名/迁移后清理已不存在的勾选与抽取数量（不存在的文件夹无法组装）。
  // folders 为空时可能只是还没加载完，此时不动，避免把恢复的配置清掉。
  useEffect(() => {
    if (folders.length === 0) return
    const paths = new Set(folders.map((f) => f.relative_path))
    setSelected((prev) => {
      const next = new Set([...prev].filter((p) => paths.has(p)))
      return next.size === prev.size ? prev : next
    })
    setCounts((prev) => {
      const next: Record<string, number> = {}
      let changed = false
      for (const [k, v] of Object.entries(prev)) {
        if (paths.has(k)) next[k] = v
        else changed = true
      }
      return changed ? next : prev
    })
  }, [folders])

  const selectedFolders = useMemo(
    () => folders.filter((f) => selected.has(f.relative_path)),
    [folders, selected],
  )
  const groupCount = Math.max(1, Number(groups) || 1)
  // 每个勾选文件夹每组抽取张数（至少 1）
  const perGroupOf = (rel: string) => Math.max(1, Math.floor(counts[rel] ?? 1) || 1)
  const maxGroups = selectedFolders.length
    ? Math.min(...selectedFolders.map((f) => Math.floor(f.library_count / perGroupOf(f.relative_path))))
    : 0
  // 已勾选但成片数量不够（少于 组数 × 每组抽取张数）的文件夹：不能组装，避免批次悄悄少图片
  const shortfall = selectedFolders.filter(
    (f) => f.library_count < groupCount * perGroupOf(f.relative_path),
  )
  const shortfallLabels = shortfall
    .map((f) => `${f.relative_path} (${f.library_count}/${groupCount * perGroupOf(f.relative_path)})`)
    .join('、')
  const plannedTotal = selectedFolders.reduce(
    (sum, f) => sum + groupCount * perGroupOf(f.relative_path),
    0,
  )
  const orphans = folders.filter((f) => !f.in_references)
  const referenceFolders = folders.filter((f) => f.in_references)

  // ===== 图片查看器 =====

  const reloadImages = useCallback(
    async (folder: string, kind: 'staging' | 'library') => {
      try {
        const list =
          kind === 'staging'
            ? await stagingImages(projectId, folder)
            : await libraryImages(projectId, folder)
        setImages(list)
      } catch (e) {
        setMessage(t('flow.loadFailed') + String(e))
      }
    },
    [projectId, t],
  )

  const openViewer = async (folder: string, kind: 'staging' | 'library') => {
    setViewer({ folder, kind })
    setImages([])
    setPreviewIndex(null)
    await reloadImages(folder, kind)
  }

  const deleteImage = async (img: StagingImage | LibraryImage) => {
    if (!viewer) return
    if (!(await askConfirm(t('flow.deleteConfirm')))) return
    try {
      if (viewer.kind === 'staging') {
        await stagingDeleteImage(projectId, viewer.folder, img.path)
      } else {
        await libraryDeleteImage(projectId, viewer.folder, img.path)
      }
      await reloadImages(viewer.folder, viewer.kind)
      await load()
    } catch (e) {
      notify(String(e))
    }
  }

  const finishStaging = async () => {
    if (!viewer) return
    if (!(await askConfirm(t('flow.finishConfirm', { n: images.length })))) return
    try {
      const result = await stagingComplete(projectId, viewer.folder)
      setMessage(t('flow.finishDone', { n: result.moved }))
      await reloadImages(viewer.folder, viewer.kind)
      await load()
    } catch (e) {
      notify(String(e))
    }
  }

  const pauseTask = async (folder: WorkFolder) => {
    if (folder.active_task_id == null) return
    try {
      await taskPause(folder.active_task_id)
      setMessage(t('flow.taskPaused'))
      await load()
    } catch (e) {
      notify(String(e))
    }
  }

  /** 暂停/需人工处理后点击「恢复」：继续执行当前任务（风控暂停时后端会让本轮新开对话重新开始） */
  const resumeTask = async (folder: WorkFolder) => {
    if (folder.active_task_id == null) return
    try {
      await taskContinue(folder.active_task_id)
      setMessage(t('flow.taskResumed'))
      await load()
    } catch (e) {
      notify(String(e))
    }
  }

  const cancelTask = async (folder: WorkFolder) => {
    if (folder.active_task_id == null) return
    if (!(await askConfirm(t('flow.taskCancelConfirm')))) return
    try {
      await taskCancel(folder.active_task_id)
      setMessage(t('flow.taskCancelled'))
      await load()
    } catch (e) {
      notify(String(e))
    }
  }

  const migrateFolder = async (from: string) => {
    const to = migrateTargets[from]
    if (!to) return
    if (!(await askConfirm(t('flow.migrateConfirm', { from, to })))) return
    try {
      const result = await folderDataMigrate(projectId, from, to)
      setMessage(t('flow.migrateDone', { staging: result.moved_staging, library: result.moved_library, to }))
      await load()
    } catch (e) {
      notify(String(e))
    }
  }

  // ===== 生成 =====

  const openEditor = (folder: WorkFolder) => {
    if (expanded === folder.relative_path) {
      setExpanded(null)
      return
    }
    setExpanded(folder.relative_path)
    // 多提示词：旧配置里的单条 prompt 合并进列表；列表为空时留一个输入框
    const profile = folder.profile ?? {}
    const prompts = [...(profile.prompts ?? []), ...(profile.prompt ? [profile.prompt] : [])]
      .map((p) => p.trim())
      .filter((p) => p !== '')
    setDraft({ ...profile, prompt: null, prompts: prompts.length > 0 ? prompts : [''] })
    setRounds(String(DEFAULT_ROUNDS))
    setAccountId('')
  }

  const saveProfile = async (folder: WorkFolder) => {
    setBusy(`save-${folder.relative_path}`)
    try {
      await folderProfileSet(projectId, folder.relative_path, draft)
      setMessage(t('flow.profileSaved'))
      await load()
    } catch (e) {
      notify(String(e))
    } finally {
      setBusy(null)
    }
  }

  const startGenerate = async (folder: WorkFolder) => {
    setBusy(`gen-${folder.relative_path}`)
    try {
      await folderProfileSet(projectId, folder.relative_path, draft)
      await taskCreate(
        projectId,
        accountId ? Number(accountId) : null,
        Math.max(1, Math.min(999, Number(rounds) || DEFAULT_ROUNDS)),
        folder.relative_path,
      )
      setMessage(t('flow.generateStarted'))
      setExpanded(null)
      await load()
    } catch (e) {
      notify(String(e))
    } finally {
      setBusy(null)
    }
  }

  /**
   * 批量生成：为每个可生成的参考文件夹各创建一个生成任务，等价于逐个点「开始生成」。
   * 参数沿用各文件夹已保存的配置（提示词/模型/比例/风格/参考图数量/预期张数），
   * 轮数用默认轮数、账号自动选择；任务按创建顺序排队、串行执行。
   * 跳过正在生成的文件夹与没有参考图的文件夹。
   */
  const generateAll = async () => {
    const targets = referenceFolders.filter(
      (f) => f.reference_count > 0 && f.active_task_id == null,
    )
    const runningCount = referenceFolders.filter((f) => f.active_task_id != null).length
    const emptyCount = referenceFolders.filter((f) => f.reference_count === 0).length
    if (targets.length === 0) {
      setMessage(t('flow.batchGenerateNone'))
      return
    }
    if (!(await askConfirm(t('flow.batchGenerateConfirm', { n: targets.length, rounds: DEFAULT_ROUNDS })))) return
    setBusy('gen-all')
    const failures: string[] = []
    let created = 0
    for (const folder of targets) {
      try {
        await taskCreate(projectId, null, DEFAULT_ROUNDS, folder.relative_path)
        created += 1
      } catch (e) {
        failures.push(`${folder.relative_path}（${String(e)}）`)
      }
    }
    const notes = [
      t('flow.batchGenerateDone', { n: created }),
      runningCount > 0 ? t('flow.batchSkipRunning', { n: runningCount }) : '',
      emptyCount > 0 ? t('flow.batchSkipNoRefs', { n: emptyCount }) : '',
      failures.length > 0 ? t('flow.batchGenerateFailed', { folders: failures.join('、') }) : '',
    ].filter(Boolean)
    setMessage(notes.join(' '))
    setBusy(null)
    await load()
  }

  // ===== 组装与实况 =====

  const toggleSelected = (rel: string) => {
    setSelected((prev) => {
      const next = new Set(prev)
      if (next.has(rel)) next.delete(rel)
      else next.add(rel)
      return next
    })
  }

  const setPerGroup = (rel: string, value: string) => {
    const n = Math.floor(Number(value))
    const clamped = Number.isFinite(n) && n >= 1 ? n : 1
    setCounts((prev) => (prev[rel] === clamped ? prev : { ...prev, [rel]: clamped }))
  }

  const assemble = async () => {
    if (selected.size === 0) {
      setMessage(t('flow.selectFoldersFirst'))
      return
    }
    if (shortfall.length > 0) {
      setMessage(t('flow.insufficientImages', { n: groupCount, folders: shortfallLabels }))
      return
    }
    setBusy('assemble')
    setMessage('')
    setBatchLines([])
    let result
    try {
      const perGroup = Object.fromEntries(
        selectedFolders.map((f) => [f.relative_path, perGroupOf(f.relative_path)]),
      )
      result = await livePhotoAssemble(projectId, Array.from(selected), groupCount, perGroup)
    } catch (e) {
      setMessage(t('flow.assembleFailed') + String(e))
      setBusy(null)
      return
    }
    setMessage(
      t('flow.assembleDone', {
        groups: result.groups,
        total: result.total_images,
        name: result.name,
      }) + (result.clamped ? ' ' + t('flow.clamped', { n: result.groups }) : ''),
    )
    try {
      const jobId = await livePhotoBatchGenerate(result.batch_id)
      setBatchJob({ batchId: result.batch_id, jobId })
    } catch (e) {
      setMessage(t('flow.batchFailed') + String(e))
    }
    setBusy(null)
    await load()
  }

  const generateBatch = async (batch: Batch) => {
    setBusy(`batch-${batch.id}`)
    setBatchLines([])
    try {
      const jobId = await livePhotoBatchGenerate(batch.id)
      setBatchJob({ batchId: batch.id, jobId })
      setMessage(t('flow.batchRunning'))
      await load()
    } catch (e) {
      setMessage(t('flow.batchFailed') + String(e))
    } finally {
      setBusy(null)
    }
  }

  // 实况进度事件
  useEffect(() => {
    if (!batchJob) return
    let unlistenProgress: (() => void) | null = null
    let unlistenFinished: (() => void) | null = null
    let disposed = false
    ;(async () => {
      const offProgress = await listen<{ batch_id: number; job_id: string; line: string }>(
        'live-photo-progress',
        (event) => {
          if (event.payload.batch_id !== batchJob.batchId) return
          setBatchLines((prev) => [...prev.slice(-7), event.payload.line])
        },
      )
      const offFinished = await listen<BatchFinished>('live-photo-finished', (event) => {
        const r = event.payload
        if (r.batch_id !== batchJob.batchId) return
        if (r.ok) {
          setMessage(
            t('flow.batchDone', { n: r.success }) +
              (r.cleanup_note ? ` · ${r.cleanup_note}` : ''),
          )
        } else {
          setMessage(
            t('flow.batchFailed') + (r.error || r.preflight_error || ''),
          )
        }
        setBatchJob(null)
        load()
      })
      if (disposed) {
        offProgress()
        offFinished()
      } else {
        unlistenProgress = offProgress
        unlistenFinished = offFinished
      }
    })()
    return () => {
      disposed = true
      unlistenProgress?.()
      unlistenFinished?.()
    }
  }, [batchJob, load, t])

  // 大图预览：Esc 关闭，左右方向键切换
  useEffect(() => {
    if (previewIndex == null) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setPreviewIndex(null)
      else if (e.key === 'ArrowLeft') setPreviewIndex((i) => (i == null ? null : Math.max(0, i - 1)))
      else if (e.key === 'ArrowRight') setPreviewIndex((i) => (i == null ? null : Math.min(images.length - 1, i + 1)))
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [previewIndex, images.length])

  const batchStatusLabel = (status: string) => {    const key = `flow.batchStatus.${status}`
    const label = t(key)
    return label === key ? status : label
  }

  const viewerTitle = viewer
    ? t(viewer.kind === 'staging' ? 'flow.stagingTitle' : 'flow.libraryTitle', {
        folder: viewer.folder,
      })
    : ''

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
      {message && (
        <div style={{ background: '#f0fdf4', border: '1px solid #bbf7d0', borderRadius: '8px', padding: '10px 14px', fontSize: '12px', color: '#166534', overflowWrap: 'anywhere' }}>
          {message}
        </div>
      )}

      {/* 参考文件夹 */}
      <section style={cardStyle}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'flex-start', gap: '12px', marginBottom: '12px' }}>
          <div>
            <div style={{ fontSize: '14px', fontWeight: 600 }}>{t('flow.foldersTitle')}</div>
            <div style={hintStyle}>{t('flow.foldersHint')}</div>
          </div>
          <div style={{ display: 'flex', gap: '8px', flexShrink: 0 }}>
            <button
              onClick={generateAll}
              disabled={busy === 'gen-all'}
              title={t('flow.batchGenerateHint')}
              style={{ ...primaryStyle, opacity: busy === 'gen-all' ? 0.6 : 1 }}
            >
              {busy === 'gen-all' ? t('flow.batchGenerateRunning') : t('flow.batchGenerateAll')}
            </button>
            <button onClick={() => load()} style={btnStyle}>{t('btn.refresh')}</button>
          </div>
        </div>
        <div style={{ overflowX: 'auto' }}>
          <table style={{ width: '100%', borderCollapse: 'collapse' }}>
            <thead>
              <tr style={{ background: '#f9fafb' }}>
                {['flow.folderHeader', 'flow.refs', 'flow.staging', 'flow.library', 'flow.status', 'flow.actions'].map((key) => (
                  <th key={key} style={{ padding: '10px 12px', textAlign: 'left', fontSize: '12px', color: '#6b7280', fontWeight: 600 }}>
                    {t(key)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {folders.map((folder) => (
                <FolderRow
                  key={folder.relative_path}
                  folder={folder}
                  expanded={expanded === folder.relative_path}
                  busy={busy}
                  draft={draft}
                  rounds={rounds}
                  accountId={accountId}
                  accounts={accounts}
                  onToggle={() => openEditor(folder)}
                  onOpenViewer={(kind) => openViewer(folder.relative_path, kind)}
                  onDraftChange={setDraft}
                  onRoundsChange={setRounds}
                  onAccountChange={setAccountId}
                  onSave={() => saveProfile(folder)}
                  onGenerate={() => startGenerate(folder)}
                  onPause={() => pauseTask(folder)}
                  onResume={() => resumeTask(folder)}
                  onCancel={() => cancelTask(folder)}
                />
              ))}
              {folders.length === 0 && (
                <tr>
                  <td colSpan={6} style={{ padding: '24px', textAlign: 'center', color: '#9ca3af' }}>
                    {t('flow.noFolders')}
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
      </section>

      {/* 孤立文件夹：参考图里已不存在，通常是改过名 */}
      {orphans.length > 0 && (
        <section style={cardStyle}>
          <div style={{ fontSize: '14px', fontWeight: 600, marginBottom: '6px' }}>{t('flow.orphansTitle')}</div>
          <div style={{ ...hintStyle, marginBottom: '12px' }}>{t('flow.orphansHint')}</div>
          <div style={{ display: 'flex', flexDirection: 'column', gap: '10px' }}>
            {orphans.map((orphan) => (
              <div key={orphan.relative_path} style={{ display: 'flex', alignItems: 'center', gap: '10px', flexWrap: 'wrap', fontSize: '13px' }}>
                <span style={{ minWidth: '180px', fontWeight: 500 }}>{orphan.relative_path}</span>
                <span style={hintStyle}>{t('flow.orphanCounts', { staging: orphan.staging_count, library: orphan.library_count })}</span>
                <select
                  value={migrateTargets[orphan.relative_path] ?? ''}
                  onChange={(e) => setMigrateTargets((prev) => ({ ...prev, [orphan.relative_path]: e.target.value }))}
                  style={{ ...btnStyle, minWidth: '180px' }}
                >
                  <option value="">{t('flow.migrateTarget')}</option>
                  {referenceFolders.map((ref) => <option key={ref.relative_path} value={ref.relative_path}>{ref.relative_path}</option>)}
                </select>
                <button
                  onClick={() => migrateFolder(orphan.relative_path)}
                  disabled={!migrateTargets[orphan.relative_path]}
                  style={{ ...primaryStyle, opacity: migrateTargets[orphan.relative_path] ? 1 : 0.5 }}
                >
                  {t('flow.migrate')}
                </button>
              </div>
            ))}
          </div>
        </section>
      )}

      {/* 组装 */}
      <section style={cardStyle}>
        <div style={{ fontSize: '14px', fontWeight: 600, marginBottom: '6px' }}>{t('flow.assemblyTitle')}</div>
        <div style={{ ...hintStyle, marginBottom: '12px' }}>{t('flow.assemblyHint')}</div>
        <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', marginBottom: '12px' }}>
          {/* 始终显示全部文件夹：成片数量变化不会让勾选项消失，勾选状态保持 */}
          {folders.filter((f) => f.in_references || f.library_count > 0).map((folder) => {
            const checked = selected.has(folder.relative_path)
            const empty = folder.library_count === 0
            const perGroup = perGroupOf(folder.relative_path)
            return (
              <div
                key={folder.relative_path}
                style={{ display: 'flex', alignItems: 'center', gap: '6px', fontSize: '13px', border: '1px solid #e5e5e5', borderRadius: '999px', padding: '4px 10px', opacity: empty && !checked ? 0.7 : 1 }}
              >
                <label style={{ display: 'flex', alignItems: 'center', gap: '6px', cursor: 'pointer' }}>
                  <input type="checkbox" checked={checked} onChange={() => toggleSelected(folder.relative_path)} />
                  {folder.relative_path}
                  <span style={{ color: empty ? '#d97706' : '#9ca3af', fontSize: '11px' }}>{folder.library_count}</span>
                </label>
                {checked && (
                  <span style={{ display: 'flex', alignItems: 'center', gap: '4px', fontSize: '11px', color: '#6b7280', borderLeft: '1px solid #e5e5e5', paddingLeft: '8px' }}>
                    {t('flow.perGroupLabel')}
                    <input
                      type="number"
                      min={1}
                      step={1}
                      value={perGroup}
                      onChange={(e) => setPerGroup(folder.relative_path, e.target.value)}
                      title={t('flow.perGroupTitle')}
                      style={{ width: '48px', padding: '2px 4px', border: '1px solid #d1d5db', borderRadius: '6px', fontSize: '12px' }}
                    />
                    {t('flow.perGroupUnit')}
                  </span>
                )}
              </div>
            )
          })}
          {folders.every((f) => f.library_count === 0) && <span style={hintStyle}>{t('flow.needLibrary')}</span>}
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: '10px', flexWrap: 'wrap' }}>
          <label style={{ fontSize: '13px' }}>
            {t('flow.groups')}
            <input type="number" min={1} value={groups} onChange={(e) => setGroups(e.target.value)} style={{ ...btnStyle, width: '72px', marginLeft: '6px' }} />
          </label>
          <span style={hintStyle}>{t('flow.maxGroups', { n: maxGroups })}</span>
          {selectedFolders.length > 0 && (
            <span style={hintStyle}>{t('flow.totalPreview', { n: plannedTotal })}</span>
          )}
          <button onClick={assemble} disabled={busy === 'assemble' || selected.size === 0 || shortfall.length > 0} style={{ ...primaryStyle, opacity: busy === 'assemble' || selected.size === 0 || shortfall.length > 0 ? 0.5 : 1 }}>
            {busy === 'assemble' ? t('flow.assembling') : t('flow.assembleAndGenerate')}
          </button>
        </div>
        {shortfall.length > 0 && (
          <div style={{ marginTop: '8px', fontSize: '12px', color: '#b91c1c' }}>
            {t('flow.insufficientImages', { n: groupCount, folders: shortfallLabels })}
          </div>
        )}
        {batchJob && (
          <div style={{ marginTop: '12px', background: '#fffbeb', border: '1px solid #fde68a', borderRadius: '8px', padding: '10px 12px', fontSize: '12px', color: '#92400e' }}>
            <div style={{ fontWeight: 600, marginBottom: '4px' }}>{t('flow.batchRunning')}</div>
            {batchLines.map((line, index) => (
              <div key={index} style={{ overflowWrap: 'anywhere' }}>{line}</div>
            ))}
          </div>
        )}
      </section>

      {/* 批次 */}
      <section style={cardStyle}>
        <div style={{ fontSize: '14px', fontWeight: 600, marginBottom: '12px' }}>{t('flow.batchesTitle')}</div>
        <div style={{ overflowX: 'auto' }}>
          <table style={{ width: '100%', borderCollapse: 'collapse' }}>
            <thead>
              <tr style={{ background: '#f9fafb' }}>
                {['flow.batchName', 'flow.status', 'flow.batchImages', 'flow.createdAt', 'flow.actions'].map((key) => (
                  <th key={key} style={{ padding: '10px 12px', textAlign: 'left', fontSize: '12px', color: '#6b7280', fontWeight: 600 }}>{t(key)}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {batches.map((batch) => (
                <tr key={batch.id} style={{ borderBottom: '1px solid #e5e5e5' }}>
                  <td style={{ padding: '10px 12px', fontSize: '13px' }}>{batch.name}</td>
                  <td style={{ padding: '10px 12px' }}>
                    <span style={{ display: 'inline-block', padding: '2px 8px', borderRadius: '10px', fontSize: '11px', color: '#fff', backgroundColor: BATCH_STATUS_COLORS[batch.status] || '#6b7280' }}>
                      {batchStatusLabel(batch.status)}
                    </span>
                  </td>
                  <td style={{ padding: '10px 12px', fontSize: '13px', color: '#6b7280' }}>
                    {batch.success}/{batch.total_images}
                    {batch.failed > 0 ? ` · ${t('flow.failedCount', { n: batch.failed })}` : ''}
                  </td>
                  <td style={{ padding: '10px 12px', fontSize: '12px', color: '#6b7280' }}>{formatDateTime(batch.created_at)}</td>
                  <td style={{ padding: '10px 12px', display: 'flex', gap: '6px', flexWrap: 'wrap' }}>
                    {(batch.status === 'assembled' || batch.status === 'failed') && (
                      <button onClick={() => generateBatch(batch)} disabled={busy === `batch-${batch.id}` || batchJob != null} style={primaryStyle}>
                        {batch.status === 'failed' ? t('flow.batchRetry') : t('flow.batchGenerate')}
                      </button>
                    )}
                    <button onClick={() => livePhotoBatchOpen(batch.id).catch((e) => notify(String(e)))} style={btnStyle}>{t('flow.batchOpen')}</button>
                  </td>
                </tr>
              ))}
              {batches.length === 0 && (
                <tr><td colSpan={5} style={{ padding: '24px', textAlign: 'center', color: '#9ca3af' }}>{t('flow.batchEmpty')}</td></tr>
              )}
            </tbody>
          </table>
        </div>
      </section>

      {/* 图片查看器 */}
      {viewer && (
        <div
          onClick={() => setViewer(null)}
          style={{ position: 'fixed', inset: 0, zIndex: 1000, background: 'rgba(0,0,0,0.75)', display: 'flex', alignItems: 'center', justifyContent: 'center', padding: '24px', boxSizing: 'border-box' }}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{ background: '#fff', borderRadius: '12px', width: 'min(1100px, 92vw)', maxHeight: '86vh', display: 'flex', flexDirection: 'column', overflow: 'hidden' }}
          >
            <div style={{ padding: '14px 18px', borderBottom: '1px solid #e5e5e5', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '10px' }}>
              <div style={{ fontSize: '14px', fontWeight: 600 }}>{viewerTitle}</div>
              <div style={{ display: 'flex', gap: '8px' }}>
                {viewer.kind === 'staging' && (
                  <button onClick={finishStaging} disabled={images.length === 0} style={{ ...primaryStyle, opacity: images.length === 0 ? 0.5 : 1 }}>
                    {t('flow.finishToLibrary')}
                  </button>
                )}
                <button onClick={() => setViewer(null)} style={btnStyle}>{t('flow.close')}</button>
              </div>
            </div>
            <div style={{ padding: '18px', overflowY: 'auto' }}>
              {images.length === 0 ? (
                <div style={{ padding: '40px', textAlign: 'center', color: '#9ca3af' }}>
                  {t(viewer.kind === 'staging' ? 'flow.stagingEmpty' : 'flow.libraryEmpty')}
                </div>
              ) : (
                <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fill, minmax(260px, 1fr))', gap: '14px' }}>
                  {images.map((img, index) => (
                    <div key={img.path} style={{ border: '1px solid #e5e5e5', borderRadius: '8px', overflow: 'hidden' }}>
                      <div style={{ background: '#f3f4f6' }}>
                        <img
                          src={convertFileSrc(img.path)}
                          alt={img.file}
                          title={t('flow.clickToPreview')}
                          onClick={() => setPreviewIndex(index)}
                          style={{ display: 'block', width: '100%', height: '320px', objectFit: 'contain', cursor: 'zoom-in' }}
                          onError={(e) => { (e.target as HTMLElement).style.display = 'none' }}
                        />
                      </div>
                      <div style={{ padding: '8px', display: 'flex', flexDirection: 'column', gap: '6px' }}>
                        <div style={{ fontSize: '11px', color: '#6b7280', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }} title={'relative_path' in img ? img.relative_path : img.file}>
                          {'relative_path' in img ? img.relative_path : img.file}
                        </div>
                        <button onClick={() => deleteImage(img)} style={{ ...btnStyle, padding: '3px 8px', fontSize: '11px', color: '#b91c1c', borderColor: '#fecaca' }}>
                          {t('flow.deleteImage')}
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </div>
        </div>
      )}

      {/* 大图预览：点击缩略图打开，Esc 关闭，左右方向键切换 */}
      {previewIndex != null && images[previewIndex] && (
        <div
          onClick={() => setPreviewIndex(null)}
          style={{ position: 'fixed', inset: 0, zIndex: 1100, background: 'rgba(0,0,0,0.92)', display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center', gap: '12px', padding: '24px', boxSizing: 'border-box' }}
        >
          <img
            src={convertFileSrc(images[previewIndex].path)}
            alt={images[previewIndex].file}
            onClick={(e) => e.stopPropagation()}
            style={{ maxWidth: '94vw', maxHeight: '82vh', objectFit: 'contain', background: '#111', borderRadius: '4px' }}
          />
          <div onClick={(e) => e.stopPropagation()} style={{ display: 'flex', alignItems: 'center', gap: '10px', color: '#e5e7eb', fontSize: '13px' }}>
            <button onClick={() => setPreviewIndex(Math.max(0, previewIndex - 1))} disabled={previewIndex === 0} style={{ ...btnStyle, background: 'transparent', color: '#e5e7eb', borderColor: '#4b5563', opacity: previewIndex === 0 ? 0.4 : 1 }}>←</button>
            <span style={{ minWidth: '84px', textAlign: 'center', fontVariantNumeric: 'tabular-nums' }}>{previewIndex + 1} / {images.length}</span>
            <button onClick={() => setPreviewIndex(Math.min(images.length - 1, previewIndex + 1))} disabled={previewIndex >= images.length - 1} style={{ ...btnStyle, background: 'transparent', color: '#e5e7eb', borderColor: '#4b5563', opacity: previewIndex >= images.length - 1 ? 0.4 : 1 }}>→</button>
            <button onClick={() => setPreviewIndex(null)} style={{ ...btnStyle, background: 'transparent', color: '#e5e7eb', borderColor: '#4b5563', marginLeft: '8px' }}>{t('flow.close')}</button>
          </div>
          <div style={{ color: '#9ca3af', fontSize: '12px', maxWidth: '92vw', overflowWrap: 'anywhere', textAlign: 'center' }}>
            {images[previewIndex].file}
          </div>
        </div>
      )}
    </div>
  )
}

interface FolderRowProps {
  folder: WorkFolder
  expanded: boolean
  busy: string | null
  draft: FolderProfile
  rounds: string
  accountId: string
  accounts: Account[]
  onToggle: () => void
  onOpenViewer: (kind: 'staging' | 'library') => void
  onDraftChange: (next: FolderProfile) => void
  onRoundsChange: (next: string) => void
  onAccountChange: (next: string) => void
  onSave: () => void
  onGenerate: () => void
  onPause: () => void
  onResume: () => void
  onCancel: () => void
}

function FolderRow({
  folder,
  expanded,
  busy,
  draft,
  rounds,
  accountId,
  accounts,
  onToggle,
  onOpenViewer,
  onDraftChange,
  onRoundsChange,
  onAccountChange,
  onSave,
  onGenerate,
  onPause,
  onResume,
  onCancel,
}: FolderRowProps) {
  const { t } = useI18n()
  const generating = folder.active_task_id != null
  // 暂停 / 需人工处理（含豆包风控验证码）的任务可点击「恢复」继续
  const taskStatus = folder.active_task_status ?? ''
  const resumable =
    generating && (taskStatus === 'paused' || taskStatus === 'needs_manual_intervention' || taskStatus === 'waiting_confirmation')
  const cell: React.CSSProperties = { padding: '10px 12px', fontSize: '13px' }
  const smallSelect: React.CSSProperties = { ...btnStyle, marginLeft: '6px' }
  const prompts = draft.prompts ?? []
  const setPrompts = (next: string[]) => onDraftChange({ ...draft, prompts: next })
  const updatePrompt = (index: number, value: string) => {
    setPrompts(prompts.map((p, i) => (i === index ? value : p)))
  }
  const addPrompt = () => setPrompts([...prompts, ''])
  const removePrompt = (index: number) => setPrompts(prompts.filter((_, i) => i !== index))

  return (
    <>
      <tr style={{ borderBottom: '1px solid #e5e5e5' }}>
        <td style={{ ...cell, fontWeight: 500 }}>{folder.relative_path}</td>
        <td style={{ ...cell, color: '#6b7280' }}>{folder.reference_count}</td>
        <td style={cell}>
          <button onClick={() => onOpenViewer('staging')} disabled={folder.staging_count === 0} style={{ ...btnStyle, padding: '3px 8px', fontSize: '12px', opacity: folder.staging_count === 0 ? 0.5 : 1 }}>
            {folder.staging_count}
          </button>
        </td>
        <td style={cell}>
          <button onClick={() => onOpenViewer('library')} disabled={folder.library_count === 0} style={{ ...btnStyle, padding: '3px 8px', fontSize: '12px', opacity: folder.library_count === 0 ? 0.5 : 1 }}>
            {folder.library_count}
          </button>
        </td>
        <td style={cell}>
          {generating ? (
            resumable ? (
              <span style={{ color: '#b91c1c', fontSize: '12px' }}>
                {taskStatus === 'needs_manual_intervention' ? t('flow.needManualStatus') : t('flow.pausedStatus')}
              </span>
            ) : (
              <span style={{ color: '#d97706', fontSize: '12px' }}>{t('flow.generating')}</span>
            )
          ) : (
            <span style={{ color: '#9ca3af', fontSize: '12px' }}>-</span>
          )}
        </td>
        <td style={{ ...cell, display: 'flex', gap: '6px', flexWrap: 'wrap' }}>
          <button onClick={onToggle} style={btnStyle} disabled={!folder.in_references}>
            {t('flow.generate')}
          </button>
          {generating && resumable && (
            <>
              <button onClick={onResume} style={primaryStyle}>{t('flow.resumeTask')}</button>
              <button onClick={onCancel} style={{ ...btnStyle, color: '#b91c1c', borderColor: '#fecaca' }}>{t('flow.cancelTask')}</button>
            </>
          )}
          {generating && !resumable && (
            <>
              <button onClick={onPause} style={btnStyle}>{t('flow.pauseTask')}</button>
              <button onClick={onCancel} style={{ ...btnStyle, color: '#b91c1c', borderColor: '#fecaca' }}>{t('flow.cancelTask')}</button>
            </>
          )}
        </td>
      </tr>
      {expanded && (
        <tr style={{ background: '#f9fafb' }}>
          <td colSpan={6} style={{ padding: '16px 20px' }}>
            <div style={{ display: 'flex', flexDirection: 'column', gap: '12px', maxWidth: '900px' }}>
              <div>
                <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '12px', marginBottom: '4px' }}>
                  <div style={{ fontSize: '12px', fontWeight: 600 }}>
                    {t('flow.prompt')}
                    <span style={{ marginLeft: '8px', fontWeight: 400, color: '#6b7280' }}>
                      {t('flow.promptMultiHint')}
                    </span>
                  </div>
                  <button onClick={addPrompt} style={{ ...btnStyle, padding: '2px 10px', fontSize: '12px', whiteSpace: 'nowrap' }}>
                    {t('flow.addPrompt')}
                  </button>
                </div>
                {prompts.length === 0 && (
                  <div style={{ fontSize: '12px', color: '#9ca3af', padding: '6px 0' }}>{t('flow.promptPlaceholder')}</div>
                )}
                {prompts.map((value, index) => (
                  <div key={index} style={{ display: 'flex', gap: '8px', alignItems: 'flex-start', marginBottom: '8px' }}>
                    <span style={{ fontSize: '12px', color: '#6b7280', minWidth: '20px', paddingTop: '10px' }}>{index + 1}</span>
                    <textarea
                      rows={4}
                      value={value}
                      placeholder={t('flow.promptPlaceholder')}
                      onChange={(e) => updatePrompt(index, e.target.value)}
                      style={{ flex: 1, padding: '10px', border: '1px solid #d1d5db', borderRadius: '6px', fontFamily: 'monospace', fontSize: '13px', boxSizing: 'border-box' }}
                    />
                    <button
                      onClick={() => removePrompt(index)}
                      title={t('flow.removePrompt')}
                      style={{ ...btnStyle, padding: '2px 10px', fontSize: '12px', color: '#b91c1c', borderColor: '#fecaca', marginTop: '8px' }}
                    >
                      {t('flow.removePrompt')}
                    </button>
                  </div>
                ))}
              </div>
              <div style={{ display: 'flex', gap: '12px', flexWrap: 'wrap', alignItems: 'flex-end' }}>
                <label style={{ fontSize: '13px' }}>
                  {t('settings.genParamsModel')}
                  <select value={draft.model ?? ''} onChange={(e) => onDraftChange({ ...draft, model: e.target.value || null })} style={smallSelect}>
                    <option value="">{t('projects.inheritGlobal')}</option>
                    {GEN_MODEL_OPTIONS.map((m) => <option key={m} value={m}>{m}</option>)}
                  </select>
                </label>
                <label style={{ fontSize: '13px' }}>
                  {t('settings.genParamsRatio')}
                  <select value={draft.ratio ?? ''} onChange={(e) => onDraftChange({ ...draft, ratio: e.target.value || null })} style={smallSelect}>
                    <option value="">{t('projects.inheritGlobal')}</option>
                    {GEN_RATIO_OPTIONS.map((r) => <option key={r} value={r}>{r}</option>)}
                  </select>
                </label>
                <label style={{ fontSize: '13px' }}>
                  {t('settings.genParamsStyle')}
                  <select value={draft.style ?? ''} onChange={(e) => onDraftChange({ ...draft, style: e.target.value || null })} style={smallSelect}>
                    <option value="">{t('projects.inheritGlobal')}</option>
                    {GEN_STYLE_OPTIONS.map((s) => <option key={s} value={s}>{s}</option>)}
                  </select>
                </label>
                <label style={{ fontSize: '13px' }}>
                  {t('flow.referenceCount')}
                  <input type="number" min={1} max={20} value={draft.reference_count ?? ''} onChange={(e) => onDraftChange({ ...draft, reference_count: e.target.value === '' ? null : Number(e.target.value) })} style={{ ...btnStyle, width: '72px', marginLeft: '6px' }} />
                </label>
                <label style={{ fontSize: '13px' }}>
                  {t('flow.expectedImages')}
                  <input type="number" min={1} max={20} value={draft.expected_images ?? ''} onChange={(e) => onDraftChange({ ...draft, expected_images: e.target.value === '' ? null : Number(e.target.value) })} style={{ ...btnStyle, width: '72px', marginLeft: '6px' }} />
                </label>
              </div>
              <div style={{ display: 'flex', gap: '12px', flexWrap: 'wrap', alignItems: 'flex-end' }}>
                <label style={{ fontSize: '13px' }}>
                  {t('flow.rounds')}
                  <input type="number" min={1} max={999} value={rounds} onChange={(e) => onRoundsChange(e.target.value)} style={{ ...btnStyle, width: '72px', marginLeft: '6px' }} />
                </label>
                <label style={{ fontSize: '13px' }}>
                  {t('flow.account')}
                  <select value={accountId} onChange={(e) => onAccountChange(e.target.value)} style={smallSelect}>
                    <option value="">{t('flow.accountAuto')}</option>
                    {accounts.map((a) => <option key={a.id} value={a.id}>{a.name}</option>)}
                  </select>
                </label>
              </div>
              <div style={{ display: 'flex', gap: '8px', justifyContent: 'flex-end' }}>
                <button onClick={onSave} disabled={busy === `save-${folder.relative_path}`} style={btnStyle}>
                  {t('flow.saveProfile')}
                </button>
                <button onClick={onGenerate} disabled={busy === `gen-${folder.relative_path}` || generating} style={{ ...primaryStyle, opacity: busy === `gen-${folder.relative_path}` || generating ? 0.5 : 1 }}>
                  {t('flow.startGenerate')}
                </button>
              </div>
            </div>
          </td>
        </tr>
      )}
    </>
  )
}
