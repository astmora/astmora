import test from 'node:test'
import assert from 'node:assert/strict'
import {
  buildProjectLabelMap,
  collectProjectTeams,
  normalizeProjectSlug,
  resolveAgentProjectTeam,
} from './src/lib/project-badges.ts'
import { buildAgentDirectoryEntries } from './src/lib/recent-sessions.ts'

test('normalizeProjectSlug strips projects/ prefix and normalizes casing', () => {
  assert.equal(normalizeProjectSlug('projects/mini-shop'), 'mini-shop')
  assert.equal(normalizeProjectSlug('./projects/Ops-Approval/'), 'ops-approval')
  assert.equal(normalizeProjectSlug('astmora'), 'astmora')
})

test('project team badges unify Lead/QA/UI under one Chinese label and tone while skipping global specialists', () => {
  const agents = [
    { id: 'intelligence-hub', name: '傻妞', ownedProjects: [] },
    {
      id: 'proj-mini-shop',
      name: '轻享手机商城 · 项目负责人',
      ownedProjects: ['projects/mini-shop'],
    },
    {
      id: 'proj-mini-shop-qa',
      name: '轻享手机商城 · 专职 QA',
      ownedProjects: ['projects/mini-shop'],
    },
    {
      id: 'proj-mini-shop-ui',
      name: '轻享手机商城 · 项目 UI',
      ownedProjects: ['projects/mini-shop'],
    },
    { id: 'exp-nabe', name: 'Nabe 体验官', ownedProjects: ['nabe'] },
    { id: 'proj-nabe', name: 'Nabe 项目负责人', ownedProjects: ['nabe'] },
    {
      id: 'product-experience-officer',
      name: 'Astmora 产品体验官',
      ownedProjects: ['astmora', 'myo', 'nabe'],
    },
  ]

  const labels = buildProjectLabelMap(agents)
  assert.equal(labels.get('mini-shop'), '轻享手机商城')
  assert.equal(labels.get('nabe'), 'Nabe')

  const lead = resolveAgentProjectTeam(agents[1], labels)
  const qa = resolveAgentProjectTeam(agents[2], labels)
  assert.ok(lead && qa)
  assert.equal(lead.label, '轻享手机商城')
  assert.equal(lead.roleSuffix, '项目负责人')
  assert.equal(qa.roleSuffix, '专职 QA')
  assert.equal(lead.tone.badgeClass, qa.tone.badgeClass)

  // Multi-project global specialist gets no single-project team badge
  assert.equal(resolveAgentProjectTeam(agents[6], labels), null)

  const teams = collectProjectTeams(agents)
  assert.equal(teams[0].slug, 'mini-shop')
  assert.equal(teams[0].count, 3)
  assert.equal(teams[1].slug, 'nabe')
  assert.equal(teams[1].count, 2)
})

test('buildAgentDirectoryEntries supports projectSlug filtering and search by project label', () => {
  const agents = [
    { id: 'intelligence-hub', name: '傻妞', ownedProjects: [] },
    {
      id: 'proj-ops-approval',
      name: '星轨企业审批台 · 项目负责人',
      ownedProjects: ['projects/ops-approval'],
    },
    {
      id: 'proj-ops-approval-qa',
      name: '星轨企业审批台 · 专职 QA',
      ownedProjects: ['projects/ops-approval'],
    },
    { id: 'proj-astmora', name: 'Astmora 项目负责人', ownedProjects: ['astmora'] },
  ]

  const filtered = buildAgentDirectoryEntries(agents, { projectSlug: 'ops-approval' })
  assert.equal(filtered.expertEntries.length, 2)
  assert.equal(filtered.expertEntries[0].projectTeam?.label, '星轨企业审批台')
  assert.equal(filtered.expertEntries[0].compactLabel, '项目负责人')

  const searched = buildAgentDirectoryEntries(agents, { query: 'ops-approval' })
  assert.equal(searched.expertEntries.length, 2)
})
