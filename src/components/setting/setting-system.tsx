import { SettingsRounded } from '@mui/icons-material'
import { Box } from '@mui/material'
import { useRef } from 'react'
import { useTranslation } from 'react-i18next'

import {
  DialogRef,
  Switch,
  TooltipIcon,
  switchChangeValue,
} from '@/components/base'
import ProxyControlSwitches from '@/components/shared/proxy-control-switches'
import { useVerge } from '@/hooks/use-verge'
import { proxybridgeApply, proxybridgeDisable } from '@/services/cmds'
import { showNotice } from '@/services/notice-service'
import type { TranslationKey } from '@/types/generated/i18n-keys'
import getSystem from '@/utils/get-system'

import { GuardState } from './mods/guard-state'
import { ProxyBridgeViewer } from './mods/proxybridge-viewer'
import { SettingList, SettingItem } from './mods/setting-comp'

const IS_LINUX = getSystem() === 'linux'

interface Props {
  onError?: (err: Error) => void
}

const SettingSystem = ({ onError }: Props) => {
  const { t } = useTranslation()
  const tr = (key: string) => t(key as TranslationKey)
  const proxyBridgeRef = useRef<DialogRef>(null)

  const { verge, mutateVerge, patchVerge } = useVerge()

  const { enable_auto_launch, enable_silent_start, proxybridge_enabled } =
    verge ?? {}

  const onChangeData = (patch: Partial<IVergeConfig>) => {
    mutateVerge((prev) => ({ ...prev, ...patch }))
  }

  const onProxyBridgeToggle = async (enabled: boolean) => {
    const rules = verge?.proxybridge_rules ?? []
    try {
      if (enabled) {
        await proxybridgeApply({ enabled: true, rules })
      } else {
        await proxybridgeDisable()
      }
      showNotice.success(
        enabled
          ? 'settings.modals.proxyBridge.messages.enabled'
          : 'settings.modals.proxyBridge.messages.disabled',
      )
    } catch (err) {
      showNotice.error('settings.modals.proxyBridge.messages.toggleFailed', err)
      throw err
    }
  }

  return (
    <SettingList title={t('settings.sections.system.title')}>
      {IS_LINUX && <ProxyBridgeViewer ref={proxyBridgeRef} />}
      <Box data-setting-target="settings.sections.system.toggles.tunMode">
        <ProxyControlSwitches
          label={t('settings.sections.system.toggles.tunMode')}
          onError={onError}
        />
      </Box>

      <Box data-setting-target="settings.sections.system.toggles.systemProxy">
        <ProxyControlSwitches
          label={t('settings.sections.system.toggles.systemProxy')}
          onError={onError}
        />
      </Box>

      {IS_LINUX && (
        <Box data-setting-target="settings.sections.system.toggles.proxyBridge">
          <SettingItem
            label={tr('settings.sections.system.toggles.proxyBridge')}
            extra={
              <TooltipIcon
                title={tr('settings.modals.proxyBridge.title')}
                icon={SettingsRounded}
                onClick={() => proxyBridgeRef.current?.open()}
              />
            }
          >
            <GuardState
              value={proxybridge_enabled ?? false}
              valueProps="checked"
              onFormat={switchChangeValue}
              onChange={(e) => onChangeData({ proxybridge_enabled: e })}
              onGuard={onProxyBridgeToggle}
            >
              <Switch edge="end" />
            </GuardState>
          </SettingItem>
        </Box>
      )}

      <SettingItem
        data-setting-target="settings.sections.system.fields.autoLaunch"
        label={t('settings.sections.system.fields.autoLaunch')}
      >
        <GuardState
          value={enable_auto_launch ?? false}
          valueProps="checked"
          onCatch={onError}
          onFormat={switchChangeValue}
          onChange={(e) => {
            onChangeData({ enable_auto_launch: e })
          }}
          onGuard={async (e) => {
            try {
              await patchVerge({ enable_auto_launch: e })
              return Promise.resolve()
            } catch (error) {
              // 如果出错，恢复原始状态
              onChangeData({ enable_auto_launch: !e })
              return Promise.reject(error)
            }
          }}
        >
          <Switch edge="end" />
        </GuardState>
      </SettingItem>

      <SettingItem
        data-setting-target="settings.sections.system.fields.silentStart"
        label={t('settings.sections.system.fields.silentStart')}
        extra={
          <TooltipIcon
            title={t('settings.sections.system.tooltips.silentStart')}
            sx={{ opacity: '0.7' }}
          />
        }
      >
        <GuardState
          value={enable_silent_start ?? false}
          valueProps="checked"
          onCatch={onError}
          onFormat={switchChangeValue}
          onChange={(e) => onChangeData({ enable_silent_start: e })}
          onGuard={(e) => patchVerge({ enable_silent_start: e })}
        >
          <Switch edge="end" />
        </GuardState>
      </SettingItem>
    </SettingList>
  )
}

export default SettingSystem
