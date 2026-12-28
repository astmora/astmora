import { lazy, StrictMode, Suspense } from 'react'
import { createRoot } from 'react-dom/client'

import './index.css'

const AdminApp = lazy(() => import('./App').then((m) => ({ default: m.App })))
const WebRemoteApp = lazy(() =>
  import('./remote/WebRemoteApp').then((m) => ({ default: m.WebRemoteApp })),
)

const isRemoteRoute =
  typeof window !== 'undefined' &&
  (window.location.pathname === '/remote' || window.location.pathname.startsWith('/remote/'))

if (typeof document !== 'undefined' && isRemoteRoute) {
  document.title = 'Astmora Web 远程控制'
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Suspense
      fallback={
        <div className="flex min-h-screen items-center justify-center bg-[#090c10] text-xs text-slate-400">
          正在加载…
        </div>
      }
    >
      {isRemoteRoute ? <WebRemoteApp /> : <AdminApp />}
    </Suspense>
  </StrictMode>,
)
