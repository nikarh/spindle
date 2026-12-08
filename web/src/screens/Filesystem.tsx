import {
  IconCircleCheck,
  IconPlayerPause,
  IconPlayerPlay,
  IconPlayerStop,
  IconX,
} from '@tabler/icons-react'

import type { Scrub, ScrubErrors } from '../api/generated/api'
import { useFilesystem, useOverview } from '../api/hooks'
import { Findings, LevelBadge } from '../components/Status'
import {
  Empty,
  Facts,
  Failed,
  Loading,
  Row,
  RowLine,
  Rows,
  ScrubProgress,
  Section,
  Table,
  type Tone,
} from '../components/ui'
import { bytes, count, dateTime, relative } from '../lib/format'
import { usePageHeader } from '../lib/back'
import { diskHref, href } from '../lib/router'
import { useNow } from '../lib/useNow'
import { plannedWhen, scrubRead } from '../lib/tasks'
import { ScrubButton } from './common'
import { EventList } from './Events'
import { cx } from '../lib/cx'
import classes from './screens.module.css'

function errorText(e: ScrubErrors): string {
  const parts: [string, number][] = [
    ['read', e.readErrors],
    ['checksum', e.csumErrors],
    ['verify', e.verifyErrors],
    ['super', e.superErrors],
  ]
  const found = parts.filter(([, n]) => n > 0)
  if (found.length === 0) return 'none'
  const repaired =
    e.uncorrectableErrors > 0 ? `, ${count(e.uncorrectableErrors)} not repaired` : ', repaired'
  return found.map(([k, n]) => `${count(n)} ${k}`).join(', ') + repaired
}

function duration(s: Scrub, now: number): string {
  const end = s.finishedAt ?? now / 1000
  const minutes = Math.round((end - s.startedAt) / 60)
  if (minutes < 60) return `${String(minutes)} min`
  return `${(minutes / 60).toFixed(1)} h`
}

const STATUSES: Record<string, { icon: typeof IconX; tone: Tone }> = {
  running: { icon: IconPlayerPlay, tone: 'accent' },
  paused: { icon: IconPlayerPause, tone: 'muted' },
  finished: { icon: IconCircleCheck, tone: 'ok' },
  canceled: { icon: IconPlayerStop, tone: 'muted' },
  interrupted: { icon: IconPlayerStop, tone: 'warning' },
  // Run outside Spindle: whether it read everything isn't known.
  ended: { icon: IconPlayerStop, tone: 'muted' },
  failed: { icon: IconX, tone: 'failing' },
}

/** Over, and maybe before it read everything: how much it read is said with its status. */
function endedEarly(status: string) {
  return ['failed', 'canceled', 'interrupted', 'ended'].includes(status)
}

/** A scrub on a phone: when it started and how it ended on the top line; what it read, how long it took and who
 * started it under them, then its errors, said loudly when there were any. */
function ScrubRow({ s, now }: { s: Scrub; now: number }) {
  const { icon: Icon, tone } = STATUSES[s.status] ?? { icon: IconPlayerStop, tone: 'muted' }
  const errors = errorText(s.errors)
  const early = endedEarly(s.status)
  return (
    <Row
      icon={<Icon size={16} stroke={2} aria-hidden />}
      tone={errors === 'none' ? tone : 'warning'}
      marked={s.status === 'failed' || errors !== 'none'}
      title={dateTime(s.startedAt)}
      value={early ? `${s.status}, ${scrubRead(s)}` : s.status}
    >
      <RowLine>
        {bytes(s.bytesDone)} · {s.status === 'running' || s.status === 'paused' ? 'for' : 'took'}{' '}
        {duration(s, now)} · by {s.origin}
      </RowLine>
      <RowLine tone={errors === 'none' ? undefined : 'warning'}>
        {errors === 'none' ? 'No errors' : `Errors: ${errors}`}
      </RowLine>
      {s.message !== '' && <RowLine>{s.message}</RowLine>}
    </Row>
  )
}

function Scrubs({ scrubs, now }: { scrubs: Scrub[]; now: number }) {
  if (scrubs.length === 0) return <Empty>Never scrubbed.</Empty>
  return (
    <Table
      phone={
        <Rows>
          {scrubs.map((s) => (
            <ScrubRow key={s.id} s={s} now={now} />
          ))}
        </Rows>
      }
    >
      <thead>
        <tr>
          <th>Started</th>
          <th>Status</th>
          <th data-num>Read</th>
          <th>Took</th>
          <th>Errors</th>
          <th>By</th>
        </tr>
      </thead>
      <tbody>
        {scrubs.map((s) => (
          <tr key={s.id}>
            <td>{dateTime(s.startedAt)}</td>
            <td>
              {s.status}
              {endedEarly(s.status) && `, ${scrubRead(s)}`}
            </td>
            <td data-num>{bytes(s.bytesDone)}</td>
            <td>{duration(s, now)}</td>
            <td data-wrap>
              {errorText(s.errors)}
              {s.message !== '' && ` · ${s.message}`}
            </td>
            <td>{s.origin}</td>
          </tr>
        ))}
      </tbody>
    </Table>
  )
}

