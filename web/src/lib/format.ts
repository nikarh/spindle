// Numbers, sizes and times as people read them.

const UNITS = ['B', 'kB', 'MB', 'GB', 'TB', 'PB']

/** Decimal units, as disks are sold: 16 TB. */
export function bytes(n: number): string {
  let value = n
  let unit = 0
  while (value >= 1000 && unit < UNITS.length - 1) {
    value /= 1000
    unit += 1
  }
  const digits = value >= 100 || unit === 0 ? 0 : 1
  return `${value.toFixed(digits)} ${UNITS[unit] ?? ''}`
}

const grouping = new Intl.NumberFormat(undefined, { maximumFractionDigits: 0 })

export function count(n: number): string {
  return grouping.format(n)
}

/** Power-on hours as years and days. */
export function hours(h: number): string {
  if (h < 48) return `${String(h)} h`
  const days = Math.floor(h / 24)
  if (days < 365) return `${String(days)} d`
  const years = days / 365.25
  return `${years.toFixed(1)} y`
}

const dateFormat = new Intl.DateTimeFormat(undefined, {
  year: 'numeric',
  month: 'short',
  day: 'numeric',
})
const dateTimeFormat = new Intl.DateTimeFormat(undefined, {
  year: 'numeric',
  month: 'short',
  day: 'numeric',
  hour: '2-digit',
  minute: '2-digit',
  hourCycle: 'h23',
})
const timeFormat = new Intl.DateTimeFormat(undefined, {
  hour: '2-digit',
  minute: '2-digit',
  hourCycle: 'h23',
})

/** A time of day, always on the 24-hour clock: 09:05, 17:30. */
export function clock(ms: number): string {
  return timeFormat.format(ms)
}

export function date(seconds: number): string {
  return dateFormat.format(seconds * 1000)
}

export function dateTime(seconds: number): string {
  return dateTimeFormat.format(seconds * 1000)
}

/** A time near now: its time of day today, its date otherwise. */
export function when(seconds: number, nowMs: number): string {
  const d = new Date(seconds * 1000)
  const now = new Date(nowMs)
  return d.toDateString() === now.toDateString() ? timeFormat.format(d) : dateTimeFormat.format(d)
}

/** "3 min ago", "in 2 h", "5 days ago". */
export function relative(seconds: number, nowMs: number): string {
  const diff = seconds - nowMs / 1000
  const abs = Math.abs(diff)
  let text: string
  if (abs < 60) return diff < 0 ? 'just now' : 'now'
  if (abs < 3600) text = `${String(Math.round(abs / 60))} min`
  else if (abs < 86400 * 2) text = `${String(Math.round(abs / 3600))} h`
  else if (abs < 86400 * 60) text = `${String(Math.round(abs / 86400))} days`
  else if (abs < 86400 * 730) text = `${String(Math.round(abs / (86400 * 30.44)))} months`
  else text = `${(abs / (86400 * 365.25)).toFixed(1)} years`
  return diff < 0 ? `${text} ago` : `in ${text}`
}

/** A span of seconds: "every 7 days". */
export function span(seconds: number): string {
  if (seconds % 86400 === 0) {
    const days = seconds / 86400
    if (days % 7 === 0) return days === 7 ? 'week' : `${String(days / 7)} weeks`
    return days === 1 ? 'day' : `${String(days)} days`
  }
  if (seconds % 3600 === 0) return seconds === 3600 ? 'hour' : `${String(seconds / 3600)} hours`
  return `${String(Math.round(seconds / 60))} min`
}

/** How far a scrub, test or pass got, the same everywhere: rounded down to one decimal (never 100% before it is), without
 * a trailing ".0": "0.3%", "16.4%", "10%". */
export function progress(value: number): string {
  const tenths = Math.floor(Math.min(100, Math.max(0, value)) * 10) / 10
  return `${Number.isInteger(tenths) ? String(tenths) : tenths.toFixed(1)}%`
}

export function percent(fraction: number): string {
  return `${(fraction * 100).toFixed(fraction < 0.1 ? 1 : 0)}%`
}

/** "1-6" as "01:00–06:00". */
export function hoursWindow(window: string): string {
  const [start = '0', end = '24'] = window.split('-')
  if ((start === '0' && end === '24') || start === end) return 'any time'
  const pad = (h: string) => `${h.padStart(2, '0')}:00`
  return `${pad(start)}–${pad(end)}`
}
