/**
 * src/pages/ProjectWorkspace.tsx
 *
 * 项目工作台：参考图、成片流程、提示词与参数。
 * 旧的「任务」列表已由「成片流程」取代；任务队列页面已移除。
 */

import { useEffect, useState } from 'react'
import { convertFileSrc } from '@tauri-apps/api/core'
import { open as openDialog } from '@tauri-apps/plugin-dialog'
import {
  projectPromptGet,
  projectPromptSet,
  projectGenParamsGet,
  projectGenParamsSet,
  projectExpectedImagesGet,
  projectExpectedImagesSet,
  projectReferenceImagesGet,
  projectReferenceImagesSet,
  projectReferenceStats,
  projectRefList,
  projectRefOpen,
  projectRefImportXhs,
  projectOpenFolder,
  projectOpenReferencesFolder,
  GEN_MODEL_OPTIONS,
  GEN_RATIO_OPTIONS,
  GEN_STYLE_OPTIONS,
  type GenParams,
  type ProjectReferenceStats,
  type ReferenceItem,
} from '@/hooks/api'
import { useI18n } from '@/i18n'
import { useSaveHint } from '@/hooks/useSaveHint'
import { notify } from '@/utils/dialog'
import FolderWorkflow from '@/pages/FolderWorkflow'

type Tab = 'refs' | 'flow' | 'settings'

const btnStyle: React.CSSProperties = {
  padding: '6px 12px', border: '1px solid #d1d5db', borderRadius: '6px',
  background: '#fff', cursor: 'pointer', fontSize: '13px', marginRight: '6px',
}
const primaryStyle: React.CSSProperties = {
  ...btnStyle, background: '#166534', color: '#fff', border: '1px solid #166534',
}

interface Props {
  projectId: number
  projectName: string
  onBack: () => void
}

/** 文件夹排序：数字前缀按数值升序在前，其余按名称（与后端抽图规则一致）。 */
function numericPrefix(name: string): number | null {
  const match = /^(\d+)(?:[\s._-]|$)/.exec(name)
  if (!match) return null
  const n = Number.parseInt(match[1], 10)
  return Number.isFinite(n) ? n : null
}

function compareFolders(a: string, b: string): number {
  const pa = numericPrefix(a)
  const pb = numericPrefix(b)
  if (pa !== null && pb !== null && pa !== pb) return pa - pb
  if (pa !== null && pb === null) return -1
  if (pa === null && pb !== null) return 1
  return a.localeCompare(b)
}

function groupRefsByFolder(items: ReferenceItem[]): { folder: string; items: ReferenceItem[] }[] {
  const map = new Map<string, ReferenceItem[]>()
  for (const item of items) {
    const key = item.folder && item.folder.trim() ? item.folder : '.'
    const list = map.get(key)
    if (list) list.push(item)
    else map.set(key, [item])
  }
  return Array.from(map.entries())
    .map(([folder, list]) => ({ folder, items: list }))
    .sort((a, b) => compareFolders(a.folder, b.folder))
}

