import { mock } from 'bun:test'
import * as realTauriCore from '@tauri-apps/api/core'

type InvokeHandler = <T = unknown>(cmd: string, args?: unknown) => Promise<T>

let tauriActive = false
let invokeHandler: InvokeHandler = async <T = unknown>() => undefined as T

mock.module('@tauri-apps/api/core', () => ({
  ...realTauriCore,
  isTauri: () => tauriActive,
  invoke: <T = unknown>(cmd: string, args?: unknown) => invokeHandler<T>(cmd, args)
}))

export function setTauriActive(active: boolean): void {
  tauriActive = active
}

export function setTauriInvoke(handler: InvokeHandler): void {
  invokeHandler = handler
}

export function resetTauriCoreMocks(): void {
  tauriActive = false
  invokeHandler = async <T = unknown>() => undefined as T
}
