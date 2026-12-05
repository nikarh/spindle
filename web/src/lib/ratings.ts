// The disk's ratings of its attributes (SMART's normalized values), told apart from what the attributes count: a
// rating is a score with no unit, not a number of anything.

import type { Attribute, Rating } from '../api/generated/api'
import { count } from '../lib/format'

/** Every rating an entry has: its own, then those of the attributes folded into it. */
export function ratingsOf(a: Attribute): Rating[] {
  const own: Rating[] =
    a.value === null
      ? []
      : [
          {
            key: a.key,
            name: a.name,
            value: a.value,
            worst: a.worst,
            thresh: a.thresh,
            whenFailed: a.whenFailed,
          },
        ]
  return [...own, ...a.also]
}

/** Where a rating fails: at or below its threshold; a threshold of 0 never fails. */
export function failsAt(thresh: number | null): string {
  if (thresh === null) return '—'
  return thresh === 0 ? 'never' : `at ${String(thresh)}`
}

/** How a rating stands against its threshold. */
export function ratingTone(r: Rating): 'failing' | 'notice' | undefined {
  if (r.thresh === null || r.thresh === 0 || r.value === null) return undefined
  if (r.value <= r.thresh) return 'failing'
  if (r.worst !== null && r.worst <= r.thresh) return 'notice'
  return undefined
}

/** How a temperature's rating relates to the °C, if it does: some disks rate it as the °C itself (worst: the
 * hottest), others as 100 minus the °C. */
function scale(r: Rating, celsius: number | null): ((v: number) => number) | null {
  if (celsius === null || r.value === null) return null
  if (Math.abs(r.value - celsius) <= 1) return (v) => v
  if (Math.abs(r.value + celsius - 100) <= 1) return (v) => 100 - v
  return null
}

/** A rating in a line: "100 now · 97 at worst · never fails"; for a temperature rated in °C terms, with the °C.
 * `celsius`: the temperature now, when the rating is a temperature's. */
export function ratingLine(r: Rating, celsius: number | null = null): string {
  const c = scale(r, celsius)
  const at = (v: number) => (c === null ? String(v) : `${String(v)} (${String(c(v))} °C)`)
  if (c !== null && r.value === celsius) {
    // The rating is the °C itself: its worst is the hottest the disk has been.
    return r.worst === null ? 'the °C itself' : `the °C itself · hottest ${String(r.worst)} °C`
  }
  const parts = [`${r.value === null ? '—' : at(r.value)} now`]
  if (r.worst !== null) parts.push(`${at(r.worst)} at worst`)
  if (r.thresh !== null) parts.push(r.thresh === 0 ? 'never fails' : `fails at ${at(r.thresh)}`)
  return parts.join(' · ')
}

/** Why power-on hours differ from what the disk shows: its 16-bit counter wrapped. */
export function wrapped(a: Attribute): string | null {
  if (a.key !== 'ata.9' || a.current === null || a.rawString === null) return null
  const shown = Number(a.rawString)
  if (!Number.isInteger(shown) || shown >= a.current) return null
  return `The disk counts on 16 bits and started again from zero after 65,536 h: it shows ${count(shown)} h`
}
