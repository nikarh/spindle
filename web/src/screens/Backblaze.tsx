// Backblaze's drive statistics for a disk: how drives like it failed. The figures inform; they never set the status.

import { Button } from '@mantine/core'
import { IconTrendingUp } from '@tabler/icons-react'
import { useState, type ReactNode } from 'react'

import type {
  Backblaze,
  BackblazeAttribute,
  BackblazeBucket,
  BackblazeGroup,
  BackblazeMeasure,
  BackblazeSource,
  DeviceDetail,
} from '../api/generated/api'
import { Info } from '../components/Info'
import { Empty, Facts, Row, RowFacts, RowLine, Rows, Table } from '../components/ui'
import {
  afr,
  bucketRange,
  compact,
  GROUPS,
  interval,
  measureLabel,
  measureRange,
  measureValue,
  poolName,
  ratio,
} from '../lib/backblaze'
import { count } from '../lib/format'
import { cx } from '../lib/cx'
import classes from './screens.module.css'

/** Where Backblaze's figures come from, and Backblaze's conditions: an ⓘ next to the panel's heading. */
export function BackblazeInfo({ source }: { source: BackblazeSource }) {
  const conditions = /https?:\/\/\S+/u.exec(source.terms)?.[0] ?? source.url
  return (
    <Info label="About Backblaze’s data">
      <p>
        Data:{' '}
        <a href={source.url} target="_blank" rel="noreferrer">
          {source.name}
        </a>
        , to {source.lastDay} (release <span className="mono">{source.tag}</span>).
      </p>
      <p>
        Aggregated by{' '}
        <a href="https://github.com/nikarh/drive-failure-stats" target="_blank" rel="noreferrer">
          drive-failure-stats
        </a>
        , not affiliated with or endorsed by Backblaze.
      </p>
      <p>
        Backblaze’s conditions apply: cite Backblaze as the source; you are solely responsible for
        how you use the data; the data may not be sold.{' '}
        <a href={conditions} target="_blank" rel="noreferrer">
          Backblaze’s conditions
        </a>
      </p>
    </Info>
  )
}

function Summary({ bb }: { bb: Backblaze }) {
  const model = bb.model
  const facts: [string, ReactNode][] = []
  if (model !== null) {
    facts.push(
      [
        'Failure rate',
        <span key="r">
          {afr(model.rate.afr)} a year
          <span className={classes.factNote}>95%: {interval(model.rate)}</span>
        </span>,
      ],
      ['Drives', count(model.rate.drives ?? 0)],
      ['Drive days', compact(model.rate.driveDays)],
      ['Failed', count(model.rate.failures)],
      ['Run', `${model.firstDay.slice(0, 4)}–${model.lastDay.slice(0, 4)}`],
    )
  }
  if (bb.serviceYear !== null)
    facts.push([
      'In service since',
      <span key="y">
        ≈ {bb.serviceYear}
        <span className={classes.factNote}>estimated from power-on hours</span>
      </span>,
    ])
  if (model !== null && bb.serviceYear !== null)
    facts.push([
      `Drives from ${String(bb.serviceYear)}`,
      bb.cohort === null ? (
        '—'
      ) : (
        <span key="c">
          {afr(bb.cohort.afr)} a year
          <span className={classes.factNote}>
            95%: {interval(bb.cohort)}, {count(bb.cohort.drives ?? 0)} drives
          </span>
        </span>
      ),
    ])
  return (
    <>
      <p className={classes.bbLead}>
        {model === null ? (
          <>
            {bb.unmatched} The figures here are of <strong>{poolName(bb)}</strong>: they say nothing
            about this model’s own failure rate.
          </>
        ) : (
          <>
            Backblaze ran this model, <span className="mono">{model.key}</span>, in its data
            centres.
          </>
        )}
      </p>
      {facts.length > 0 && <Facts items={facts} />}
    </>
  )
}

