import { IconAlertTriangle, IconCircleCheck, IconInfoCircle, IconX } from '@tabler/icons-react'

import type { Finding, Level } from '../api/generated/api'
import { date } from '../lib/format'
import classes from './Status.module.css'

const LABELS: Record<Level, string> = {
  ok: 'Healthy',
  notice: 'Notice',
  warning: 'Warning',
  failing: 'Failing',
}

const ICONS = {
  ok: IconCircleCheck,
  notice: IconInfoCircle,
  warning: IconAlertTriangle,
  failing: IconX,
} satisfies Record<Level, typeof IconCircleCheck>

export function LevelIcon({ level, size = 16 }: { level: Level; size?: number }) {
  const Icon = ICONS[level]
  return <Icon size={size} stroke={2} className={classes.icon} data-level={level} aria-hidden />
}

/** A health level: always an icon and a word, never color alone. */
export function LevelBadge({ level, label }: { level: Level; label?: string }) {
  return (
    <span className={classes.badge} data-level={level}>
      <LevelIcon level={level} size={14} />
      {label ?? LABELS[level]}
    </span>
  )
}

export function Findings({
  findings,
  compact = false,
}: {
  findings: Finding[]
  compact?: boolean
}) {
  if (findings.length === 0) return null
  return (
    <ul className={classes.findings} data-compact={compact || undefined}>
      {findings.map((f, i) => (
        <li
          key={`${f.key ?? ''}${f.title}${String(i)}`}
          className={classes.finding}
          data-level={f.level}
        >
          <LevelIcon level={f.level} />
          <div className={classes.findingText}>
            <div className={classes.findingTitle}>{f.title}</div>
            {!compact && f.detail !== '' && <div className={classes.findingDetail}>{f.detail}</div>}
          </div>
          {!compact && f.since !== null && <span className={classes.since}>{date(f.since)}</span>}
        </li>
      ))}
    </ul>
  )
}
