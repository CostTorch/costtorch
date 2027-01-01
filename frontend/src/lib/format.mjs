// Pure formatting helpers — no DOM access, fully unit-testable.
// Cost values are NEVER rendered as raw float; money display rounds to the
// humanized form below but the underlying value stays a string from the API
// (BigDecimal/NUMERIC, never f64 for storage).

import { compareDecimals, parseDecimal, decimalText } from './decimal.mjs';

const BILLION = 1e9;
const MILLION = 1e6;
const THOUSAND = 1e3;

// Decimal formatting uses integer arithmetic, including rounding. Never infer USD.
function decimal(v) {
  try {
    const value = parseDecimal(v);
    return value ? { negative: value.coefficient < 0n, coefficient: value.coefficient < 0n ? -value.coefficient : value.coefficient, scale: value.scale } : null;
  } catch { return null; }
}

function rounded(value, places, shift = 0, grouped = false) {
  const scale = value.scale + shift - places;
  const divisor = 10n ** BigInt(Math.abs(scale));
  const units = scale > 0
    ? (value.coefficient + divisor / 2n) / divisor
    : value.coefficient * divisor;
  const digits = units.toString().padStart(places + 1, '0');
  let whole = digits.slice(0, -places);
  if (grouped) whole = whole.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  return `${value.negative && units !== 0n ? '-' : ''}${whole}.${digits.slice(-places)}`;
}

function currencyPrefix(currency) {
  return currency ? `${currency} ` : '';
}

/// Compact monetary display with an explicit, optional currency code.
export function fmtMoney(v, currency) {
  const value = decimal(v);
  if (!value) return String(v ?? '—');
  const magnitude = value.coefficient === 0n ? 1 : value.coefficient.toString().length - value.scale;
  const [shift, places, suffix] = magnitude > 9 ? [9, 2, 'B']
    : magnitude > 6 ? [6, 2, 'M'] : magnitude > 3 ? [3, 1, 'K'] : [0, 2, ''];
  return currencyPrefix(currency) + rounded(value, places, shift) + suffix;
}

/// Exact two-decimal display shared by desktop tables and mobile cards.
export function formatCost(v, currency) {
  const value = decimal(v);
  if (!value) return String(v ?? '—');
  return currencyPrefix(currency) + rounded(value, 2, 0, true);
}

/// Show the direction of a monetary change with an explicit sign.
export function formatCostChange(value, currency) {
  const formatted = formatCost(value, currency);
  return compareDecimals(value, '0') > 0 ? `+${formatted}` : formatted;
}

/// Currency metadata accompanying a metric (including comparison fields).
export function metricCurrency(row, metric = '') {
  if (!metric.includes('cost') && !metric.includes('price')) return undefined;
  return row?.[metric.startsWith('pricing_currency_') ? 'pricing_currency'
    : metric.startsWith('payment_currency_') ? 'payment_currency' : 'billing_currency'];
}

/// Format an integer with thousands separators.
export function fmtNum(v) {
  try {
    const value = decimalText(v);
    if (value === null) return String(v ?? "—");
    const [whole, fraction] = value.split('.');
    return whole.replace(/\B(?=(\d{3})+(?!\d))/g, ',') + (fraction ? '.' + fraction : '');
  } catch { return String(v ?? "—"); }
}

/// Format a compact axis tick.
export function fmtCompact(n) {
  if (Math.abs(n) >= BILLION) return (n / BILLION).toFixed(1) + "B";
  if (Math.abs(n) >= MILLION) return (n / MILLION).toFixed(1) + "M";
  if (Math.abs(n) >= THOUSAND) return (n / THOUSAND).toFixed(1) + "K";
  return String(n);
}

/// Convert a snake_case column identifier to a title-case header.
export function prettyCol(c) {
  return c.replace(/_/g, " ").replace(/\b\w/g, ch => ch.toUpperCase());
}

/// Format the deployed application version and git revision for UI display.
export function formatBuildRevision(version, gitSha) {
  const rawVersion = String(version ?? "").trim();
  const rawSha = String(gitSha ?? "").trim();
  const fullSha = !rawSha || rawSha.toLowerCase() === "unknown" ? "" : rawSha;
  const versionLabel = rawVersion ? (/^\d/.test(rawVersion) ? `v${rawVersion}` : rawVersion) : "";
  const shortSha = fullSha ? fullSha.slice(0, 8) : "";
  if (!versionLabel && !shortSha) return null;
  const label = [versionLabel, shortSha].filter(Boolean).join(" · ");
  const title = versionLabel && fullSha
    ? `CostTorch ${versionLabel} (${fullSha})`
    : versionLabel
      ? `CostTorch ${versionLabel}`
      : `CostTorch revision ${fullSha}`;
  return { label, versionLabel, shortSha, fullSha, title };
}
