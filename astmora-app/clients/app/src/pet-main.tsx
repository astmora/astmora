import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'

import './index.css'
import { hydrateDesktopEnvironment } from '@/server-base'
import { PetWindowScreen } from '@/screens/pet-window'

void hydrateDesktopEnvironment().finally(() => {
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <PetWindowScreen />
    </StrictMode>,
  )
})
