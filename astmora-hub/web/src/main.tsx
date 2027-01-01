import { lazy, StrictMode, Suspense, useEffect } from 'react'
import { createRoot } from 'react-dom/client'

import './index.css'
import { useSpaLocation } from './lib/theme'

const HubPortal = lazy(() =>
  import('./components/HubPortal').then((m) => ({ default: m.HubPortal })),
)
const AdminApp = lazy(() => import('./App').then((m) => ({ default: m.App })))
const WebRemoteApp = lazy(() =>
  import('./remote/WebRemoteApp').then((m) => ({ default: m.WebRemoteApp })),
)

function RootRouter() {
  const { pathname } = useSpaLocation()

  const mode =
    pathname === '/remote' || pathname.startsWith('/remote/')
      ? 'remote'
      : pathname === '/admin' || pathname.startsWith('/admin/')
        ? 'admin'
        : 'portal'

  useEffect(() => {
    if (mode === 'remote') {
      document.title = 'Astmora Web 远程控制'
    } else if (mode === 'admin') {
      document.title = 'Astmora Hub 管理控制台'
    } else {
      document.title = 'Astmora Hub · 控制面与远程协同中枢'
    }
  }, [mode])

  return (
    <Suspense
      fallback={
        <div className="flex min-h-screen items-center justify-center bg-bg text-xs text-fg-muted">
          正在加载…
        </div>
      }
    >
      {mode === 'remote' ? (
        <WebRemoteApp />
      ) : mode === 'admin' ? (
        <AdminApp />
      ) : (
        <HubPortal />
      )}
    </Suspense>
  )
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <RootRouter />
  </StrictMode>,
)
