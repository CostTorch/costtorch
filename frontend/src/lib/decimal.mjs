// Exact financial arithmetic. Number conversion is reserved for plotting coordinates.
const MAX_DIGITS = 150000

export function parseDecimal(value) {
  if (value === null || value === undefined || value === '') return null
  const text = String(value)
  if (text.length > MAX_DIGITS + 10) throw new RangeError('Decimal exceeds supported precision')
  const match = /^([+-]?)(\d+)(?:\.(\d*))?(?:[eE]([+-]?\d+))?$/.exec(text)
  if (!match) throw new TypeError('Invalid exact decimal')
  const scale = (match[3] || '').length - Number(match[4] || 0)
  if (!Number.isSafeInteger(scale) || Math.abs(scale) > MAX_DIGITS) throw new RangeError('Decimal exponent exceeds supported range')
  const coefficient = BigInt(match[2] + (match[3] || '')) * (match[1] === '-' ? -1n : 1n)
  return {coefficient, scale: coefficient === 0n ? 0 : scale}
}

function textOf({coefficient, scale}) {
  const negative = coefficient < 0n
  let digits = (negative ? -coefficient : coefficient).toString()
  if (scale <= 0) return `${negative ? '-' : ''}${digits}${'0'.repeat(-scale)}`
  digits = digits.padStart(scale + 1, '0')
  const fraction = digits.slice(-scale).replace(/0+$/, '')
  return `${negative ? '-' : ''}${digits.slice(0, -scale)}${fraction ? '.' + fraction : ''}`
}

export function decimalText(value) {
  const parsed = parseDecimal(value)
  return parsed ? textOf(parsed) : null
}

export function compareDecimals(left, right) {
  const a = parseDecimal(left), b = parseDecimal(right)
  if (!a || !b) return a ? 1 : b ? -1 : 0
  const signA = a.coefficient < 0n ? -1 : a.coefficient > 0n ? 1 : 0
  const signB = b.coefficient < 0n ? -1 : b.coefficient > 0n ? 1 : 0
  if (signA !== signB) return signA < signB ? -1 : 1
  if (!signA) return 0
  const da = (a.coefficient < 0n ? -a.coefficient : a.coefficient).toString()
  const db = (b.coefficient < 0n ? -b.coefficient : b.coefficient).toString()
  const magnitudeA = da.length - a.scale, magnitudeB = db.length - b.scale
  if (magnitudeA !== magnitudeB) return (magnitudeA < magnitudeB ? -1 : 1) * signA
  const width = Math.max(da.length, db.length)
  const pa = da.padEnd(width, '0'), pb = db.padEnd(width, '0')
  return (pa === pb ? 0 : pa < pb ? -1 : 1) * signA
}

export function addDecimals(left, right) {
  const a = parseDecimal(left), b = parseDecimal(right)
  if (!a || !b) return a ? textOf(a) : b ? textOf(b) : null
  const scale = Math.max(a.scale, b.scale)
  return textOf({coefficient: a.coefficient * 10n ** BigInt(scale - a.scale) + b.coefficient * 10n ** BigInt(scale - b.scale), scale})
}

export function negateDecimal(value) {
  const parsed = parseDecimal(value)
  return parsed ? textOf({...parsed, coefficient: -parsed.coefficient}) : null
}

export function absoluteDecimal(value) {
  const parsed = parseDecimal(value)
  return parsed ? textOf({...parsed, coefficient: parsed.coefficient < 0n ? -parsed.coefficient : parsed.coefficient}) : null
}

export function sumDecimals(values) {
  const list = [...values]
  return list.length ? list.reduce(addDecimals, null) : '0'
}

export function divideDecimals(numerator, denominator, places = 12) {
  const a = parseDecimal(numerator), b = parseDecimal(denominator)
  if (!a || !b || b.coefficient === 0n) return null
  if (!Number.isInteger(places) || places < 0 || places > 100) throw new RangeError('Invalid rounding precision')
  const scale = b.scale - a.scale + places
  const negative = (a.coefficient < 0n) !== (b.coefficient < 0n)
  const n = (a.coefficient < 0n ? -a.coefficient : a.coefficient) * 10n ** BigInt(Math.max(scale, 0))
  const d = (b.coefficient < 0n ? -b.coefficient : b.coefficient) * 10n ** BigInt(Math.max(-scale, 0))
  const rounded = (n + d / 2n) / d
  return textOf({coefficient: negative ? -rounded : rounded, scale: places})
}

export function roundDecimal(value, places = 2) {
  const parsed = parseDecimal(value)
  if (!parsed) return null
  const result = divideDecimals(value, '1', places)
  const [whole, fraction = ''] = result.split('.')
  return whole + (places ? '.' + fraction.padEnd(places, '0') : '')
}

export function percentageDecimal(numerator, denominator, places = 2) {
  const parsed = parseDecimal(numerator)
  return parsed ? divideDecimals(textOf({...parsed, scale: parsed.scale - 2}), denominator, places) : null
}

export function decimalToNumber(value) {
  if (value === null || value === undefined) return null
  const number = Number(value)
  if (Number.isNaN(number)) throw new TypeError('Invalid plotting value')
  return Number.isFinite(number) ? number : number < 0 ? -Number.MAX_VALUE : Number.MAX_VALUE
}
