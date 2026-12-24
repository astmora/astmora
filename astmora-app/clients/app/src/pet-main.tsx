import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'

import './index.css'
import { PetWindowScreen } from '@/screens/pet-window'

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <PetWindowScreen />
  </StrictMode>,
)
