import { DeviceHostsHub } from '@/components/device-hosts-hub'
import { DeviceManager } from '@/components/device-manager'
import { PaneHeader } from '@/components/pane-header'
import { PhoneBar } from '@/components/phone-bar'
import { Separator } from '@/components/ui/separator'
import { SidebarTrigger } from '@/components/ui/sidebar'

export function Devices() {
  return (
    <main className="flex h-full min-h-0 flex-col bg-background">
      <PaneHeader title="设备管理" />
      <PhoneBar
        navigation={<SidebarTrigger />}
        title="设备管理"
        subtitle="主机切换、配对与在线终端"
      />
      <div className="min-h-0 flex-1 overflow-y-auto px-3 py-4 pb-[calc(env(safe-area-inset-bottom)+5rem)] md:px-6 md:py-5 md:pb-[max(1.5rem,env(safe-area-inset-bottom))]">
        <div className="mx-auto w-full max-w-5xl space-y-6">
          <DeviceHostsHub />
          <Separator />
          <section className="space-y-2.5" aria-label="在线终端与手脚客户端">
            <div className="flex flex-col gap-0.5">
              <h2 className="text-sm font-medium text-foreground">当前主机在线终端</h2>
              <p className="text-xs text-muted-foreground">
                已连接到当前接入主机的网页、电脑工作端和手机端。
              </p>
            </div>
            <DeviceManager />
          </section>
        </div>
      </div>
    </main>
  )
}
