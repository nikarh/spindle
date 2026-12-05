import { Alert, Loader, Progress } from '@mantine/core'
import { IconAlertCircle, IconChevronDown } from '@tabler/icons-react'
import type { ReactNode } from 'react'

import type { Scrub } from '../api/generated/api'
import { cx } from '../lib/cx'
import { bytes, progress, relative } from '../lib/format'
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

/** One presentation on a phone, another on wider screens (both rendered: switching is CSS only, without a flicker). */
export function ByWidth({ phone, wide }: { phone: ReactNode; wide: ReactNode }) {
  return (
    <>
      <div className={classes.wideOnly}>{wide}</div>
      <div className={classes.phoneOnly}>{phone}</div>
    </>
  )
}

/** A grid; `phone` is what a phone shows instead, usually a `Rows` list. Without it the grid scrolls sideways
 * on narrow screens rather than dropping columns. */
export function Table({ children, phone }: { children: ReactNode; phone?: ReactNode }) {
  return (
    <>
      <div className={cx(classes.tableWrap, phone !== undefined && classes.wideOnly)}>
        <table className={classes.table}>{children}</table>
      </div>
      {phone !== undefined && <div className={classes.phoneOnly}>{phone}</div>}
    </>
  )
}

/** How a row reads: its icon's color and, when marked, a bar on its left edge. Never alone: the icon and the words
 * say it too. */
export type Tone = 'failing' | 'warning' | 'notice' | 'ok' | 'accent' | 'muted'

/** A phone's list of rows, in a panel or `bare` inside one. */
export function Rows({ children, bare = false }: { children: ReactNode; bare?: boolean }) {
  return (
    <ul className={classes.rows} data-bare={bare || undefined}>
      {children}
    </ul>
  )
}

/** A row of a phone's list: an icon, the title and, on the right, its value or status on the top line; the lines
 * under them span the row. A row with `href` is a link as a whole; one with `more` opens on a tap to show it. */
export function Row({
  icon,
  title,
  value,
  children,
  more,
  href,
  tone,
  marked = false,
  after,
}: {
  icon?: ReactNode
  title: ReactNode
  value?: ReactNode
  children?: ReactNode
  more?: ReactNode
  /** Controls under the row, outside its link or tap. */
  after?: ReactNode
  href?: string | undefined
  tone?: Tone | undefined
  marked?: boolean
}) {
  const line = (
    <>
      {icon !== undefined && <span className={classes.rowIcon}>{icon}</span>}
      <span className={classes.rowTitle}>{title}</span>
      {value !== undefined && <span className={classes.rowValue}>{value}</span>}
      {more !== undefined && (
        <IconChevronDown size={14} className={classes.rowChevron} aria-hidden />
      )}
      {children !== undefined && <span className={classes.rowLines}>{children}</span>}
    </>
  )
  let body = <div className={classes.rowLine}>{line}</div>
  if (more !== undefined)
    body = (
      <details>
        <summary className={classes.rowLine}>{line}</summary>
        <div className={classes.rowMore}>{more}</div>
      </details>
    )
  else if (href !== undefined)
    body = (
      <a className={cx(classes.rowLine, 'plain')} href={href}>
        {line}
      </a>
    )
  return (
    <li
      className={classes.row}
      data-tone={tone}
      data-marked={marked || undefined}
      data-icon={icon !== undefined || undefined}
    >
      {body}
      {after !== undefined && <div className={classes.rowAfter}>{after}</div>}
    </li>
  )
}

/** A row's secondary line: smaller, dimmer; `tone` for the one that says what is wrong. */
export function RowLine({ children, tone }: { children: ReactNode; tone?: Tone | undefined }) {
  return (
    <span className={classes.rowLine2} data-tone={tone}>
      {children}
    </span>
  )
}

/** Key/value pairs behind a row's tap. */
export function RowFacts({ items }: { items: [string, ReactNode][] }) {
  return (
    <dl className={classes.rowFacts}>
      {items.map(([k, v]) => (
        <div key={k}>
          <dt>{k}</dt>
          <dd>{v}</dd>
        </div>
      ))}
    </dl>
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
          {progress(fraction * 100)} · {bytes(scrub.bytesDone)} of {bytes(scrub.bytesTotal)}
        </span>
        {eta !== null && eta > now / 1000 + 60 && <span>done {relative(eta, now)}</span>}
      </div>
    </div>
  )
}
