// Backblaze's figures as people read them: rates, ranges, labels, and the note on an attribute's row or chart.

import type {
  Attribute,
  Backblaze,
  BackblazeBucket,
  BackblazeGroup,
  BackblazeMeasure,
  BackblazeRate,
  DeviceDetail,
} from '../api/generated/api'
import { count } from './format'

const MEASURES: Record<string, string> = {
  reallocated_sectors: 'Reallocated sectors',
  reallocation_events: 'Reallocation events',
  pending_sectors: 'Pending sectors',
  uncorrectable_sectors: 'Uncorrectable sectors',
  reported_uncorrectable: 'Reported uncorrectable',
  end_to_end_errors: 'End-to-end errors',
  read_errors: 'Read errors',
  seek_errors: 'Seek errors',
  spin_retries: 'Spin retries',
  high_fly_writes: 'High-fly writes',
  helium_percent: 'Helium',
  command_timeouts: 'Command timeouts',
  crc_errors: 'CRC errors',
  power_on_hours: 'Power-on hours',
  temperature: 'Temperature',
  load_cycles: 'Load cycles',
  start_stops: 'Start/stops',
  power_cycles: 'Power cycles',
  power_off_retracts: 'Power-off retracts',
  written_tb: 'Written',
  read_tb: 'Read',
  workload_tb_per_year: 'Workload',
}

export const GROUPS: Record<BackblazeGroup, string> = {
  media: 'media (the surface)',
  interface: 'interface (cable, connector, controller)',
  mechanical: 'mechanical (heads, motor)',
  usage: 'usage',
}

export function measureLabel(name: string): string {
  return MEASURES[name] ?? name.replaceAll('_', ' ')
}

/** An annualized failure rate: 1.22%. */
export function afr(fraction: number): string {
  const pct = fraction * 100
  return `${pct.toFixed(pct < 10 ? 2 : 1)}%`
}

export function interval(r: BackblazeRate): string {
  return `${afr(r.low)}–${afr(r.high)}`
}

const compactFormat = new Intl.NumberFormat(undefined, {
  notation: 'compact',
  maximumFractionDigits: 1,
})

export function compact(n: number): string {
  return compactFormat.format(n)
}

export function ratio(r: BackblazeRate | null, of: BackblazeRate | null): string | null {
  if (r === null || of === null || of.afr === 0) return null
  const x = r.afr / of.afr
  return `${x.toFixed(x < 10 ? 1 : 0)}×`
}

/** `10.7 M drive days, 358 failed`. */
export function basis(r: BackblazeRate): string {
  const drives = r.drives === null ? '' : `${count(r.drives)} drives, `
  return `${drives}${compact(r.driveDays)} drive days, ${count(r.failures)} failed`
}

/** A measure's value with its unit: `28 °C`, `3.9 years`. */
export function measureValue(m: BackblazeMeasure, value: number): string {
  if (m.name === 'power_on_hours') return `${(value / 8766).toFixed(1)} years`
  if (m.unit === '%' || m.unit === '°C') return `${count(value)} ${m.unit}`.replace(' %', '%')
  return `${count(value)} ${m.unit}`
}

export function measureRange(m: BackblazeMeasure): string {
  if (m.name === 'power_on_hours') {
    const low = Math.round(m.low / 8766)
    return m.high === null
      ? `${String(low)}+ years`
      : `${String(low)}–${String(Math.round((m.high + 1) / 8766))} years`
  }
  if (m.high === null) return `${count(m.low)}+`
  if (m.low === m.high) return count(m.low)
  return `${count(m.low)}–${count(m.high)}`
}

function plainRange(low: number, high: number): string {
  if (low === high) return count(low)
  return `${compact(low)}–${compact(high)}`
}

/** Hours as years from a year on, as power-on hours read elsewhere: `512–1,023 h`, `3.7–7.5 years`. */
function hoursRange(low: number, high: number): string {
  if (high < 8766) return `${plainRange(low, high)} h`
  const years = (h: number) => (h / 8766).toFixed(1)
  return `${years(low)}–${years(high + 1)} years`
}

/** A bucket of an attribute's values in their decoded units: `28 °C`, `100%`, `3.7–7.5 years`, `8–15 TB`, `4–7`. */
export function bucketRange(b: BackblazeBucket, decoding = 'raw'): string {
  switch (decoding) {
    case 'celsius':
      return b.low === b.high ? `${count(b.low)} °C` : `${count(b.low)}–${count(b.high)} °C`
    case 'percent':
      return b.low === b.high ? `${count(b.low)}%` : `${count(b.low)}–${count(b.high)}%`
    case 'hours':
      return hoursRange(b.low, b.high)
    case 'terabytes':
      return `${plainRange(b.low, b.high)} TB`
    default:
      return plainRange(b.low, b.high)
  }
}

/** What a rate is of: "this model" or "all hard disks/SSDs in Backblaze's data". */
export function poolName(bb: Backblaze): string {
  return bb.pool === 'ssd' ? 'all SSDs in Backblaze’s data' : 'all hard disks in Backblaze’s data'
}

/** The Backblaze figure of an attribute row or chart, if there is one: its measure's range, else its bucket. */
export function attributeNote(
  detail: DeviceDetail,
  a: Attribute,
): { short: string; long: string } | null {
  const bb = detail.backblaze
  if (bb === null) return null
  const of = bb.model === null ? poolName(bb) : 'this model'
  const m = bb.measures.find((x) => x.key === a.key)
  if (m?.rate != null) {
    const who = m.pooled ? poolName(bb) : of
    return {
      short: afr(m.rate.afr),
      long: `Backblaze: of ${who}, those with ${measureLabel(m.name).toLowerCase()} at ${measureRange(m)}${m.name === 'power_on_hours' ? '' : ` ${m.unit}`} failed at ${afr(m.rate.afr)} a year (95%: ${interval(m.rate)}; ${basis(m.rate)})${m.reference === null || !m.zero ? '' : `, against ${afr(m.reference.afr)} at 0`}.`,
    }
  }
  const attribute = bb.attributes.find((x) => x.key === a.key)
  const raw = attribute?.raw
  if (attribute !== undefined && raw?.rate != null) {
    const what = attribute.decoding === 'raw' ? 'a raw value of' : 'a value of'
    return {
      short: afr(raw.rate.afr),
      long: `Backblaze: drives of this model with ${what} ${bucketRange(raw, attribute.decoding)} failed at ${afr(raw.rate.afr)} a year (95%: ${interval(raw.rate)}; ${basis(raw.rate)}).`,
    }
  }
  return null
}