/** What stands out on this disk, by group, and how the failed drives showed it. */
function FailureMode({ bb, detail }: { bb: Backblaze; detail: DeviceDetail }) {
  const names = new Map(detail.attributes.map((a) => [a.key, a.name]))
  const signs = new Map<BackblazeGroup, string[]>()
  const add = (group: BackblazeGroup, what: string) => {
    if (group === 'usage') return
    const list = signs.get(group) ?? []
    if (!list.includes(what)) list.push(what)
    signs.set(group, list)
  }
  for (const m of bb.measures) if (m.standsOut) add(m.group, measureLabel(m.name))
  // An attribute decoded into a measure is named once, by the measure.
  const measured = new Set(bb.measures.map((m) => m.key))
  for (const a of bb.attributes)
    if (a.standsOut && !measured.has(a.key)) add(a.group, names.get(a.key) ?? a.key)
  const usage = bb.measures
    .filter((m) => m.standsOut && m.group === 'usage')
    .map((m) => measureLabel(m.name))
  const b = bb.beforeFailure
  const of = bb.beforeFailurePooled ? poolName(bb) : 'this model'
  const share = (n: number, total: number) => (total > 0 ? n / total : 0)
  const rows: [string, number, number][] = [
    ['Media', b.present.media, b.rose.media],
    ['Interface', b.present.interface, b.rose.interface],
    ['Mechanical', b.present.mechanical, b.rose.mechanical],
    ['None of these', b.present.none, b.rose.none],
  ]
  return (
    <div className={classes.bbMode}>
      <div className="panel-title">Likely failure mode</div>
      {signs.size === 0 ? (
        <p>
          Nothing stands out: none of this disk’s values is in a range where{' '}
          {bb.model === null ? 'drives' : 'drives of this model'} failed markedly more often (at
          least twice as often, beyond the uncertainty).
        </p>
      ) : (
        <ul>
          {[...signs].map(([group, list]) => (
            <li key={group}>
              <strong>{GROUPS[group]}</strong>: {list.join(', ')}
            </li>
          ))}
        </ul>
      )}
      {usage.length > 0 && (
        <p className={classes.dim}>
          Usage that comes with more failures, not a failure mode: {usage.join(', ').toLowerCase()}.
        </p>
      )}
      {b.failures > 0 && (
        <>
          <p>
            What the {count(b.failures)} failed drives of {of} showed: a value above zero on their
            last day, and (of the {count(b.withHistory)} with a month of history) a value that rose
            in that time.
          </p>
          <Table
            phone={
              <Rows bare>
                {rows.map(([label, present, rose]) => (
                  <Row key={label} title={label}>
                    <span className={classes.bars}>
                      <span>On the last day</span>
                      <Bar value={share(present, b.failures)} />
                      <span>Rose before</span>
                      <Bar value={share(rose, b.withHistory)} />
                    </span>
                  </Row>
                ))}
              </Rows>
            }
          >
            <thead>
              <tr>
                <th>Group</th>
                <th>On the last day</th>
                <th>Rose before</th>
              </tr>
            </thead>
            <tbody>
              {rows.map(([label, present, rose]) => (
                <tr key={label}>
                  <td>{label}</td>
                  <td>
                    <Bar value={share(present, b.failures)} />
                  </td>
                  <td>
                    <Bar value={share(rose, b.withHistory)} />
                  </td>
                </tr>
              ))}
            </tbody>
          </Table>
        </>
      )}
    </div>
  )
}

function Bar({ value }: { value: number }) {
  return (
    <span className={classes.bar}>
      <span className={classes.barTrack}>
        <span
          className={classes.barFill}
          style={{ width: `${String(Math.round(value * 100))}%` }}
        />
      </span>
      <span className="num">{Math.round(value * 100)}%</span>
    </span>
  )
}

function measureOf(bb: Backblaze, m: BackblazeMeasure): string {
  if (!m.pooled) return 'this model'
  return bb.pool === 'ssd' ? 'all SSDs' : 'all hard disks'
}

/** A measure on a phone: its name and this disk's value; under them how drives in the same range failed, against
 * those at zero or all of them; the interval and how much data it rests on behind a tap. */
