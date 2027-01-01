// Modularized API client barrel — keeps all existing imports from `./api` intact
// while isolating each domain under `./api/*`.
export * from './api/shared'
export * from './api/types'
export * from './api/agents'
export * from './api/llm'
export * from './api/chat'
export * from './api/governance'
export * from './api/events'
export * from './api/capabilities'
export * from './api/credentials_git'
export * from './api/groups'
export * from './api/mesh_agents'
