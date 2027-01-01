import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  canDrilldownFrom,
  drilldownChoices,
  loadDrilldownPreferences,
  nextDrilldownDimension,
  saveDrilldownPreferences,
} from '../../frontend/src/lib/drilldown.mjs'

const builtin = (name) => ({ name, type: 'builtin' })
const dimensions = [
  ...['account', 'sub_account', 'provider', 'service', 'region', 'resource_type', 'resource', 'sku'].map(builtin),
  { name: 'team', type: 'custom' }, { name: 'tag:Environment', type: 'tag' },
  { name: 'allocated_team', type: 'allocation' },
]
const choose = (source, filters = [], preferences = {}) =>
  nextDrilldownDimension(source, drilldownChoices(source, dimensions, filters), preferences)

test('cost groupings progress to the default child and can use a custom or tag dimension', () => {
  assert.equal(choose('provider'), 'service')
  assert.equal(choose('service'), 'region')
  assert.equal(choose('region'), 'resource_type')
  assert.equal(choose('resource_type'), 'resource')
  assert.equal(choose('account'), 'sub_account')
  assert.equal(choose('provider', [], { provider: 'tag:Environment' }), 'tag:Environment')
  assert.equal(choose('provider', [], { provider: 'team' }), 'team')
  assert.equal(choose('team', [], { team: 'allocated_team' }), 'allocated_team')
  assert.equal(choose('tag:Environment'), 'service')
})

test('single-value includes are skipped but multi-value and exclusion filters can still be broken down', () => {
  const filters = [
    { dim: 'provider', op: 'is', values: ['AWS'] },
    { dim: 'region', op: 'is', values: ['west', 'east'] },
    { dim: 'resource_type', op: 'is_not', values: ['disk'] },
  ]
  const choices = drilldownChoices('service', dimensions, filters)
  assert.ok(!choices.some(({ name }) => name === 'provider' || name === 'service'))
  assert.ok(choices.some(({ name }) => name === 'region'))
  assert.ok(choices.some(({ name }) => name === 'resource_type'))
  for (const target of ['provider', 'service', 'deleted_team']) {
    assert.equal(nextDrilldownDimension('service', choices, { service: target }), 'region')
  }
  assert.equal(nextDrilldownDimension('provider', [], {}), '')
})

test('allocation is terminal and dataset-only fields cannot be offered as cost drill targets', () => {
  const unavailable = ['id_invoice_issue_status', 'cc_contract_id', 'billing_period_status'].map(builtin)
  assert.deepEqual(drilldownChoices('provider', [...dimensions, ...unavailable]), dimensions.filter(({ name }) => name !== 'provider'))
  for (const dimension of [...unavailable, dimensions.at(-1), undefined]) {
    assert.equal(canDrilldownFrom(dimension), false)
  }
  assert.deepEqual(drilldownChoices('allocated_team', dimensions), [])
})

test('shared dataset aliases use the same breakdown as their equivalent cost fields', () => {
  const aliases = [
    'bp_invoice_issuer_name', 'cc_billing_account_id', 'cc_billing_currency', 'cc_charge_category', 'cc_provider_name',
    'id_billing_account_id', 'id_billing_currency', 'id_charge_category', 'id_invoice_id', 'id_invoice_issuer_name',
  ].map(builtin)
  const period = builtin('bp_billing_period_start')
  const custom = { name: 'cc_team', type: 'custom' }
  const catalog = [...dimensions, ...aliases, period, custom, builtin('invoice_detail_id')]
  const next = (source) => nextDrilldownDimension(source, drilldownChoices(source, catalog))
  assert.equal(next('cc_provider_name'), 'service')
  assert.equal(next('id_billing_account_id'), 'sub_account')
  assert.equal(next('id_invoice_id'), 'invoice_detail_id')
  assert.equal(next('bp_invoice_issuer_name'), 'account')
  assert.ok(aliases.every(canDrilldownFrom))
  assert.ok(canDrilldownFrom(custom))
  assert.equal(next(period.name), 'provider')
  const choices = drilldownChoices('cc_provider_name', catalog, [
    { dim: 'id_billing_account_id', op: 'is', values: ['acct'] },
  ])
  assert.ok(choices.includes(period))
  assert.ok(!choices.some(({ name }) => ['provider', 'cc_provider_name', 'account', 'cc_billing_account_id', 'id_billing_account_id'].includes(name)))
})

test('structured cost dimensions have defaults and are available as next groupings', () => {
  const fields = ['allocated_method_details', 'allocated_tags', 'contract_applied', 'commitment_program_eligibility'].map(builtin)
  const catalog = [...dimensions, ...fields]
  assert.equal(nextDrilldownDimension('allocated_method_details', drilldownChoices('allocated_method_details', catalog)), 'allocated_tags')
  for (const field of fields) {
    assert.ok(canDrilldownFrom(field))
    assert.ok(drilldownChoices('service', catalog).includes(field))
  }
})

test('per-source preferences survive reload; missing, malformed or inaccessible storage falls back safely', () => {
  const saved = new Map()
  const storage = { getItem: (key) => saved.get(key), setItem: (key, value) => saved.set(key, value) }
  const preferences = { provider: 'team', team: 'service' }
  assert.deepEqual(loadDrilldownPreferences(storage), {})
  saveDrilldownPreferences(preferences, storage)
  assert.deepEqual(loadDrilldownPreferences(storage), preferences)
  for (const bad of ['broken', '[]', 'null', '{"service":23}']) {
    assert.deepEqual(loadDrilldownPreferences({ getItem: () => bad }), {})
  }
  const deny = () => { throw new Error('storage unavailable') }
  assert.deepEqual(loadDrilldownPreferences({ getItem: deny }), {})
  assert.doesNotThrow(() => saveDrilldownPreferences(preferences, { setItem: deny }))
})
