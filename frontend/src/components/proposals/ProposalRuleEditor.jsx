import { Button, Input, Select } from '../ui/Controls.jsx'
import {
  conditionPatch,
  conditionText,
  ruleResultMode,
  setRuleResultMode,
} from '../../lib/proposals.mjs'

const RULE_OPERATORS = [
  ['eq', 'equals'],
  ['neq', 'does not equal'],
  ['in', 'is one of'],
  ['not_in', 'is not one of'],
  ['starts_with', 'starts with'],
  ['ends_with', 'ends with'],
  ['contains', 'contains'],
  ['like', 'matches SQL pattern'],
  ['regex', 'matches regular expression'],
  ['is_null', 'is missing'],
  ['is_not_null', 'is present'],
]

export function ProposalRule({
  rule,
  index,
  dimension,
  fields,
  editable,
  onChange,
  onRemove,
  onMove,
  last,
}) {
  const mode = ruleResultMode(rule)
  const listId = `fields-${dimension}-${index}`
  function patchCondition(at, patch) {
    onChange({
      ...rule,
      conditions: rule.conditions.map((c, i) =>
        i === at ? { ...c, ...patch } : c,
      ),
    })
  }
  return (
    <div className="min-w-0 space-y-3 rounded-xl border border-zinc-200 p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h4 className="text-sm font-medium">Rule {index + 1}</h4>
        {editable ? (
          <div className="flex flex-wrap gap-1">
            <Button
              plain
              aria-label={`Move rule ${index + 1} up`}
              disabled={!index}
              onClick={() => onMove(-1)}
            >
              ↑
            </Button>
            <Button
              plain
              aria-label={`Move rule ${index + 1} down`}
              disabled={last}
              onClick={() => onMove(1)}
            >
              ↓
            </Button>
            <Button plain onClick={onRemove}>
              Remove rule
            </Button>
          </div>
        ) : null}
      </div>
      <datalist id={listId}>
        {fields.map((field) => (
          <option key={field} value={field} />
        ))}
      </datalist>
      {!rule.conditions.length ? (
        <p className="text-xs text-amber-800">
          Matches all remaining records. Later rules will not receive these
          records.
        </p>
      ) : null}
      {rule.conditions.map((condition, at) => {
        const valueless = ['is_null', 'is_not_null'].includes(condition.op)
        const isList = ['in', 'not_in'].includes(condition.op)
        return (
          <div key={at} className="space-y-2 rounded-lg bg-zinc-50 p-3">
            <p className="text-xs text-zinc-500">
              {at ? 'AND condition' : 'Match when'}
            </p>
            <label className="block text-sm">
              Field
              <Input
                aria-label={`Rule ${index + 1} condition ${at + 1} field`}
                list={listId}
                value={condition.column}
                disabled={!editable}
                onChange={(e) => patchCondition(at, { column: e.target.value })}
              />
            </label>
            <label className="block text-sm">
              Comparison
              <Select
                aria-label={`Rule ${index + 1} condition ${at + 1} comparison`}
                value={condition.op}
                disabled={!editable}
                onChange={(e) => {
                  const op = e.target.value
                  patchCondition(at, {
                    op,
                    value: ['is_null', 'is_not_null'].includes(op)
                      ? null
                      : ['in', 'not_in'].includes(op)
                        ? Array.isArray(condition.value)
                          ? condition.value
                          : condition.value
                            ? [condition.value]
                            : []
                        : Array.isArray(condition.value)
                          ? (condition.value[0] ?? '')
                          : (condition.value ?? ''),
                  })
                }}
              >
                {RULE_OPERATORS.map(([value, label]) => (
                  <option value={value} key={value}>
                    {label}
                  </option>
                ))}
              </Select>
            </label>
            {!valueless ? (
              <label className="block text-sm">
                {isList ? 'Values (JSON array)' : 'Match value'}
                <Input
                  aria-label={`Rule ${index + 1} condition ${at + 1} value`}
                  value={conditionText(condition)}
                  disabled={!editable}
                  onChange={(e) => {
                    try {
                      patchCondition(
                        at,
                        conditionPatch(condition, e.target.value),
                      )
                    } catch {
                      patchCondition(at, { value: e.target.value })
                    }
                  }}
                />
                {isList ? (
                  <span className="mt-1 block text-xs text-zinc-500">
                    For example [&quot;Platform&quot;,&quot;Data&quot;]. Values containing commas
                    stay intact.
                  </span>
                ) : null}
              </label>
            ) : null}
            {editable ? (
              <Button
                plain
                onClick={() =>
                  onChange({
                    ...rule,
                    conditions: rule.conditions.filter((_, i) => i !== at),
                  })
                }
              >
                Remove condition
              </Button>
            ) : null}
          </div>
        )
      })}
      {editable ? (
        <Button
          plain
          onClick={() =>
            onChange({
              ...rule,
              conditions: [
                ...rule.conditions,
                { column: fields[0] || 'provider_name', op: 'eq', value: '' },
              ],
            })
          }
        >
          Add AND condition
        </Button>
      ) : null}
      <label className="block text-sm">
        Assign value
        <Select
          aria-label={`Rule ${index + 1} result mode`}
          value={mode}
          disabled={!editable}
          onChange={(e) =>
            onChange(
              setRuleResultMode(
                rule,
                e.target.value,
                rule.conditions[0]?.column || fields[0] || '',
              ),
            )
          }
        >
          <option value="fixed">Fixed bucket name</option>
          <option value="source">Value from a field or tag</option>
          <option value="extract">Extract text from a field or tag</option>
        </Select>
      </label>
      {mode === 'fixed' ? (
        <label className="block text-sm">
          Bucket name
          <Input
            aria-label={`Rule ${index + 1} bucket name`}
            value={rule.value || ''}
            disabled={!editable}
            onChange={(e) => onChange({ ...rule, value: e.target.value })}
          />
        </label>
      ) : (
        <label className="block text-sm">
          Source field or tag
          <Input
            aria-label={`Rule ${index + 1} source`}
            list={listId}
            value={mode === 'source' ? rule.value_from : rule.extract.column}
            disabled={!editable}
            onChange={(e) =>
              onChange(
                mode === 'source'
                  ? { ...rule, value_from: e.target.value }
                  : {
                      ...rule,
                      extract: { ...rule.extract, column: e.target.value },
                    },
              )
            }
          />
        </label>
      )}
      {mode === 'extract' ? (
        <>
          <label className="block text-sm">
            Regular expression
            <Input
              aria-label={`Rule ${index + 1} extraction pattern`}
              value={rule.extract.pattern}
              disabled={!editable}
              onChange={(e) =>
                onChange({
                  ...rule,
                  extract: { ...rule.extract, pattern: e.target.value },
                })
              }
            />
          </label>
          <label className="block text-sm">
            Capture group
            <Input
              type="number"
              min="1"
              step="1"
              value={rule.extract.group ?? 1}
              disabled={!editable}
              onChange={(e) =>
                onChange({
                  ...rule,
                  extract: { ...rule.extract, group: Number(e.target.value) },
                })
              }
            />
          </label>
          <p className="text-xs text-zinc-500">
            A matching rule without a captured value returns null. Add a regex
            condition to use the fallback when the pattern does not match.
          </p>
        </>
      ) : null}
    </div>
  )
}
