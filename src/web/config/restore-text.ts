export const RESTORE_UI_TEXT = {
  backupRestoreOutcomeUnknown:
    'A database restore has an unknown outcome. Restart RTWiki so it can recover its data.',
  backupRestoreFailed:
    'The restore failed. RTWiki kept or reopened your database; if your notes look wrong, close RTWiki and recover a preserved copy from its data folder.',
  backupRestoreNeedsRecovery:
    'Restore needs recovery. RTWiki cannot use the database until it is recovered. Do not start another restore.',
  restoreChecking: 'Checking restore status…',
  restoreBlocked:
    'Restore status is unavailable. RTWiki must not start a restore until status is known.',
  restoreRecoveryRequired: 'Restore recovery required',
  restoreStatusUnavailable:
    'Restore status is unavailable. The last confirmed operation is still shown; restore stays disabled.',
  restoreRelaunchGuidance: 'Relaunch RTWiki or retry a read-only status check.',
  quitRtwiki: 'Quit RTWiki'
} as const
