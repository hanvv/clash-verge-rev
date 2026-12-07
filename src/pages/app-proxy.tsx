import {
  Alert,
  Box,
  Button,
  Checkbox,
  Chip,
  List,
  ListItemButton,
  ListItemText,
  Stack,
  Switch,
  TextField,
  Typography,
} from '@mui/material'
import { useCallback, useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { BaseDialog, BaseEmpty, BasePage } from '@/components/base'
import { useVisibility } from '@/hooks/use-visibility'
import type { AppCandidate, AppEntry, AppProxyState } from '@/services/cmds'
import {
  getAppProxyLogs,
  getAppProxyState,
  listLocalApps,
  updateAppProxyApps,
} from '@/services/cmds'
import { mutate } from '@/services/mutate'
import { showNotice } from '@/services/notice-service'

const toEntry = (candidate: AppCandidate): AppEntry => ({
  process: candidate.process,
  label: candidate.label,
  path: candidate.path,
})

const AppProxyPage = () => {
  const { t } = useTranslation()
  const pageVisible = useVisibility()
  const [state, setState] = useState<AppProxyState>()
  const [candidates, setCandidates] = useState<AppCandidate[]>([])
  const [selected, setSelected] = useState<AppEntry[]>([])
  const [search, setSearch] = useState('')
  const [log, setLog] = useState('')
  const [logsOpen, setLogsOpen] = useState(false)

  const load = useCallback(async () => {
    const [nextState, nextCandidates] = await Promise.all([
      getAppProxyState(),
      listLocalApps(),
    ])
    setState(nextState)
    setCandidates(nextCandidates)
    setSelected(nextState.apps)
  }, [])

  // Reload on every return to the page: an app started in the meantime must be pickable.
  useEffect(() => {
    if (!pageVisible) return
    load().catch((error) => showNotice.error(error))
  }, [load, pageVisible])

  const selectedProcesses = useMemo(
    () => new Set(selected.map((entry) => entry.process.toLowerCase())),
    [selected],
  )

  const rows = useMemo(() => {
    const needle = search.trim().toLowerCase()
    const running = candidates.filter(
      (candidate) =>
        !needle ||
        candidate.label.toLowerCase().includes(needle) ||
        candidate.process.toLowerCase().includes(needle),
    )
    // A selected app that is not running right now stays visible, so it can be removed.
    const missing = selected.filter(
      (entry) =>
        !candidates.some(
          (candidate) =>
            candidate.process.toLowerCase() === entry.process.toLowerCase(),
        ),
    )
    return { running, missing }
  }, [candidates, search, selected])

  const showLogs = useCallback(() => {
    getAppProxyLogs()
      .then((log) => {
        const lines = log
          .replace(new RegExp(`${String.fromCharCode(27)}\\[[0-9;]*m`, 'g'), '')
          .split('\n')
          .slice(-200)
          .join('\n')
        setLog(lines || t('app-proxy.logsEmpty'))
        setLogsOpen(true)
      })
      .catch((error) => showNotice.error(error))
  }, [t])

  const apply = useCallback(async (enabled: boolean, apps: AppEntry[]) => {
    const result = await mutate(() => updateAppProxyApps(enabled, apps), {
      id: 'app-proxy',
      onFulfilled: (next) => {
        setState(next)
        setSelected(next.apps)
      },
    })
    return result.ok
  }, [])

  const toggle = (entry: AppEntry) => {
    setSelected((current) =>
      current.some(
        (existing) =>
          existing.process.toLowerCase() === entry.process.toLowerCase(),
      )
        ? current.filter(
            (existing) =>
              existing.process.toLowerCase() !== entry.process.toLowerCase(),
          )
        : [...current, entry],
    )
  }

  if (!state) return <BasePage title={t('app-proxy.page.title')} full />

  const persisted = new Set(
    state.apps.map((entry) => entry.process.toLowerCase()),
  )
  const dirty =
    selected.length !== persisted.size ||
    selected.some((entry) => !persisted.has(entry.process.toLowerCase()))

  return (
    <BasePage
      full
      title={t('app-proxy.page.title')}
      header={
        <Switch
          checked={state.enabled}
          disabled={!state.supported}
          onChange={(event) => {
            const enabled = event.target.checked
            void apply(enabled, selected)
          }}
        />
      }
      contentStyle={{
        height: '100%',
        display: 'flex',
        flexDirection: 'column',
        gap: 1,
        overflow: 'auto',
      }}
    >
      {!state.supported ? (
        <Alert severity="info">{t('app-proxy.status.unsupported')}</Alert>
      ) : null}

      <Typography color="text.secondary" variant="body2">
        {t('app-proxy.page.description')}
      </Typography>

      <Stack direction="row" spacing={1} sx={{ alignItems: 'center' }}>
        <Chip
          size="small"
          color={state.running ? 'success' : 'default'}
          label={
            state.running
              ? t('app-proxy.status.running')
              : t('app-proxy.status.stopped')
          }
        />
        {state.running && state.pid ? (
          <Typography variant="caption" color="text.secondary">
            {t('app-proxy.status.pid', { pid: state.pid })}
          </Typography>
        ) : null}
        {state.supported && (
          <Button size="small" onClick={showLogs}>
            {t('app-proxy.logs')}
          </Button>
        )}
      </Stack>

      <TextField
        size="small"
        value={search}
        placeholder={t('app-proxy.search')}
        onChange={(event) => setSearch(event.target.value)}
      />

      <Box sx={{ flex: 1, minHeight: 0, overflow: 'auto' }}>
        {rows.running.length === 0 && rows.missing.length === 0 ? (
          <BaseEmpty text={t('app-proxy.empty')} />
        ) : (
          <List dense>
            {rows.missing.map((entry) => (
              <ListItemButton
                key={`missing-${entry.process}`}
                onClick={() => toggle(entry)}
              >
                <Checkbox checked disableRipple />
                <ListItemText
                  primary={entry.label || entry.process}
                  secondary={entry.path ?? entry.process}
                />
                <Chip
                  size="small"
                  label={t('app-proxy.unavailable')}
                  variant="outlined"
                />
              </ListItemButton>
            ))}
            {rows.running.map((candidate) => (
              <ListItemButton
                key={candidate.process}
                onClick={() => toggle(toEntry(candidate))}
              >
                <Checkbox
                  checked={selectedProcesses.has(
                    candidate.process.toLowerCase(),
                  )}
                  disableRipple
                />
                <ListItemText
                  primary={candidate.label}
                  secondary={candidate.path}
                />
              </ListItemButton>
            ))}
          </List>
        )}
      </Box>

      <Stack direction="row" spacing={2} sx={{ alignItems: 'center' }}>
        <Typography variant="caption" color="text.secondary">
          {t('app-proxy.restartHint')}
        </Typography>
        <Box sx={{ flex: 1 }} />
        <Button
          variant="contained"
          disabled={!state.supported || !dirty}
          onClick={() => void apply(state.enabled, selected)}
        >
          {t('app-proxy.apply')}
        </Button>
      </Stack>

      <BaseDialog
        open={logsOpen}
        title={t('app-proxy.logs')}
        okBtn={t('shared.actions.close')}
        cancelBtn={false}
        onClose={() => setLogsOpen(false)}
        onOk={() => setLogsOpen(false)}
      >
        <Box
          component="pre"
          sx={{
            m: 0,
            maxHeight: 360,
            overflow: 'auto',
            whiteSpace: 'pre-wrap',
            wordBreak: 'break-all',
          }}
        >
          {log}
        </Box>
      </BaseDialog>
    </BasePage>
  )
}

export default AppProxyPage