export default function ProjectWorkspace({ projectId, projectName, onBack }: Props) {
  const { t } = useI18n()
  const promptHint = useSaveHint()
  const paramsHint = useSaveHint()
  const [tab, setTab] = useState<Tab>('flow')

  const [prompt, setPrompt] = useState('')
  const [savingPrompt, setSavingPrompt] = useState(false)
  const [genParams, setGenParams] = useState<GenParams>({})
  const [expected, setExpected] = useState('')
  const [referenceCount, setReferenceCount] = useState('')
  const [stats, setStats] = useState<ProjectReferenceStats | null>(null)
  const [refs, setRefs] = useState<ReferenceItem[]>([])
  const [importingXhs, setImportingXhs] = useState(false)

  useEffect(() => {
    if (tab === 'settings') {
      projectPromptGet(projectId).then(setPrompt).catch(() => {})
      projectGenParamsGet(projectId).then(setGenParams).catch(() => {})
      projectExpectedImagesGet(projectId).then((v) => setExpected(v == null ? '' : String(v))).catch(() => {})
      projectReferenceImagesGet(projectId).then((v) => setReferenceCount(v == null ? '' : String(v))).catch(() => {})
    }
    if (tab === 'refs') {
      projectReferenceStats(projectId).then(setStats).catch(() => {})
      projectRefList(projectId).then(setRefs).catch(() => {})
    }
  }, [tab, projectId])

  async function savePrompt() {
    setSavingPrompt(true)
    try {
      await projectPromptSet(projectId, prompt)
      promptHint.markSaved(t('common.savedHint'))
    } catch (e) {
      notify(t('btn.save') + e)
    } finally {
      setSavingPrompt(false)
    }
  }

  async function saveParams() {
    try {
      await projectGenParamsSet(projectId, genParams)
      const expectedValue = expected.trim() === '' ? null : Math.max(1, Math.min(20, Number(expected) || 1))
      await projectExpectedImagesSet(projectId, expectedValue)
      const referenceValue = referenceCount.trim() === '' ? null : Math.max(1, Math.min(20, Number(referenceCount) || 1))
      await projectReferenceImagesSet(projectId, referenceValue)
      paramsHint.markSaved(t('common.savedHint'))
    } catch (e) {
      notify(t('btn.save') + e)
    }
  }

  /** 导入小红书笔记图：按文件名页号自动归入 1-封面、2-02… 文件夹 */
  async function handleImportXhs() {
    const picked = await openDialog({ directory: true, multiple: false, title: t('workspace.importXhsPickTitle') })
    if (!picked || Array.isArray(picked)) return
    setImportingXhs(true)
    try {
      const result = await projectRefImportXhs(projectId, picked as string)
      projectReferenceStats(projectId).then(setStats).catch(() => {})
      projectRefList(projectId).then(setRefs).catch(() => {})
      const lines: string[] = []
      if (result.added > 0) {
        lines.push(t('workspace.importXhsDone', {
          added: result.added,
          folders: result.folders.length,
          created: result.created_folders.length,
        }))
      } else {
        lines.push(t('workspace.importXhsNothing'))
      }
      if (result.skipped_existing > 0) {
        lines.push(t('workspace.importXhsSkippedExisting', { n: result.skipped_existing }))
      }
      if (result.skipped.length > 0) {
        lines.push(t('workspace.importXhsSkippedUnknown', { n: result.skipped.length, list: result.skipped.join('\n') }))
      }
      notify(lines.join('\n'))
    } catch (e) {
      notify(t('workspace.importXhsFailed') + e)
    } finally {
      setImportingXhs(false)
    }
  }

  const refGroups = groupRefsByFolder(refs)

  return (
    <div style={{ padding: '24px', display: 'flex', flexDirection: 'column', gap: '20px' }}>
      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '12px' }}>
        <div>
          <h2 style={{ fontSize: '20px', fontWeight: '600', margin: 0 }}>{t('workspace.title')} · {projectName}</h2>
        </div>
        <div style={{ display: 'flex', gap: '6px' }}>
          <button onClick={() => projectOpenFolder(projectId).catch((e) => notify(e))} style={btnStyle}>{t('btn.openFolder')}</button>
          <button onClick={onBack} style={btnStyle}>← {t('roundDetail.back')}</button>
        </div>
      </div>

      <div style={{ display: 'flex', gap: '8px', borderBottom: '1px solid #e5e5e5' }}>
        {([['refs', 'workspace.tabRefs'], ['flow', 'flow.tab'], ['settings', 'workspace.tabSettings']] as [Tab, string][]).map(([key, label]) => (
          <button
            key={key}
            onClick={() => setTab(key)}
            style={{
              padding: '10px 16px', border: 'none', borderBottom: tab === key ? '2px solid #166534' : '2px solid transparent',
              background: 'transparent', color: tab === key ? '#166534' : '#6b7280', cursor: 'pointer', fontSize: '13px', fontWeight: tab === key ? 600 : 500,
            }}
          >
            {t(label)}
          </button>
        ))}
      </div>

      {tab === 'refs' && (
        <div style={{ background: '#fff', border: '1px solid #e5e5e5', borderRadius: '12px', padding: '20px', display: 'flex', flexDirection: 'column', gap: '18px' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
            <div style={{ fontSize: '13px', color: '#6b7280' }}>
              {stats ? t('projects.chartBars', { n: stats.total_images, folders: stats.folder_count }) : '…'}
            </div>
            <div style={{ display: 'flex', gap: '6px' }}>
              <button onClick={handleImportXhs} disabled={importingXhs} style={btnStyle} title={t('workspace.importXhsTitle')}>
                {importingXhs ? t('workspace.importingXhs') : t('workspace.importXhs')}
              </button>
              <button onClick={() => projectOpenReferencesFolder(projectId).catch((e) => notify(e))} style={btnStyle} title={t('workspace.openRefsFolderTitle')}>{t('btn.openFolder')}</button>
            </div>
          </div>
          {refGroups.map((group) => {
            const isRoot = group.folder === '.'
            return (
            <div key={group.folder}>
              <div style={{ display: 'flex', alignItems: 'baseline', gap: '8px', marginBottom: '10px', paddingBottom: '6px', borderBottom: '1px solid #f0f0f0', flexWrap: 'wrap' }}>
                <span style={{ fontSize: '14px', fontWeight: 600, color: isRoot ? '#92400e' : '#374151' }}>
                  {isRoot ? t('projects.folderRoot') : group.folder}
                </span>
                <span style={{ fontSize: '12px', color: '#9ca3af' }}>{group.items.length}</span>
                {isRoot && (
                  <span title={t('projects.rootIgnoredHint')} style={{ fontSize: '12px', background: '#fef3c7', color: '#92400e', border: '1px solid #fcd34d', borderRadius: '999px', padding: '2px 10px' }}>
                    {t('projects.rootIgnored')}
                  </span>
                )}
              </div>
              {isRoot && (
                <div style={{ fontSize: '12px', color: '#92400e', background: '#fffbeb', border: '1px solid #fde68a', borderRadius: '6px', padding: '8px 10px', marginBottom: '10px' }}>
                  {t('projects.rootIgnoredHint')}
                </div>
              )}
              <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fill, minmax(140px, 1fr))', gap: '12px', alignItems: 'start' }}>
                {group.items.map((item) => (
                  <div key={item.path} style={{ border: '1px solid #e5e5e5', borderRadius: '8px', overflow: 'hidden' }}>
                    <div style={{ width: '100%', background: '#f3f4f6' }}>
                      <img src={convertFileSrc(item.path)} alt={item.name} style={{ display: 'block', width: '100%', height: '110px', objectFit: 'contain' }} onError={(e) => { (e.target as HTMLElement).style.display = 'none' }} />
                    </div>
                    <div style={{ padding: '6px', display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '4px' }}>
                      <span style={{ fontSize: '11px', color: '#6b7280', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }} title={item.relative_path}>{item.name}</span>
                      <button onClick={() => projectRefOpen(projectId, item.path).catch((e) => notify(e))} style={{ ...btnStyle, padding: '2px 6px', margin: 0, fontSize: '11px' }}>{t('btn.view')}</button>
                    </div>
                  </div>
                ))}
              </div>
            </div>
            )
          })}
          {refGroups.length === 0 && <div style={{ padding: '32px', textAlign: 'center', color: '#9ca3af' }}>{t('roundDetail.noImages')}</div>}
        </div>
      )}

      {tab === 'flow' && <FolderWorkflow projectId={projectId} />}

      {tab === 'settings' && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '16px', maxWidth: '860px' }}>
          <div style={{ background: '#fff', border: '1px solid #e5e5e5', borderRadius: '12px', padding: '20px' }}>
            <div style={{ fontSize: '14px', fontWeight: 600, marginBottom: '10px' }}>{t('workspace.tabSettings')}</div>
            <textarea value={prompt} onChange={(e) => setPrompt(e.target.value)} rows={10} style={{ width: '100%', padding: '10px', border: '1px solid #d1d5db', borderRadius: '6px', fontFamily: 'monospace', fontSize: '13px' }} />
            <div style={{ marginTop: '10px', display: 'flex', justifyContent: 'flex-end', alignItems: 'center', gap: '10px' }}>
              {promptHint.hint && <span style={{ fontSize: '12px', color: '#166534' }}>{promptHint.hint}</span>}
              <button onClick={savePrompt} disabled={savingPrompt} style={primaryStyle}>
                {savingPrompt ? t('common.saving') : t('btn.save')}
              </button>
            </div>
          </div>
          <div style={{ background: '#fff', border: '1px solid #e5e5e5', borderRadius: '12px', padding: '20px', display: 'flex', flexDirection: 'column', gap: '12px' }}>
            <div style={{ fontSize: '14px', fontWeight: 600 }}>{t('projects.params')}</div>
            <div style={{ display: 'flex', gap: '12px', flexWrap: 'wrap' }}>
              <label style={{ fontSize: '13px', color: '#374151' }}>
                {t('settings.genParamsModel')}
                <select value={genParams.model ?? ''} onChange={(e) => setGenParams({ ...genParams, model: e.target.value || null })} style={{ ...btnStyle, marginLeft: '6px' }}>
                  <option value="">{t('projects.inheritGlobal')}</option>
                  {GEN_MODEL_OPTIONS.map((m) => <option key={m} value={m}>{m}</option>)}
                </select>
              </label>
              <label style={{ fontSize: '13px', color: '#374151' }}>
                {t('settings.genParamsRatio')}
                <select value={genParams.ratio ?? ''} onChange={(e) => setGenParams({ ...genParams, ratio: e.target.value || null })} style={{ ...btnStyle, marginLeft: '6px' }}>
                  <option value="">{t('projects.inheritGlobal')}</option>
                  {GEN_RATIO_OPTIONS.map((r) => <option key={r} value={r}>{r}</option>)}
                </select>
              </label>
              <label style={{ fontSize: '13px', color: '#374151' }}>
                {t('settings.genParamsStyle')}
                <select value={genParams.style ?? ''} onChange={(e) => setGenParams({ ...genParams, style: e.target.value || null })} style={{ ...btnStyle, marginLeft: '6px' }}>
                  <option value="">{t('projects.inheritGlobal')}</option>
                  {GEN_STYLE_OPTIONS.map((o) => <option key={o} value={o}>{o}</option>)}
                </select>
              </label>
              <label style={{ fontSize: '13px', color: '#374151' }}>
                {t('projects.referenceImages')}
                <input type="number" min={1} max={20} value={referenceCount} onChange={(e) => setReferenceCount(e.target.value)} placeholder={t('projects.referenceImagesPlaceholder')} style={{ ...btnStyle, width: '90px', marginLeft: '6px' }} />
              </label>
              <label style={{ fontSize: '13px', color: '#374151' }}>
                {t('projects.expectedImages')}
                <input type="number" min={1} max={20} value={expected} onChange={(e) => setExpected(e.target.value)} placeholder={t('projects.expectedImagesPlaceholder')} style={{ ...btnStyle, width: '90px', marginLeft: '6px' }} />
              </label>
            </div>
            <div style={{ fontSize: '12px', color: '#9ca3af' }}>
              {t('projects.referenceImagesNote')}
            </div>
            <div style={{ display: 'flex', justifyContent: 'flex-end', alignItems: 'center', gap: '10px' }}>
              {paramsHint.hint && <span style={{ fontSize: '12px', color: '#166534' }}>{paramsHint.hint}</span>}
              <button onClick={saveParams} style={primaryStyle}>{t('btn.save')}</button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