export function Filesystem({ id }: { id: number }) {
  const detail = useFilesystem(id)
  const overview = useOverview()
  const now = useNow(15_000)
  // On a phone the top bar has the filesystem's name and the way back.
  const named = detail.data?.filesystem
  usePageHeader(
    named === undefined ? 'Filesystem' : named.label || named.mountpoint || 'Unlabelled',
    href('overview'),
  )
  if (detail.error) return <Failed error={detail.error} />
  if (detail.data === undefined) return <Loading />
  const { filesystem: fs, scrubs, schedule } = detail.data
  const disks = new Map(overview.data?.devices.map((d) => [d.id, d]))
  const latest = scrubs[0]
  const next = schedule[0]
  return (
    <>
      <div className={classes.head}>
        <div className={classes.headTitle}>
          <h1>{fs.label || 'Unlabelled'}</h1>
          <span className={cx(classes.headSub, 'mono')}>{fs.mountpoint || 'not mounted'}</span>
        </div>
        <LevelBadge level={fs.level} />
      </div>
      <div className={classes.actions}>
        <ScrubButton fs={fs} size="xs" />
      </div>
      {fs.scrub?.status === 'running' && (
        <Section title="Scrubbing">
          <div className={cx('panel', classes.block)}>
            <ScrubProgress scrub={fs.scrub} now={now} />
            <div className={classes.chartNote}>
              Started {relative(fs.scrub.startedAt, now)} · errors so far:{' '}
              {errorText(fs.scrub.errors)}
            </div>
          </div>
        </Section>
      )}
      {fs.findings.length > 0 && (
        <Section title="Findings">
          <div className="panel">
            <Findings findings={fs.findings} />
          </div>
        </Section>
      )}
      <Section title="Filesystem">
        <div className={cx('panel', classes.block)}>
          <Facts
            items={[
              ['Used (all copies)', bytes(fs.used)],
              [
                'UUID',
                <span key="u" className="mono">
                  {fs.fsid}
                </span>,
              ],
              [
                'Last scrub',
                fs.completed === null
                  ? 'never through'
                  : `${relative(fs.completed.finishedAt ?? fs.completed.startedAt, now)}: ${errorText(fs.completed.errors) === 'none' ? 'no errors' : `errors: ${errorText(fs.completed.errors)}`}`,
              ],
              ...(latest !== undefined &&
              latest.id !== fs.completed?.id &&
              latest.status !== 'running' &&
              latest.status !== 'paused'
                ? ([
                    [
                      'Latest attempt',
                      `${latest.status} ${relative(latest.finishedAt ?? latest.startedAt, now)}, ${scrubRead(latest)}`,
                    ],
                  ] as [string, string][])
                : []),
              ['Next scrub', next === undefined ? 'not scheduled' : plannedWhen(next, now)],
            ]}
          />
        </div>
      </Section>
      <Section title="Devices">
        <Table
          phone={
            <Rows>
              {fs.members.map((m) => {
                const disk = m.deviceId === null ? undefined : disks.get(m.deviceId)
                const errors = fs.completed?.perDevice[String(m.devid)]
                const text = errors === undefined ? null : errorText(errors)
                return (
                  <Row
                    key={m.devid}
                    href={disk === undefined ? undefined : diskHref(disk.id)}
                    title={
                      <>
                        <span className="mono">{m.name}</span>
                        {disk !== undefined && (
                          <span className={classes.rowSub}> {disk.model}</span>
                        )}
                      </>
                    }
                    value={disk === undefined ? '—' : <LevelBadge level={disk.level} />}
                  >
                    <RowLine tone={text === null || text === 'none' ? undefined : 'warning'}>
                      Devid {m.devid} · last scrub&rsquo;s errors: {text ?? 'not scrubbed through'}
                    </RowLine>
                  </Row>
                )
              })}
            </Rows>
          }
        >
          <thead>
            <tr>
              <th data-num>Devid</th>
              <th>Device</th>
              <th>Disk</th>
              <th>Health</th>
              <th>Last scrub&rsquo;s errors</th>
            </tr>
          </thead>
          <tbody>
            {fs.members.map((m) => {
              const disk = m.deviceId === null ? undefined : disks.get(m.deviceId)
              const errors = fs.completed?.perDevice[String(m.devid)]
              return (
                <tr key={m.devid}>
                  <td data-num>{m.devid}</td>
                  <td className="mono">{m.name}</td>
                  <td>
                    {disk === undefined ? (
                      '—'
                    ) : (
                      <a className="plain" href={diskHref(disk.id)}>
                        {disk.model}
                      </a>
                    )}
                  </td>
                  <td>{disk === undefined ? '—' : <LevelBadge level={disk.level} />}</td>
                  <td>{errors === undefined ? '—' : errorText(errors)}</td>
                </tr>
              )
            })}
          </tbody>
        </Table>
      </Section>
      <Section title="Scrubs">
        <Scrubs scrubs={scrubs} now={now} />
      </Section>
      <Section title="Events">
        <EventList params={{ filesystemId: fs.id }} showSubject={false} />
      </Section>
    </>
  )
}