function MeasureRow({ bb, m }: { bb: Backblaze; m: BackblazeMeasure }) {
  const times = ratio(m.rate, m.reference)
  // Against the drives at zero, or all of them; not when this disk's range is the one compared with.
  let against: string | null = null
  if (m.reference !== null && times !== null && !(m.zero && m.low === 0))
    against = `${times} ${m.zero ? 'those at 0' : 'all'} (${afr(m.reference.afr)})`
  return (
    <Row
      icon={
        m.standsOut ? <IconTrendingUp size={16} stroke={2} aria-label="stands out" /> : undefined
      }
      tone={m.standsOut ? 'accent' : undefined}
      marked={m.standsOut}
      title={measureLabel(m.name)}
      value={measureValue(m, m.value)}
      more={
        <RowFacts
          items={[
            ['Range', measureRange(m)],
            ['Failed a year', m.rate === null ? 'no drive was in it' : afr(m.rate.afr)],
            ['95%', m.rate === null ? '—' : interval(m.rate)],
            [
              'Against',
              m.reference === null ? '—' : `${afr(m.reference.afr)} ${m.zero ? 'at 0' : 'all'}`,
            ],
            ['Drive days', m.rate === null ? '—' : compact(m.rate.driveDays)],
            ['Of', measureOf(bb, m)],
          ]}
        />
      }
    >
      <RowLine tone={m.standsOut ? 'accent' : undefined}>
        {m.standsOut && 'Stands out: '}
        {m.rate === null
          ? `No drive was at ${measureRange(m)}`
          : `Drives at ${measureRange(m)} failed ${afr(m.rate.afr)} a year`}
        {against !== null && `, ${against}`}
      </RowLine>
    </Row>
  )
}

function Measures({ bb }: { bb: Backblaze }) {
  if (bb.measures.length === 0) return null
  return (
    <Table
      phone={
        <Rows>
          {bb.measures
            .toSorted((a, b) => Number(b.standsOut) - Number(a.standsOut))
            .map((m) => (
              <MeasureRow key={m.name} bb={bb} m={m} />
            ))}
        </Rows>
      }
    >
      <thead>
        <tr>
          <th>Measure</th>
          <th data-num>This disk</th>
          <th data-num>Range</th>
          <th data-num>Failed a year</th>
          <th data-num>95%</th>
          <th data-num>Against</th>
          <th data-num>Drive days</th>
          <th>Of</th>
        </tr>
      </thead>
      <tbody>
        {bb.measures.map((m) => (
          <tr key={m.name} data-stands-out={m.standsOut || undefined}>
            <td>
              {measureLabel(m.name)}
              {m.standsOut && <span className={classes.standsOut}> stands out</span>}
            </td>
            <td data-num>{measureValue(m, m.value)}</td>
            <td data-num>{measureRange(m)}</td>
            <td data-num>{m.rate === null ? 'no drive was' : afr(m.rate.afr)}</td>
            <td data-num className={classes.dim}>
              {m.rate === null ? '' : interval(m.rate)}
            </td>
            <td data-num>
              {m.reference === null ? '—' : `${afr(m.reference.afr)} ${m.zero ? 'at 0' : 'all'}`}
              {m.reference !== null && ratio(m.rate, m.reference) !== null && (
                <span className={classes.dim}> · {ratio(m.rate, m.reference)}</span>
              )}
            </td>
            <td data-num>{m.rate === null ? '—' : compact(m.rate.driveDays)}</td>
            <td>{measureOf(bb, m)}</td>
          </tr>
        ))}
      </tbody>
    </Table>
  )
}

function bucketCells(b: BackblazeBucket | null, decoding?: string) {
  if (b === null)
    return (
      <td data-num colSpan={3}>
        —
      </td>
    )
  return (
    <>
      <td data-num>{bucketRange(b, decoding)}</td>
      <td data-num className={b.standsOut ? classes.standsOut : undefined}>
        {b.rate === null ? 'no drive had' : afr(b.rate.afr)}
      </td>
      <td data-num className={classes.dim}>
        {b.rate === null
          ? ''
          : `${b.share < 0.001 && b.share > 0 ? '<0.1' : (b.share * 100).toFixed(1)}%`}
      </td>
    </>
  )
}

function bucketLine(what: string, b: BackblazeBucket | null, decoding?: string): string {
  if (b === null) return `${what}: —`
  const range = bucketRange(b, decoding)
  if (b.rate === null) return `${what} ${range}: no drive had it`
  const pct = b.share * 100
  const share = pct < 0.1 && pct > 0 ? '<0.1' : pct.toFixed(pct >= 10 ? 0 : 1)
  return `${what} ${range}: failed ${afr(b.rate.afr)} a year · ${share}% of drive days`
}

