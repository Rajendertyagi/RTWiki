import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { writeAiToolsSettings } from '../src/server/settings/index.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'

interface Operation {
  tags?: string[]
  operationId?: string
  summary?: string
}
interface Spec {
  paths?: Record<string, Record<string, Operation | undefined>>
}
interface Tool {
  name: string
  description: string
  method: string
  path: string
}

function makeTempDir(): string {
  const dir = join(tmpdir(), `rtwiki-openapi-${Date.now()}-${randomUUID().slice(0, 8)}`)
  mkdirSync(dir, { recursive: true })
  return dir
}

function makeDeps(tempDir: string, db: ReturnType<typeof initDatabase>): AppDependencies {
  return {
    coordinator: new ShutdownCoordinator({
      stopGracefully: async () => {},
      closeDatabase: async () => {},
      logInfo: () => {},
      logWarn: () => {},
      logError: () => {},
      closeLogger: async () => {}
    }),
    token: randomUUID(),
    getDb: () => db,
    logger: {
      info: () => {},
      warn: () => {},
      error: () => {},
      close: async () => {}
    } as unknown as import('../src/server/logging/index.js').Logger,
    frontendDistDir: '',
    dataDir: tempDir,
    debugEventSink: { append: () => {} },
    host: '127.0.0.1'
  }
}

function taggedOperations(spec: Spec): string[] {
  const result: string[] = []
  for (const [path, operations] of Object.entries(spec.paths ?? {})) {
    for (const [method, operation] of Object.entries(operations ?? {})) {
      if (operation?.tags?.includes('ai-safe')) result.push(`${method.toUpperCase()} ${path}`)
    }
  }
  return result.sort()
}

