import { Alert, Loader, Progress } from '@mantine/core'
import { IconAlertCircle } from '@tabler/icons-react'
import type { ReactNode } from 'react'

import type { Scrub } from '../api/generated/api'
import { bytes, percent, relative } from '../lib/format'
import classes from './ui.module.css'

export function Section({
  title,
  aside,
  children,
}: {
  title: ReactNode
  aside?: ReactNode
  children: ReactNode
}) {
  return (
    <section className={classes.section}>
      <div className={classes.sectionHead}>
        <h2 className="panel-title">{title}</h2>
        {aside}
      </div>
      {children}
    </section>
  )
}

/** Key/value facts, dense: two columns on a phone, more on wider screens. */
export function Facts({ items }: { items: [string, ReactNode][] }) {
  return (
    <dl className={classes.facts}>
      {items.map(([k, v]) => (
        <div key={k} className={classes.fact}>
          <dt>{k}</dt>
          <dd>{v}</dd>
        </div>
      ))}
    </dl>
  )
}

export function Loading() {
  return (
    <div className={classes.loading}>
      <Loader size="sm" color="oxide" />
    </div>
  )
}

export function Failed({ error }: { error: Error }) {
  return (
    <Alert color="red" icon={<IconAlertCircle />} title="Couldn’t load this">
      {error.message}
    </Alert>
  )
}

export function Empty({ children }: { children: ReactNode }) {
  return <div className={classes.empty}>{children}</div>
}

/** A grid that scrolls sideways on narrow screens rather than dropping columns. */
export function Table({ children }: { children: ReactNode }) {
  return (
    <div className={classes.tableWrap}>
      <table className={classes.table}>{children}</table>
    </div>
  )
}

export function ScrubProgress({ scrub, now }: { scrub: Scrub; now: number }) {
  const fraction = scrub.bytesTotal > 0 ? Math.min(1, scrub.bytesDone / scrub.bytesTotal) : 0
  const elapsed = now / 1000 - scrub.startedAt
  const eta = fraction > 0.01 ? scrub.startedAt + elapsed / fraction : null
  return (
    <div className={classes.progress}>
      <Progress value={fraction * 100} color="oxide" size="sm" animated />
      <div className={classes.progressText}>
        <span className="num">
          {percent(fraction)} · {bytes(scrub.bytesDone)} of {bytes(scrub.bytesTotal)}
        </span>
        {eta !== null && eta > now / 1000 + 60 && <span>done {relative(eta, now)}</span>}
      </div>
    </div>
  )
}
