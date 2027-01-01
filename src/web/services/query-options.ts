import type { Reminder, ScheduleEntry, SchedulePreset } from '@rtwiki/shared/contracts/schedule'
import { queryOptions } from '@tanstack/react-query'
import { fetchPageRevisions, type PageRevision } from '../features/page-history/page-history-api.js'
import { type BackupOverview, fetchBackups } from './backup-management-api.js'
import { requestJson } from './http.js'
import * as pagesApi from './pages-api.js'
import * as scheduleApi from './schedule-api.js'
import {
  type AiToolsSettings,
  type AppearanceSettings,
  type DesktopSettings,
  getAiToolsSettings,
  getAppearanceSettings,
  getDesktopSettings,
  getServerSettings,
  type ServerPortSettings
} from './server-settings-api.js'

export interface PageListQueryParams {
  q?: string
  limit?: number
  offset?: number
  template?: boolean
  snippet?: boolean
}

export type PageLinkKind = 'backlinks' | 'outgoing'

export interface PageLinkEntry {
  id: string
  title: string
  snippet: string | null
}

export interface TrashedAttachment {
  id: string
  originalName: string
  mimeType: string
  kind: string
  byteSize: number
  deletedAt: string | null
}

/**
 * Shared TanStack Query key factory for page trees, filtered lists, full
 * documents, links, revision history, and trash.
 */
export const pageQueryKeys = {
  all: ['pages'] as const,
  tree: () => [...pageQueryKeys.all, 'tree'] as const,
  lists: () => [...pageQueryKeys.all, 'list'] as const,
  list: (params?: PageListQueryParams) => [...pageQueryKeys.lists(), params ?? {}] as const,
  documents: () => [...pageQueryKeys.all, 'document'] as const,
  document: (id: string) => [...pageQueryKeys.documents(), id] as const,
  links: () => [...pageQueryKeys.all, 'links'] as const,
  linkList: (kind: PageLinkKind, pageId: string) =>
    [...pageQueryKeys.links(), kind, pageId] as const,
  revisions: () => [...pageQueryKeys.all, 'revisions'] as const,
  pageHistory: (pageId: string) => [...pageQueryKeys.revisions(), pageId] as const,
  trash: () => [...pageQueryKeys.all, 'trash'] as const
}

export const attachmentQueryKeys = {
  all: ['attachments'] as const,
  trash: () => [...attachmentQueryKeys.all, 'trash'] as const
}

export const scheduleQueryKeys = {
  all: ['schedule'] as const,
  entries: () => [...scheduleQueryKeys.all, 'entries'] as const,
  reminders: () => [...scheduleQueryKeys.all, 'reminders'] as const,
  presets: () => [...scheduleQueryKeys.all, 'presets'] as const
}

export const settingsQueryKeys = {
  all: ['settings'] as const,
  server: () => [...settingsQueryKeys.all, 'server'] as const,
  desktop: () => [...settingsQueryKeys.all, 'desktop'] as const,
  appearance: () => [...settingsQueryKeys.all, 'appearance'] as const,
  aiTools: () => [...settingsQueryKeys.all, 'ai-tools'] as const
}

export const backupQueryKeys = {
  all: ['backups'] as const,
  overview: () => [...backupQueryKeys.all, 'overview'] as const
}

export async function fetchTrashedAttachments(signal?: AbortSignal): Promise<TrashedAttachment[]> {
  const data = await requestJson<{ attachments: TrashedAttachment[] }>('/api/attachments/trash', {
    signal,
    fallbackError: 'Failed to load trashed attachments'
  })
  return data.attachments
}

export const pageQueries = {
  tree: () =>
    queryOptions<pagesApi.PagesResult>({
      queryKey: pageQueryKeys.tree(),
      queryFn: ({ signal }) => pagesApi.listTreePages(signal)
    }),
  list: (params?: PageListQueryParams) =>
    queryOptions<pagesApi.PagesResult>({
      queryKey: pageQueryKeys.list(params),
      queryFn: ({ signal }) => pagesApi.listPages(signal, params)
    }),
  links: (kind: PageLinkKind, pageId: string) =>
    queryOptions<PageLinkEntry[]>({
      queryKey: pageQueryKeys.linkList(kind, pageId),
      queryFn: ({ signal }) =>
        kind === 'backlinks'
          ? pagesApi.getBacklinks(pageId, signal)
          : pagesApi.getOutgoingLinks(pageId, signal)
    }),
  revisions: (pageId: string) =>
    queryOptions<PageRevision[]>({
      queryKey: pageQueryKeys.pageHistory(pageId),
      queryFn: ({ signal }) => fetchPageRevisions(pageId, signal)
    }),
  trash: () =>
    queryOptions<pagesApi.PagesResult>({
      queryKey: pageQueryKeys.trash(),
      queryFn: ({ signal }) => pagesApi.listTrashedPages(signal)
    })
}

export const attachmentQueries = {
  trash: () =>
    queryOptions<TrashedAttachment[]>({
      queryKey: attachmentQueryKeys.trash(),
      queryFn: ({ signal }) => fetchTrashedAttachments(signal)
    })
}

export const scheduleQueries = {
  entries: () =>
    queryOptions<ScheduleEntry[]>({
      queryKey: scheduleQueryKeys.entries(),
      queryFn: ({ signal }) => scheduleApi.listEntries(signal)
    }),
  reminders: () =>
    queryOptions<Reminder[]>({
      queryKey: scheduleQueryKeys.reminders(),
      queryFn: ({ signal }) => scheduleApi.listReminders(signal)
    }),
  presets: () =>
    queryOptions<SchedulePreset[]>({
      queryKey: scheduleQueryKeys.presets(),
      queryFn: ({ signal }) => scheduleApi.listPresets(signal)
    })
}

export const settingsQueries = {
  server: () =>
    queryOptions<ServerPortSettings>({
      queryKey: settingsQueryKeys.server(),
      queryFn: ({ signal }) => getServerSettings(signal)
    }),
  desktop: () =>
    queryOptions<DesktopSettings>({
      queryKey: settingsQueryKeys.desktop(),
      queryFn: ({ signal }) => getDesktopSettings(signal)
    }),
  appearance: () =>
    queryOptions<AppearanceSettings>({
      queryKey: settingsQueryKeys.appearance(),
      queryFn: ({ signal }) => getAppearanceSettings(signal)
    }),
  aiTools: () =>
    queryOptions<AiToolsSettings>({
      queryKey: settingsQueryKeys.aiTools(),
      queryFn: ({ signal }) => getAiToolsSettings(signal)
    })
}

export const backupQueries = {
  overview: () =>
    queryOptions<BackupOverview>({
      queryKey: backupQueryKeys.overview(),
      queryFn: ({ signal }) => fetchBackups(signal)
    })
}