describe('OpenAPI document and derived AI tool manifest', () => {
  let tempDir: string
  let app: ReturnType<typeof createApp>

  beforeAll(async () => {
    tempDir = makeTempDir()
    const db = initDatabase(tempDir)
    await runMigrations(db)
    writeAiToolsSettings(() => db, {
      enabled: true,
      groups: { pages: true, attachments: true, schedule: true, settings: true, import: true }
    })
    app = createApp(makeDeps(tempDir, db))
    // An untagged route added after construction must never reach the manifest.
    app.get('/api/untagged-probe', (c) => c.json({ ok: true }))
  })

  afterAll(async () => {
    await closeDatabase()
    rmSync(tempDir, { recursive: true, force: true })
  })

  it('serves a byte-identical cached document on two consecutive reads', async () => {
    const first = await app.request('/openapi.json')
    const second = await app.request('/openapi.json')
    expect(first.status).toBe(200)
    expect(second.status).toBe(200)
    expect(await first.text()).toBe(await second.text())
  })

  it('contains parent routes and app.route()-mounted child routes with tags intact', async () => {
    const spec = (await (await app.request('/openapi.json')).json()) as Spec
    const tagged = taggedOperations(spec)
    // Parent routes declared directly on the root app's children.
    expect(tagged).toContain('GET /api/pages')
    expect(tagged).toContain('POST /api/pages')
    expect(tagged).toContain('POST /api/pages/batch')
    expect(tagged).toContain('POST /api/pages/batch-delete')
    // Routes mounted through app.route() on separate Hono instances.
    expect(tagged).toContain('GET /api/attachments/{id}')
    // ADR-057 Phase 1: page-scoped and global attachment discovery.
    expect(tagged).toContain('GET /api/pages/{id}/attachments')
    expect(tagged).toContain('GET /api/attachments')
    // ADR-057 Phase 2: structured document text.
    expect(tagged).toContain('GET /api/attachments/{id}/markdown')
    // ADR-057 Phase 3: diagram source read.
    expect(tagged).toContain('GET /api/pages/{id}/diagrams')
    expect(tagged).toContain('GET /api/pages/{id}/diagrams/{index}')
    // ADR-057 Phase 4: targeted diagram edit.
    expect(tagged).toContain('PATCH /api/pages/{id}/diagrams/{index}')
    expect(tagged).toContain('POST /api/import')
    expect(tagged).toContain('GET /api/schedule/entries')
    expect(tagged).toContain('GET /api/settings/server')
    // Every tagged operation really carries the tag in the document.
    expect(tagged.length).toBeGreaterThan(0)
  })

  it('derives the tool manifest from the tagged operations only', async () => {
    const spec = (await (await app.request('/openapi.json')).json()) as Spec
    const tagged = taggedOperations(spec)
    const toolsRes = await app.request('/api/ai/tools')
    expect(toolsRes.status).toBe(200)
    const body = (await toolsRes.json()) as { tools: Tool[] }
    const derived = body.tools.map((tool) => `${tool.method} ${tool.path}`).sort()
    expect(derived).toEqual(tagged)
    // Names and descriptions come from the spec, not a second hand-written list.
    for (const tool of body.tools) {
      expect(tool.name.length).toBeGreaterThan(0)
      expect(tool.description.length).toBeGreaterThan(0)
    }
  })

  it('advertises a multipart request body on both file-upload tools', async () => {
    interface UploadTool {
      method: string
      path: string
      requestBody?: {
        required?: boolean
        content?: Record<
          string,
          {
            schema?: {
              type?: string
              properties?: Record<string, { type?: string; format?: string }>
              required?: string[]
            }
          }
        >
      } | null
    }
    const body = (await (await app.request('/api/ai/tools')).json()) as { tools: UploadTool[] }
    const uploads = body.tools.filter(
      (tool) =>
        tool.method === 'POST' && (tool.path === '/api/attachments' || tool.path === '/api/import')
    )
    expect(uploads).toHaveLength(2)
    for (const tool of uploads) {
      expect(tool.requestBody).not.toBeNull()
      const media = tool.requestBody?.content?.['multipart/form-data']
      expect(media).toBeDefined()
      expect(media?.schema?.type).toBe('object')
      expect(media?.schema?.properties?.file?.type).toBe('string')
      expect(media?.schema?.properties?.file?.format).toBe('binary')
      expect(media?.schema?.required).toContain('file')
    }
    // The import tool accepts optional text fields in addition to the file;
    // they must be advertised so an AI caller can build a complete request.
    const importTool = uploads.find((tool) => tool.path === '/api/import')
    const props = importTool?.requestBody?.content?.['multipart/form-data']?.schema?.properties
    expect(props?.title?.type).toBe('string')
    expect(props?.parentId?.format).toBe('uuid')
    expect(props?.source?.type).toBe('string')
    // The attachment tool keeps the file-only contract.
    const attachmentTool = uploads.find((tool) => tool.path === '/api/attachments')
    const attachmentProps =
      attachmentTool?.requestBody?.content?.['multipart/form-data']?.schema?.properties
    expect(Object.keys(attachmentProps ?? {})).toEqual(['file'])
  })

  it('exposes the diagram edit tool with its {index} path parameter', async () => {
    interface DiagramTool {
      method: string
      path: string
      parameters?: Array<{
        in?: string
        name?: string
        required?: boolean
        schema?: { type?: string }
      }>
      requestBody?: {
        required?: boolean
        content?: Record<
          string,
          {
            schema?: {
              properties?: Record<string, { minimum?: number; maxLength?: number; enum?: string[] }>
              required?: string[]
            }
          }
        >
      } | null
    }
    const body = (await (await app.request('/api/ai/tools')).json()) as { tools: DiagramTool[] }
    const tool = body.tools.find(
      (candidate) =>
        candidate.method === 'PATCH' && candidate.path === '/api/pages/{id}/diagrams/{index}'
    )
    expect(tool).toBeDefined()
    // deriveAiTools copies operation parameters and requestBody verbatim, so
    // the manifest must carry the full path/body contract, not just the names.
    const idParameter = tool?.parameters?.find(
      (parameter) => parameter.in === 'path' && parameter.name === 'id'
    )
    expect(idParameter).toBeDefined()
    expect(idParameter?.required).toBe(true)
    const indexParameter = tool?.parameters?.find(
      (parameter) => parameter.in === 'path' && parameter.name === 'index'
    )
    expect(indexParameter).toBeDefined()
    expect(indexParameter?.required).toBe(true)
    expect(indexParameter?.schema?.type).toBe('integer')
    expect(tool?.requestBody?.required).toBe(true)
    const schema = tool?.requestBody?.content?.['application/json']?.schema
    expect(Object.keys(schema?.properties ?? {}).sort()).toEqual(['language', 'source', 'version'])
    expect(schema?.required).toContain('version')
    expect(schema?.required).toContain('source')
    expect(schema?.properties?.version?.minimum).toBe(1)
    expect(schema?.properties?.source?.maxLength).toBe(100_000)
    expect(schema?.properties?.language?.enum).toEqual(['mermaid', 'plantuml', 'graphviz'])
    // Responses are not copied into the tool manifest; assert 200 on the spec.
    const spec = (await (await app.request('/openapi.json')).json()) as {
      paths?: Record<string, Record<string, { responses?: Record<string, unknown> } | undefined>>
    }
    expect(
      spec.paths?.['/api/pages/{id}/diagrams/{index}']?.patch?.responses?.['200']
    ).toBeDefined()
  })

  it('never exposes an untagged route', async () => {
    const body = (await (await app.request('/api/ai/tools')).json()) as { tools: Tool[] }
    expect(body.tools.some((tool) => tool.path === '/api/untagged-probe')).toBe(false)
    const spec = (await (await app.request('/openapi.json')).json()) as Spec
    expect(Object.keys(spec.paths ?? {}).some((path) => path.includes('untagged-probe'))).toBe(
      false
    )
  })

  it('excludes every destructive or irreversible operation', async () => {
    const body = (await (await app.request('/api/ai/tools')).json()) as { tools: Tool[] }
    const paths = body.tools.map((tool) => tool.path)
    expect(paths.some((path) => path.includes('/permanent'))).toBe(false)
    expect(paths.some((path) => path.includes('/backup'))).toBe(false)
    expect(paths.some((path) => path.includes('/shutdown'))).toBe(false)
    expect(paths.some((path) => path.includes('/presets/apply'))).toBe(false)
    // Settings writes are PUT; only the GET reads are tagged.
    expect(body.tools.some((tool) => tool.method === 'PUT')).toBe(false)

    // Recovery surfaces are deliberately untagged. Trash listing (pages and
    // attachments), revision history and undo, and attachment restore all
    // expose or mutate soft-deleted state and must never reach the manifest.
    // (POST /api/pages/{id}/restore IS intentionally ai-safe, so the restore
    // check is scoped to attachments only.)
    expect(paths.some((path) => path.includes('/trash'))).toBe(false)
    expect(paths.some((path) => path.includes('/revisions'))).toBe(false)
    expect(paths.some((path) => path.includes('/attachments/') && path.includes('/restore'))).toBe(
      false
    )
    // Inline document rendering is a separate, sandboxed path, not an AI tool.
    expect(paths.some((path) => path.includes('/view'))).toBe(false)
    // Only the GET reads on /api/schedule are tagged; every write (POST/PATCH/
    // DELETE on entries, reminders and presets) stays out of the manifest.
    expect(
      body.tools.some((tool) => tool.path.includes('/api/schedule') && tool.method !== 'GET')
    ).toBe(false)
  })
})
