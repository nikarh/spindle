// The attributes on a phone: what needs a look first, each in a line (name, value, what it means), the numbers
// behind it on a tap; values that say nothing about health folded away. Wider screens keep the table.

import { Button } from '@mantine/core'
import {
  IconAlertTriangle,
  IconChartLine,
  IconChevronDown,
  IconCircleCheck,
  IconInfoCircle,
  IconTrendingUp,
  IconX,
} from '@tabler/icons-react'
import { useState } from 'react'

import type { Attribute, DeviceDetail, Level, Rating } from '../api/generated/api'
import { attributeNote } from '../lib/backblaze'
import { count, hours, relative } from '../lib/format'
import classes from './AttributeList.module.css'
import { ratingLine, ratingsOf, ratingTone, wrapped } from '../lib/ratings'

type Tone = 'failing' | 'warning' | 'notice' | 'backblaze' | 'ok' | 'info'

const ICONS = {
  failing: IconX,
  warning: IconAlertTriangle,
  notice: IconInfoCircle,
  backblaze: IconTrendingUp,
  ok: IconCircleCheck,
  info: IconInfoCircle,
} satisfies Record<Tone, typeof IconX>

const LEVELS: Record<Level, number> = { failing: 0, warning: 1, notice: 2, ok: 3 }

const RANK: Record<Tone, number> = {
  failing: 0,
  warning: 1,
  notice: 2,
  backblaze: 3,
  ok: 4,
  info: 5,
}

/** The value as people read it: hours as years, the unit after the number. */
/**
 * Airflow temperature (ATA 190) normally has 100 minus the temperature as its value, so its threshold is a maximum
 * and its worst the hottest it has been: in °C, they say what a past threshold failure was.
 */
function airflowPast(r: Rating, temperature: number | null): string | null {
  if (r.key !== 'ata.190' || r.value === null || temperature === null) return null
  if (r.thresh === null || r.thresh === 0 || r.worst === null) return null
  if (Math.abs(r.value + temperature - 100) > 1) return null
  return `Was hotter than its limit of ${String(100 - r.thresh)} °C once: ${String(100 - r.worst)} °C`
}

function humanValue(a: Attribute): string {
  if ((a.key === 'ata.9' || a.key === 'power_on_hours') && a.current !== null)
    return `${hours(a.current)} (${count(a.current)} h)`
  // A vendor's raw value that means nothing alone: the normalized one (higher is better).
  if (a.display === 'normalized' && a.kind !== 'temperature' && a.value !== null)
    return `rated ${String(a.value)}`
  if (a.current !== null) return `${count(a.current)}${a.unit === null ? '' : ` ${a.unit}`}`
  return a.rawString ?? '—'
}

/** What an attribute's value says, and how loudly: from the findings, its change since the baseline, the
 * manufacturer's threshold and Backblaze's figures. */
function assess(a: Attribute, detail: DeviceDetail, now: number): { tone: Tone; text: string } {
  const ratings = ratingsOf(a)
  // Findings about the attributes folded into this one are about it.
  const finding = detail.device.findings
    .filter((f) => f.key === a.key || (f.key !== null && a.folded.includes(f.key)))
    .toSorted((x, y) => LEVELS[x.level] - LEVELS[y.level])[0]
  if (ratings.some((r) => r.whenFailed === 'now'))
    return { tone: 'failing', text: 'Rated at or below the manufacturer’s threshold' }
  if (finding?.level === 'failing') return { tone: 'failing', text: finding.title }
  if (a.roseAt !== null)
    return {
      tone: finding?.level === 'warning' ? 'warning' : 'notice',
      text: `Rose from ${a.baseline === null ? '?' : count(a.baseline)} since the baseline, ${relative(a.roseAt, now)}`,
    }
  if (finding !== undefined && finding.level !== 'ok')
    return {
      tone: finding.level === 'warning' ? 'warning' : 'notice',
      // The name is on the line already: what the finding explains says more than its title then.
      text:
        finding.title.startsWith(a.name) && finding.detail !== '' ? finding.detail : finding.title,
    }
  const past = ratings.find((r) => r.whenFailed === 'past')
  if (past !== undefined)
    return {
      tone: 'notice',
      text:
        airflowPast(past, a.current) ?? 'Was rated at or below the manufacturer’s threshold once',
    }
  const bb = detail.backblaze
  // Usage (hours, start counts) standing out is about how a disk is used, not a sign of trouble.
  const standsOut =
    bb !== null &&
    (bb.measures.some((m) => m.key === a.key && m.standsOut && m.group !== 'usage') ||
      bb.attributes.some((x) => x.key === a.key && x.standsOut && x.group !== 'usage'))
  if (standsOut) {
    const note = attributeNote(detail, a)
    return {
      tone: 'backblaze',
      text: `Backblaze: drives with such a value failed more${note === null ? '' : ` (${note.short} a year)`}`,
    }
  }
  if (a.kind === 'info') return { tone: 'info', text: wrapped(a) ?? '' }
  if (a.ideal === 'low' && a.current !== null && a.current > 0)
    return { tone: 'ok', text: 'Unchanged since the baseline' }
  return { tone: 'ok', text: '' }
}

