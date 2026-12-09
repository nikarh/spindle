import { useElementSize } from '@mantine/hooks'
import { useState, type PointerEvent } from 'react'

import type { Series } from '../api/generated/api'
import { count, date, dateTime } from '../lib/format'
import classes from './StepChart.module.css'

const HEIGHT = 200
/** Room around the plot: above for the first label, below for the dates, on the right for a dot at the very end. On
 * the left, the y axis' labels take what the widest of them needs (see `labelWidth`). */
const PAD = { top: 14, right: 6, bottom: 26 }
/** Between a y label and the plot. */
const LABEL_GAP = 8

/** About how wide a label is (11px, tabular figures), without measuring it. */
function labelWidth(text: string): number {
  return Math.ceil(text.length * 6.4)
}

/** Round numbers for an axis from `min` to `max`: about `n` of them. */
function ticks(min: number, max: number, n: number, integers = false): number[] {
  const span = max - min
  if (span <= 0) return [min]
  const raw = integers ? Math.max(1, span / n) : span / n
  const magnitude = 10 ** Math.floor(Math.log10(raw))
  const step = [1, 2, 2.5, 5, 10].map((m) => m * magnitude).find((s) => s >= raw) ?? raw
  const out: number[] = []
  for (let v = Math.ceil(min / step) * step; v <= max + step * 1e-9; v += step) out.push(v)
  return out
}

function short(n: number): string {
  const abs = Math.abs(n)
  if (abs >= 1e12) return `${(n / 1e12).toFixed(1)}T`
  if (abs >= 1e9) return `${(n / 1e9).toFixed(1)}G`
  if (abs >= 1e6) return `${(n / 1e6).toFixed(1)}M`
  if (abs >= 1e4) return `${(n / 1e3).toFixed(0)}k`
  return Number.isInteger(n) ? String(n) : n.toFixed(1)
}

interface Point {
  ts: number
  value: number
  imported: boolean
}

interface Props {
  series: Series
  /** Chart the normalized value instead of the raw number. */
  normalized?: boolean
  unit?: string | null
  /** Only from this time (seconds) on. */
  from?: number | null
  /** The value at the baseline, drawn as a reference line. */
  baseline?: number | null
}

