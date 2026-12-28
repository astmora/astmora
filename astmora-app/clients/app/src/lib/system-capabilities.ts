import { useQuery } from '@tanstack/react-query'

import { loadSystemCapabilities, type SystemCapabilitiesSnapshot } from '@/api'

export const SYSTEM_CAPABILITIES_QUERY_KEY = ['system-capabilities'] as const

export function useSystemCapabilities(probe = false) {
  return useQuery<SystemCapabilitiesSnapshot>({
    queryKey: probe ? [...SYSTEM_CAPABILITIES_QUERY_KEY, 'probe'] : SYSTEM_CAPABILITIES_QUERY_KEY,
    queryFn: () => loadSystemCapabilities(probe),
    staleTime: 30_000,
    retry: 1,
  })
}

export function useVoiceCapabilityEnabled(): boolean {
  const { data } = useSystemCapabilities(false)
  return Boolean(data?.capabilities.voice.enabled)
}
