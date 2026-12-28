import { afterEach, beforeEach, describe, expect, jest, mock, test } from 'bun:test'
import * as realAutostart from '@tauri-apps/plugin-autostart'
import * as realNotification from '@tauri-apps/plugin-notification'
import * as realBrowserNotify from '../src/web/services/browser-notify.js'
import { resetTauriCoreMocks, setTauriActive } from './utils/tauri-mocks.js'

let isEnabledImpl: () => Promise<boolean> = async () => true
let enableImpl: () => Promise<void> = async () => {}
let disableImpl: () => Promise<void> = async () => {}
let isPermissionGrantedImpl: () => Promise<boolean> = async () => true
let requestPermissionImpl: () => Promise<'granted' | 'denied' | 'default'> = async () => 'granted'
let sendNotificationImpl: (payload: { title: string; body?: string }) => void = () => {}
let interceptBrowserNotify = false
let browserNotifyCalls = 0
let browserNotifyResult = true

mock.module('@tauri-apps/plugin-autostart', () => ({
  ...realAutostart,
  isEnabled: () => isEnabledImpl(),
  enable: () => enableImpl(),
  disable: () => disableImpl()
}))

mock.module('@tauri-apps/plugin-notification', () => ({
  ...realNotification,
  isPermissionGranted: () => isPermissionGrantedImpl(),
  requestPermission: () => requestPermissionImpl(),
  sendNotification: (payload: { title: string; body?: string }) => sendNotificationImpl(payload)
}))

mock.module('../src/web/services/browser-notify.js', () => ({
  ...realBrowserNotify,
  showBrowserNotification: (title: string, body?: string) => {
    if (!interceptBrowserNotify) {
      return realBrowserNotify.showBrowserNotification(title, body)
    }
    browserNotifyCalls += 1
    return browserNotifyResult
  }
}))

const { getAutostartState, isNativeMode, sendNativeNotification, setAutostartEnabled } =
  await import('../src/web/services/native-bridge.js')
const { resetOsNotifyLatchForTests, showOsNotification } = await import(
  '../src/web/services/os-notify.js'
)

let warnSpy: ReturnType<typeof jest.spyOn>

beforeEach(() => {
  resetTauriCoreMocks()
  isEnabledImpl = async () => true
  enableImpl = async () => {}
  disableImpl = async () => {}
  isPermissionGrantedImpl = async () => true
  requestPermissionImpl = async () => 'granted'
  sendNotificationImpl = () => {}
  interceptBrowserNotify = true
  browserNotifyCalls = 0
  browserNotifyResult = true
  resetOsNotifyLatchForTests()
  warnSpy = jest.spyOn(console, 'warn').mockImplementation(() => {})
})

afterEach(() => {
  interceptBrowserNotify = false
  warnSpy.mockRestore()
  resetTauriCoreMocks()
})

describe('native-bridge', () => {
  test('isNativeMode uses official isTauri() guard', () => {
    expect(isNativeMode()).toBe(false)
    setTauriActive(true)
    expect(isNativeMode()).toBe(true)
  })

  test('autostart returns unsupported outside Tauri', async () => {
    const state = await getAutostartState()
    expect(state.available).toBe(false)
    expect(state.enabled).toBe(false)
    expect(state.reason).toBe('unsupported')

    const writeResult = await setAutostartEnabled(true)
    expect(writeResult.ok).toBe(false)
    if (!writeResult.ok) {
      expect(writeResult.reason).toBe('unsupported')
      expect(writeResult.message.length).toBeGreaterThan(0)
    }
  })

  test('autostart surfaces plugin failures instead of swallowing them', async () => {
    setTauriActive(true)
    isEnabledImpl = async () => {
      throw new Error('registry denied')
    }
    enableImpl = async () => {
      throw new Error('write blocked')
    }

    const state = await getAutostartState()
    expect(state.available).toBe(false)
    expect(state.reason).toBe('failed')
    expect(state.message).toContain('registry denied')

    const writeResult = await setAutostartEnabled(true)
    expect(writeResult.ok).toBe(false)
    if (!writeResult.ok) {
      expect(writeResult.reason).toBe('failed')
      expect(writeResult.message).toContain('write blocked')
    }
  })

  test('autostart succeeds inside Tauri', async () => {
    setTauriActive(true)
    const state = await getAutostartState()
    expect(state).toEqual({ available: true, enabled: true })

    const enableResult = await setAutostartEnabled(true)
    expect(enableResult).toEqual({ ok: true, enabled: true })

    const disableResult = await setAutostartEnabled(false)
    expect(disableResult).toEqual({ ok: true, enabled: false })
  })

  test('sendNativeNotification returns status requested on success', async () => {
    setTauriActive(true)
    const payloads: Array<{ title: string; body?: string }> = []
    sendNotificationImpl = (payload) => {
      payloads.push(payload)
    }

    const result = await sendNativeNotification('Study', 'Time to review')
    expect(result).toEqual({ ok: true, status: 'requested' })
    expect(payloads).toEqual([{ title: 'Study', body: 'Time to review' }])
  })

  test('sendNativeNotification distinguishes unsupported, denied, and failed', async () => {
    const unsupported = await sendNativeNotification('Title')
    expect(unsupported.ok).toBe(false)
    if (!unsupported.ok) expect(unsupported.reason).toBe('unsupported')

    setTauriActive(true)
    isPermissionGrantedImpl = async () => false
    requestPermissionImpl = async () => 'denied'
    const denied = await sendNativeNotification('Title')
    expect(denied.ok).toBe(false)
    if (!denied.ok) expect(denied.reason).toBe('denied')

    isPermissionGrantedImpl = async () => true
    sendNotificationImpl = () => {
      throw new Error('toast service unavailable')
    }
    const failed = await sendNativeNotification('Title')
    expect(failed.ok).toBe(false)
    if (!failed.ok) {
      expect(failed.reason).toBe('failed')
      expect(failed.message).toContain('toast service unavailable')
    }
  })
})

describe('os-notify', () => {
  test('falls back to browser notifications only when native is unsupported', async () => {
    setTauriActive(false)
    const shown = await showOsNotification('Reminder', 'Body')
    expect(shown).toBe(true)
    expect(browserNotifyCalls).toBe(1)
    expect(warnSpy).not.toHaveBeenCalled()
  })

  test('does not fall back on denied/failed and reports once until recovery', async () => {
    setTauriActive(true)
    isPermissionGrantedImpl = async () => false
    requestPermissionImpl = async () => 'denied'

    expect(await showOsNotification('R1')).toBe(false)
    expect(await showOsNotification('R2')).toBe(false)
    expect(browserNotifyCalls).toBe(0)
    expect(warnSpy).toHaveBeenCalledTimes(1)

    // Permission recovers and succeeds -> resets dedupe latch.
    isPermissionGrantedImpl = async () => true
    expect(await showOsNotification('R3')).toBe(true)

    // Subsequent failure is reported once again.
    sendNotificationImpl = () => {
      throw new Error('boom')
    }
    expect(await showOsNotification('R4')).toBe(false)
    expect(await showOsNotification('R5')).toBe(false)
    expect(browserNotifyCalls).toBe(0)
    expect(warnSpy).toHaveBeenCalledTimes(2)
  })
})