/** A value's history as steps: a value holds until the next change, the last one until the latest reading. */
export function StepChart({
  series,
  normalized = false,
  unit = null,
  from = null,
  baseline = null,
}: Props) {
  const { ref, width } = useElementSize()
  const [hover, setHover] = useState<number | null>(null)
  const imported = new Set(series.imported)
  let points: Point[] = series.points.flatMap(([ts, number, value]) => {
    const v = normalized ? value : number
    return v === null ? [] : [{ ts, value: v, imported: imported.has(ts) }]
  })
  if (from !== null && points.length > 0) {
    const before = points.findLast((p) => p.ts <= from)
    points = [...(before ? [{ ...before, ts: from }] : []), ...points.filter((p) => p.ts > from)]
  }
  const last = points.at(-1)
  if (last === undefined) return <div className={classes.empty}>No values to chart.</div>
  const first = points[0] ?? last
  const end = Math.max(series.until ?? last.ts, last.ts)
  const start = first.ts === end ? end - 86400 : first.ts

  const values = points.map((p) => p.value)
  if (baseline !== null) values.push(baseline)
  let min = Math.min(...values)
  let max = Math.max(...values)
  if (min === max) {
    min -= Math.max(1, Math.abs(min) * 0.1)
    max += Math.max(1, Math.abs(max) * 0.1)
  } else {
    const pad = (max - min) * 0.12
    max += pad
    min = min >= 0 && min - pad < 0 ? 0 : min - pad
  }
  const yTicks = ticks(
    min,
    max,
    4,
    values.every((v) => Number.isInteger(v)),
  )
  const left = Math.max(...yTicks.map((t) => labelWidth(short(t)))) + LABEL_GAP
  const w = Math.max(width, 200)
  const innerW = w - left - PAD.right
  const innerH = HEIGHT - PAD.top - PAD.bottom
  const x = (ts: number) => left + ((ts - start) / (end - start)) * innerW
  const y = (v: number) => PAD.top + (1 - (v - min) / (max - min)) * innerH

  // Steps: along at the old value, then up or down at the change.
  const path = (pts: Point[], until: number) => {
    let d = ''
    pts.forEach((p, i) => {
      d += `${i === 0 ? 'M' : 'H'}${String(x(p.ts))}${i === 0 ? ',' : 'V'}${String(y(p.value))}`
    })
    return `${d}H${String(x(until))}`
  }
  const firstLive = points.findIndex((p) => !p.imported)
  const importedPart = firstLive === -1 ? points : points.slice(0, firstLive + 1)
  const livePart = firstLive === -1 ? [] : points.slice(firstLive)
  const importedEnd = firstLive === -1 ? end : (points[firstLive]?.ts ?? end)

  const longSpan = end - start > 86400 * 200
  const dateLabel = (t: number) =>
    new Date(t * 1000).toLocaleDateString(
      undefined,
      longSpan ? { month: 'short', year: 'numeric' } : { month: 'short', day: 'numeric' },
    )
  // Only dates whose label fits across the chart, centred under their time.
  const xTicks = ticks(start, end, Math.max(2, Math.floor(innerW / 110))).filter((t) => {
    const half = labelWidth(dateLabel(t)) / 2
    return t >= start && t <= end && x(t) - half >= 0 && x(t) + half <= w
  })
  // An acknowledgement's label goes right of its line, or left of it where it wouldn't fit before the edge.
  const ACK = 'acknowledged'
  const ackLeft = (a: number) => x(a) + 4 + labelWidth(ACK) > w

  const onMove = (e: PointerEvent<SVGSVGElement>) => {
    const rect = e.currentTarget.getBoundingClientRect()
    const ts = start + ((e.clientX - rect.left - left) / innerW) * (end - start)
    setHover(Math.min(end, Math.max(start, ts)))
  }
  // The value that held at the hovered time, and since when.
  const held = hover === null ? undefined : points.findLast((p) => p.ts <= hover)
  const tooltipLeft = hover === null ? 0 : x(hover)

  return (
    <div ref={ref} className={classes.chart}>
      <svg
        width={w}
        height={HEIGHT}
        role="img"
        aria-label={`History: from ${count(first.value)} to ${count(last.value)}`}
        onPointerMove={onMove}
        onPointerLeave={() => {
          setHover(null)
        }}
      >
        {importedPart.length > 0 && firstLive !== 0 && (
          <g>
            <rect
              x={x(start)}
              y={PAD.top}
              width={Math.max(0, x(importedEnd) - x(start))}
              height={innerH}
              className={classes.importedBand}
            />
            <text x={x(start) + 6} y={PAD.top + 12} className={classes.bandLabel}>
              from Scrutiny
            </text>
          </g>
        )}
        {yTicks.map((t) => (
          <g key={t}>
            <line x1={left} x2={w - PAD.right} y1={y(t)} y2={y(t)} className={classes.grid} />
            <text x={left - LABEL_GAP} y={y(t)} className={classes.yLabel}>
              {short(t)}
            </text>
          </g>
        ))}
        {xTicks.map((t) => (
          <text key={t} x={x(t)} y={HEIGHT - 8} className={classes.xLabel}>
            {dateLabel(t)}
          </text>
        ))}
        {baseline !== null && (
          <line
            x1={left}
            x2={w - PAD.right}
            y1={y(baseline)}
            y2={y(baseline)}
            className={classes.baseline}
          />
        )}
        {series.acknowledgements
          .filter((a) => a >= start && a <= end)
          .map((a) => (
            <g key={a}>
              <line
                x1={x(a)}
                x2={x(a)}
                y1={PAD.top}
                y2={PAD.top + innerH}
                className={classes.ack}
              />
              <text
                x={ackLeft(a) ? x(a) - 4 : x(a) + 4}
                y={PAD.top + innerH - 4}
                textAnchor={ackLeft(a) ? 'end' : 'start'}
                className={classes.ackLabel}
              >
                {ACK}
              </text>
            </g>
          ))}
        {firstLive !== 0 && importedPart.length > 0 && (
          <path d={path(importedPart, importedEnd)} className={classes.imported} />
        )}
        {livePart.length > 0 && <path d={path(livePart, end)} className={classes.line} />}
        {points.length <= 60 &&
          points.map((p) => (
            <circle
              key={p.ts}
              cx={x(p.ts)}
              cy={y(p.value)}
              r={3}
              className={p.imported ? classes.dotImported : classes.dot}
            />
          ))}
        {hover !== null && held !== undefined && (
          <g>
            <line
              x1={x(hover)}
              x2={x(hover)}
              y1={PAD.top}
              y2={PAD.top + innerH}
              className={classes.crosshair}
            />
            <circle cx={x(hover)} cy={y(held.value)} r={4.5} className={classes.focus} />
          </g>
        )}
      </svg>
      {hover !== null && held !== undefined && (
        <div
          className={classes.tooltip}
          style={{
            left: Math.min(Math.max(tooltipLeft, 90), w - 90),
          }}
        >
          <div className={classes.tooltipValue}>
            {count(held.value)}
            {unit !== null && ` ${unit}`}
          </div>
          <div className={classes.tooltipMeta}>
            since {held.ts === start && from !== null ? date(held.ts) : dateTime(held.ts)}
            {held.imported && ' · from Scrutiny'}
          </div>
          <div className={classes.tooltipMeta}>at {dateTime(hover)}</div>
        </div>
      )}
    </div>
  )
}
