import { DeleteRounded } from '@mui/icons-material'
import {
  Box,
  Button,
  ListItem,
  ListItemText,
  MenuItem,
  Select,
  TextField,
  Typography,
} from '@mui/material'
import { useLockFn } from 'ahooks'
import type { Ref } from 'react'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { BaseDialog, DialogRef, Switch, TooltipIcon } from '@/components/base'
import { useVerge } from '@/hooks/use-verge'
import type { ProxyBridgeRule, ProxyBridgeStatus } from '@/services/bindings'
import {
  proxybridgeApply,
  proxybridgeDisable,
  proxybridgeLogs,
  proxybridgeProbe,
} from '@/services/cmds'
import { showNotice } from '@/services/notice-service'
import type { TranslationKey } from '@/types/generated/i18n-keys'

import { useSettingDialog } from '../settings-search-context'

type Protocol = 'TCP' | 'UDP' | 'BOTH'

interface RuleDraft {
  id: string
  processName: string
  targetHosts: string
  targetPorts: string
  protocol: Protocol
}

let nextRuleId = 0
const createRuleId = () => `proxybridge-rule-${++nextRuleId}`

const emptyRule = (): RuleDraft => ({
  id: createRuleId(),
  processName: '',
  targetHosts: '',
  targetPorts: '',
  protocol: 'TCP',
})

const LOG_TAIL_LINES = 200
const ANSI_ESCAPE = new RegExp(`${String.fromCharCode(27)}\\[[0-9;]*m`, 'g')

const tailLines = (log: string) =>
  log.replace(ANSI_ESCAPE, '').split('\n').slice(-LOG_TAIL_LINES).join('\n')

const splitValues = (value: string) =>
  value
    .split(',')
    .map((item) => item.trim())
    .filter(Boolean)

const isPort = (value: string) => {
  const port = Number(value)
  return Number.isInteger(port) && port >= 1 && port <= 65535
}

const isValidPorts = (value: string) => {
  const trimmed = value.trim()
  if (trimmed === '*') return true
  return splitValues(trimmed).every((part) => {
    const bounds = part.split('-')
    return (
      bounds.length <= 2 &&
      bounds.every(isPort) &&
      (bounds.length === 1 || Number(bounds[0]) <= Number(bounds[1]))
    )
  })
}

const toDraft = (rule: ProxyBridgeRule): RuleDraft => ({
  id: createRuleId(),
  processName: rule.processName,
  targetHosts: rule.targetHosts,
  targetPorts: rule.targetPorts,
  protocol: rule.protocol as Protocol,
})

const toRule = (draft: RuleDraft): ProxyBridgeRule => ({
  processName: draft.processName.trim(),
  targetHosts: draft.targetHosts.trim(),
  targetPorts: draft.targetPorts.trim(),
  protocol: draft.protocol,
  action: 'PROXY',
})

const firstValidationKey = (drafts: RuleDraft[], enabled: boolean) => {
  if (enabled && drafts.length === 0)
    return 'settings.modals.proxyBridge.validation.rulesRequired'
  if (drafts.some((rule) => !rule.processName.trim()))
    return 'settings.modals.proxyBridge.validation.processNameRequired'
  if (drafts.some((rule) => !rule.targetHosts.trim()))
    return 'settings.modals.proxyBridge.validation.targetHostsRequired'
  if (drafts.some((rule) => !rule.targetPorts.trim()))
    return 'settings.modals.proxyBridge.validation.targetPortsRequired'
  if (drafts.some((rule) => !isValidPorts(rule.targetPorts)))
    return 'settings.modals.proxyBridge.validation.invalidPort'
  return undefined
}

