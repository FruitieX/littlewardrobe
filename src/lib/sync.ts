import type { HouseholdState } from './api/HouseholdState'
import type { Change } from './api/Change'
import type { Operation } from './api/Operation'
import { resetApprovals } from './wardrobe'

const lists = ['garments', 'children', 'locations', 'saleListings'] as const
function equal(a: unknown, b: unknown) {
  return JSON.stringify(a ?? null) === JSON.stringify(b ?? null)
}
function value(value: unknown): Change['after'] {
  return JSON.parse(JSON.stringify(value ?? null))
}

export function diffState(
  before: HouseholdState,
  after: HouseholdState,
): Change[] {
  const changes: Change[] = []
  for (const collection of lists) {
    const previous = before[collection] as unknown as Record<string, unknown>[]
    const next = after[collection] as unknown as Record<string, unknown>[]
    for (const id of new Set(
      [...previous, ...next].map((entry) => String(entry.id)),
    )) {
      const a = previous.find((entry) => entry.id === id),
        b = next.find((entry) => entry.id === id)
      if (equal(a, b)) continue
      if (!a || !b)
        changes.push({
          collection,
          key: id,
          field: null,
          before: value(a),
          after: value(b),
        })
      else
        for (const field of new Set([...Object.keys(a), ...Object.keys(b)])) {
          if (!equal(a[field], b[field]))
            changes.push({
              collection,
              key: id,
              field,
              before: value(a[field]),
              after: value(b[field]),
            })
        }
    }
  }
  return changes
}

export function optimistic(
  state: HouseholdState,
  operation: Operation,
): HouseholdState {
  if (operation.type !== 'patch') return state
  const next = structuredClone(state) as unknown as Record<
    string,
    Record<string, unknown>[]
  >
  for (const change of operation.changes) {
    if (!(lists as readonly string[]).includes(change.collection)) continue
    const list = next[change.collection]
    const index = list.findIndex((entry) => entry.id === change.key)
    if (change.field) {
      if (index >= 0) list[index][change.field] = change.after
    } else if (change.after === null) {
      if (index >= 0) list.splice(index, 1)
    } else if (index >= 0) list[index] = change.after as Record<string, unknown>
    else list.push(change.after as Record<string, unknown>)
  }
  const result = next as unknown as HouseholdState
  for (const g of result.garments)
    result.saleListings = resetApprovals(
      result.saleListings,
      state.garments.find((old) => old.id === g.id),
      g,
    )
  return result
}
