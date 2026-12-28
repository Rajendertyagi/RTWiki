import { SHUTDOWN_TOKEN_HEADER } from '@rtwiki/shared/constants'
import { requestJson, requestRaw } from '../../services/http.js'

export interface ShutdownResult {
  success: boolean
  error?: string
}

export async function fetchShutdownToken(): Promise<string | null> {
  try {
    const data = await requestJson<{ token: string }>('/api/shutdown/token')
    return data.token ?? null
  } catch {
    return null
  }
}

export async function requestShutdown(token: string): Promise<ShutdownResult> {
  try {
    const { response, text } = await requestRaw('/api/shutdown', {
      method: 'POST',
      headers: { [SHUTDOWN_TOKEN_HEADER]: token }
    })
    if (response.ok) {
      return { success: true }
    }
    let error: string | undefined
    try {
      const body = text.trim() ? (JSON.parse(text) as { error?: string }) : null
      error = body?.error
    } catch {
      error = 'Unknown error'
    }
    return { success: false, error: error ?? `Shutdown failed (${response.status})` }
  } catch (err) {
    const message = err instanceof Error ? err.message : 'Shutdown failed'
    return { success: false, error: message }
  }
}