export function ProxyBridgeViewer({ ref }: { ref?: Ref<DialogRef> }) {
  const { t } = useTranslation()
  const tr = (key: string) => t(key as TranslationKey)
  const { verge, mutateVerge } = useVerge()

  const [open, setOpen] = useState(false)
  const [enabled, setEnabled] = useState(verge?.proxybridge_enabled ?? false)
  const [drafts, setDrafts] = useState<RuleDraft[]>(() =>
    (verge?.proxybridge_rules ?? []).map(toDraft),
  )
  const [status, setStatus] = useState<ProxyBridgeStatus | null>(null)
  const [logs, setLogs] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  const refreshStatus = async () => {
    try {
      setStatus(await proxybridgeProbe())
    } catch (err) {
      setStatus(null)
      showNotice.error('settings.modals.proxyBridge.messages.probeFailed', err)
    }
  }

  const refreshLogs = async () => {
    try {
      setLogs(tailLines(await proxybridgeLogs()))
    } catch (err) {
      setLogs(null)
      showNotice.error('settings.modals.proxyBridge.messages.logFailed', err)
    }
  }

  useSettingDialog(ref, 'proxybridge-viewer', open, () => ({
    open: () => {
      setOpen(true)
      setEnabled(verge?.proxybridge_enabled ?? false)
      setDrafts((verge?.proxybridge_rules ?? []).map(toDraft))
      setLogs(null)
      void refreshStatus()
    },
    close: () => setOpen(false),
  }))

  const updateRule = (index: number, patch: Partial<RuleDraft>) => {
    setDrafts((prev) =>
      prev.map((rule, i) => (i === index ? { ...rule, ...patch } : rule)),
    )
  }

  const statusText = (value: boolean | string | null) => {
    if (value === null || value === '')
      return tr('settings.modals.proxyBridge.status.none')
    if (typeof value === 'boolean')
      return value
        ? tr('settings.modals.proxyBridge.status.yes')
        : tr('settings.modals.proxyBridge.status.no')
    return value
  }

  const onSave = useLockFn(async () => {
    const validationKey = firstValidationKey(drafts, enabled)
    if (validationKey) {
      showNotice.error(validationKey)
      return
    }

    const rules = drafts.map(toRule)
    try {
      setBusy(true)
      // The command is the only writer: it persists the selection and drives the helper in one
      // step, which keeps the Rust-side effect from racing a separate config patch.
      await proxybridgeApply({ enabled, rules })
      mutateVerge()
      showNotice.success('settings.modals.proxyBridge.messages.saved')
      setOpen(false)
    } catch (err) {
      showNotice.error('settings.modals.proxyBridge.messages.saveFailed', err)
    } finally {
      setBusy(false)
    }
  })

  const onDisable = useLockFn(async () => {
    try {
      setBusy(true)
      await proxybridgeDisable()
      mutateVerge()
      setEnabled(false)
      showNotice.success('settings.modals.proxyBridge.messages.disabled')
      void refreshStatus()
    } catch (err) {
      showNotice.error(
        'settings.modals.proxyBridge.messages.disableFailed',
        err,
      )
    } finally {
      setBusy(false)
    }
  })

  return (
    <BaseDialog
      open={open}
      title={tr('settings.modals.proxyBridge.title')}
      contentSx={{ width: { xs: 340, sm: 560 } }}
      okBtn={tr('shared.actions.save')}
      cancelBtn={tr('shared.actions.cancel')}
      loading={busy}
      disableOk={busy}
      onClose={() => setOpen(false)}
      onCancel={() => setOpen(false)}
      onOk={onSave}
    >
      <span data-settings-dialog="proxybridge-viewer" />
      <Box sx={{ display: 'flex', flexDirection: 'column', gap: 1.5 }}>
        <Typography variant="body2" color="text.secondary">
          {tr('settings.modals.proxyBridge.prerequisite')}
        </Typography>

        <Box
          data-setting-target="settings.modals.proxyBridge.status"
          sx={{
            display: 'grid',
            gridTemplateColumns: 'auto 1fr',
            columnGap: 1,
            rowGap: 0.5,
          }}
        >
          <Typography variant="body2" color="text.secondary">
            {tr('settings.modals.proxyBridge.status.title')}
          </Typography>
          <Typography variant="body2" />
          <Typography variant="body2" color="text.secondary">
            {tr('settings.modals.proxyBridge.status.available')}
          </Typography>
          <Typography variant="body2">
            {statusText(status?.available ?? null)}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {tr('settings.modals.proxyBridge.status.running')}
          </Typography>
          <Typography variant="body2">
            {statusText(status?.running ?? null)}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {tr('settings.modals.proxyBridge.status.active')}
          </Typography>
          <Typography variant="body2">
            {statusText(status?.active ?? null)}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {tr('settings.modals.proxyBridge.status.upstream')}
          </Typography>
          <Typography variant="body2">
            {statusText(status?.upstream ?? null)}
          </Typography>
          <Typography variant="body2" color="text.secondary">
            {tr('settings.modals.proxyBridge.status.reason')}
          </Typography>
          <Typography variant="body2" sx={{ wordBreak: 'break-word' }}>
            {statusText(status?.reason ?? null)}
          </Typography>
        </Box>

        <Box data-setting-target="settings.modals.proxyBridge.fields.logs">
          <Box
            sx={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              mb: 0.5,
            }}
          >
            <Typography variant="subtitle2">
              {tr('settings.modals.proxyBridge.fields.logs')}
            </Typography>
            <Button size="small" onClick={refreshLogs} disabled={busy}>
              {tr(
                logs === null
                  ? 'settings.modals.proxyBridge.actions.showLogs'
                  : 'settings.modals.proxyBridge.actions.refreshLogs',
              )}
            </Button>
          </Box>
          {logs !== null && (
            <Box
              component="pre"
              sx={{
                m: 0,
                p: 1,
                maxHeight: 220,
                overflow: 'auto',
                bgcolor: 'action.hover',
                borderRadius: 1,
                fontSize: 12,
                whiteSpace: 'pre-wrap',
                wordBreak: 'break-all',
              }}
            >
              {logs === ''
                ? tr('settings.modals.proxyBridge.messages.noLogs')
                : logs}
            </Box>
          )}
        </Box>

        <ListItem
          data-setting-target="settings.modals.proxyBridge.fields.enable"
          sx={{ px: 0, py: 0 }}
        >
          <ListItemText
            primary={tr('settings.modals.proxyBridge.fields.enable')}
          />
          <Switch
            edge="end"
            checked={enabled}
            onChange={(_, checked) => setEnabled(checked)}
            disabled={busy}
          />
        </ListItem>

        <Box data-setting-target="settings.modals.proxyBridge.fields.rules">
          <Box
            sx={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              mb: 0.5,
            }}
          >
            <Typography variant="subtitle2">
              {tr('settings.modals.proxyBridge.fields.rules')}
            </Typography>
            <Button
              size="small"
              onClick={() => setDrafts((prev) => [...prev, emptyRule()])}
              disabled={busy}
            >
              {tr('settings.modals.proxyBridge.actions.addRule')}
            </Button>
          </Box>

          {drafts.length === 0 && (
            <Typography variant="body2" color="text.secondary">
              {tr('settings.modals.proxyBridge.messages.noRules')}
            </Typography>
          )}

          <Box sx={{ display: 'flex', flexDirection: 'column', gap: 1 }}>
            {drafts.map((rule, index) => (
              <Box
                key={rule.id}
                sx={{
                  border: '1px solid',
                  borderColor: 'divider',
                  borderRadius: 1,
                  p: 1,
                  display: 'flex',
                  flexDirection: 'column',
                  gap: 1,
                }}
              >
                <Box
                  sx={{
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                  }}
                >
                  <Typography variant="body2">
                    {tr('settings.modals.proxyBridge.fields.rule')} {index + 1}
                  </Typography>
                  <TooltipIcon
                    title={tr('settings.modals.proxyBridge.actions.removeRule')}
                    icon={DeleteRounded}
                    disabled={busy}
                    onClick={() =>
                      setDrafts((prev) => prev.filter((_, i) => i !== index))
                    }
                  />
                </Box>

                <TextField
                  size="small"
                  label={tr('settings.modals.proxyBridge.fields.processName')}
                  value={rule.processName}
                  disabled={busy}
                  onChange={(event) =>
                    updateRule(index, { processName: event.target.value })
                  }
                />
                <TextField
                  size="small"
                  label={tr('settings.modals.proxyBridge.fields.targetHosts')}
                  value={rule.targetHosts}
                  disabled={busy}
                  onChange={(event) =>
                    updateRule(index, { targetHosts: event.target.value })
                  }
                />
                <TextField
                  size="small"
                  label={tr('settings.modals.proxyBridge.fields.targetPorts')}
                  value={rule.targetPorts}
                  disabled={busy}
                  onChange={(event) =>
                    updateRule(index, { targetPorts: event.target.value })
                  }
                />
                <Box sx={{ display: 'flex', gap: 1 }}>
                  <Select
                    size="small"
                    value={rule.protocol}
                    disabled={busy}
                    aria-label={tr(
                      'settings.modals.proxyBridge.fields.protocol',
                    )}
                    sx={{ minWidth: 120 }}
                    onChange={(event) =>
                      updateRule(index, {
                        protocol: event.target.value as Protocol,
                      })
                    }
                  >
                    <MenuItem value="TCP">TCP</MenuItem>
                    <MenuItem value="UDP">UDP</MenuItem>
                    <MenuItem value="BOTH">BOTH</MenuItem>
                  </Select>
                  <TextField
                    size="small"
                    disabled
                    label={tr('settings.modals.proxyBridge.fields.action')}
                    value="PROXY"
                    sx={{ flex: 1 }}
                  />
                </Box>
              </Box>
            ))}
          </Box>
        </Box>

        <Button
          variant="outlined"
          color="error"
          onClick={onDisable}
          disabled={busy}
        >
          {tr('settings.modals.proxyBridge.actions.disable')}
        </Button>
      </Box>
    </BaseDialog>
  )
}