function Row({
  a,
  tone,
  text,
  detail,
  now,
  onPick,
}: {
  a: Attribute
  tone: Tone
  text: string
  detail: DeviceDetail
  now: number
  onPick: (key: string) => void
}) {
  const Icon = ICONS[tone]
  const note = attributeNote(detail, a)
  return (
    <li className={classes.row} data-tone={tone}>
      <details>
        <summary>
          <Icon size={16} stroke={2} className={classes.icon} aria-hidden />
          <span className={classes.name}>{a.name}</span>
          <span className={classes.value}>{humanValue(a)}</span>
          <IconChevronDown size={14} className={classes.chevron} aria-hidden />
          {text !== '' && <span className={classes.status}>{text}</span>}
        </summary>
        <div className={classes.more}>
          {a.description !== '' && <p className={classes.description}>{a.description}</p>}
          <dl className={classes.numbers}>
            <div>
              <dt>Last change</dt>
              <dd>{a.changedAt === null ? '—' : relative(a.changedAt, now)}</dd>
            </div>
            <div>
              <dt>Reading</dt>
              <dd>
                {humanValue(a)}
                {a.baseline !== null &&
                  a.baseline !== a.current &&
                  `, ${count(a.baseline)} at the baseline`}
              </dd>
            </div>
            {ratingsOf(a).map((r) => (
              <div key={r.key}>
                <dt title={r.name}>
                  {r.key === a.key ? 'Disk’s rating' : `Rating (${r.key.replace(/^ata\./u, '')})`}
                </dt>
                <dd data-tone={ratingTone(r)}>
                  {ratingLine(r, a.kind === 'temperature' ? a.current : null)}
                </dd>
              </div>
            ))}
            <div>
              <dt>Raw</dt>
              <dd className="mono">{a.rawString ?? (a.raw === null ? '—' : String(a.raw))}</dd>
            </div>
            <div>
              <dt>Key</dt>
              <dd className="mono">{a.key}</dd>
            </div>
          </dl>
          {note !== null && <p className={classes.description}>{note.long}</p>}
          <Button
            size="sm"
            variant="default"
            leftSection={<IconChartLine size={16} />}
            onClick={() => {
              onPick(a.key)
            }}
          >
            Chart it{a.changes > 1 ? ` (${String(a.changes)} changes)` : ''}
          </Button>
        </div>
      </details>
    </li>
  )
}

export function AttributeList({
  detail,
  now,
  onPick,
}: {
  detail: DeviceDetail
  now: number
  onPick: (key: string) => void
}) {
  const [showInfo, setShowInfo] = useState(false)
  const rows = detail.attributes
    .map((a, i) => ({ a, i, ...assess(a, detail, now) }))
    .toSorted((x, y) => RANK[x.tone] - RANK[y.tone] || x.i - y.i)
  const look = rows.filter((r) => RANK[r.tone] < RANK.ok)
  const fine = rows.filter((r) => r.tone === 'ok')
  const info = rows.filter((r) => r.tone === 'info')
  const render = (r: (typeof rows)[number]) => (
    <Row
      key={r.a.key}
      a={r.a}
      tone={r.tone}
      text={r.text}
      detail={detail}
      now={now}
      onPick={onPick}
    />
  )
  return (
    <div className={classes.list}>
      <p className={classes.summary} data-tone={look.length === 0 ? 'ok' : look[0]?.tone}>
        {look.length === 0
          ? `Nothing to look at: ${String(fine.length)} health values as expected.`
          : `${String(look.length)} to look at · ${String(fine.length)} as expected`}
      </p>
      {look.length > 0 && <ul className={classes.rows}>{look.map(render)}</ul>}
      {fine.length > 0 && (
        <>
          <h3 className={classes.group}>As expected</h3>
          <ul className={classes.rows}>{fine.map(render)}</ul>
        </>
      )}
      {info.length > 0 && (
        <>
          <button
            type="button"
            className={classes.fold}
            aria-expanded={showInfo}
            onClick={() => {
              setShowInfo(!showInfo)
            }}
          >
            <IconChevronDown size={16} className={classes.foldChevron} aria-hidden />
            {showInfo ? 'Hide' : 'Show'} {info.length} counters that say nothing about health
          </button>
          {showInfo && <ul className={classes.rows}>{info.map(render)}</ul>}
        </>
      )}
    </div>
  )
}