/** Worth a look: it stands out, or the disk's value is one few or none of the model's drives had. */
function notable(a: BackblazeAttribute): boolean {
  const rare = (b: BackblazeBucket | null) => b !== null && (b.rate === null || b.share < 0.05)
  return a.standsOut || rare(a.raw) || rare(a.normalized)
}

function Attributes({ bb, detail }: { bb: Backblaze; detail: DeviceDetail }) {
  const [all, setAll] = useState(false)
  const names = new Map(detail.attributes.map((a) => [a.key, a.name]))
  const sorted: BackblazeAttribute[] = bb.attributes.toSorted(
    (a, b) => Number(b.standsOut) - Number(a.standsOut) || Number(notable(b)) - Number(notable(a)),
  )
  const shown = all ? sorted : sorted.filter(notable)
  const hidden = sorted.length - shown.length
  return (
    <>
      <Table
        phone={
          shown.length === 0 ? (
            <Empty>Every value of this disk is one most of the model’s drives had too.</Empty>
          ) : (
            <Rows>
              {shown.map((a) => (
                <Row
                  key={a.key}
                  icon={
                    a.standsOut ? (
                      <IconTrendingUp size={16} stroke={2} aria-label="stands out" />
                    ) : undefined
                  }
                  tone={a.standsOut ? 'accent' : undefined}
                  marked={a.standsOut}
                  title={names.get(a.key) ?? a.key}
                  value={
                    a.standsOut ? <span className={classes.standsOut}>stands out</span> : undefined
                  }
                >
                  <RowLine tone={a.raw?.standsOut === true ? 'accent' : undefined}>
                    {bucketLine('Raw', a.raw, a.decoding)}
                  </RowLine>
                  <RowLine tone={a.normalized?.standsOut === true ? 'accent' : undefined}>
                    {bucketLine('Normalized', a.normalized)}
                  </RowLine>
                </Row>
              ))}
            </Rows>
          )
        }
      >
        <thead>
          <tr>
            <th>Attribute</th>
            <th data-num>Raw bucket</th>
            <th data-num>Failed a year</th>
            <th data-num>Of drive days</th>
            <th data-num>Normalized</th>
            <th data-num>Failed a year</th>
            <th data-num>Of drive days</th>
          </tr>
        </thead>
        <tbody>
          {shown.length === 0 && (
            <tr>
              <td colSpan={7} className={classes.dim}>
                Every value of this disk is one most of the model’s drives had too.
              </td>
            </tr>
          )}
          {shown.map((a) => (
            <tr key={a.key} data-stands-out={a.standsOut || undefined}>
              <td className={classes.attrName}>
                {names.get(a.key) ?? a.key}
                <span className={cx(classes.attrKey, 'mono')}>{a.key}</span>
              </td>
              {bucketCells(a.raw, a.decoding)}
              {bucketCells(a.normalized)}
            </tr>
          ))}
        </tbody>
      </Table>
      {(hidden > 0 || all) && (
        <Button
          variant="subtle"
          size="xs"
          mt={6}
          onClick={() => {
            setAll(!all)
          }}
        >
          {all
            ? 'Only the notable ones'
            : `All ${String(sorted.length)} attributes (${String(hidden)} more, all common values)`}
        </Button>
      )}
    </>
  )
}

/** The Backblaze section of a disk page. */
export function BackblazePanel({ detail }: { detail: DeviceDetail }) {
  const bb = detail.backblaze
  if (bb === null) return null
  return (
    <>
      <div className={cx('panel', classes.block)}>
        <Summary bb={bb} />
        <FailureMode bb={bb} detail={detail} />
      </div>
      {bb.measures.length > 0 && (
        <>
          <h3 className={classes.bbHead}>
            This disk’s values{' '}
            <span className={classes.dim}>
              decoded as Backblaze’s, and how{' '}
              {bb.model === null ? 'drives' : 'drives of this model'} in the same range failed
            </span>
          </h3>
          <Measures bb={bb} />
        </>
      )}
      {bb.attributes.length > 0 && (
        <>
          <h3 className={classes.bbHead}>
            By attribute{' '}
            <span className={classes.dim}>
              drives of this model whose value was in the same bucket (raw values decoded as
              Backblaze’s: temperatures by degree, helium by per cent, the rest in powers of two;
              normalized in tens)
            </span>
          </h3>
          <Attributes bb={bb} detail={detail} />
        </>
      )}
    </>
  )
}
