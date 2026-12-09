import { Button } from '@mantine/core'
import {
  IconCircleCheck,
  IconPlayerPause,
  IconPlayerPlay,
  IconPlayerStop,
  IconPlayerTrackNext,
  IconX,
} from '@tabler/icons-react'
import type { ReactNode } from 'react'

import type { Finding, LastRun, Planned } from '../api/generated/api'
import { useAction, useOverview } from '../api/hooks'
import { Info } from '../components/Info'
import { Findings } from '../components/Status'
import { Failed, Loading, Row, RowLine, Rows, Section, Table } from '../components/ui'
import { dateTime, hoursWindow, relative, span } from '../lib/format'
import { diskHref, filesystemHref } from '../lib/router'
import { useNow } from '../lib/useNow'
import { plannedShort, plannedWhen, taskLabel } from '../lib/tasks'
import { RunningNow } from './Running'
import classes from './screens.module.css'

const OUTCOMES = {
  running: { icon: IconPlayerPlay, word: 'running' },
  paused: { icon: IconPlayerPause, word: 'paused' },
  passed: { icon: IconCircleCheck, word: 'done' },
  failed: { icon: IconX, word: 'failed' },
  stopped: { icon: IconPlayerStop, word: 'stopped' },
} as const

function outcomeWord(run: LastRun): string {
  if (!run.started) return 'didn’t start'
  return OUTCOMES[run.outcome].word
}

/** How a task's latest run went: an icon and a word, never color alone; what it said behind a tap. */
function LastRunCell({ run, now }: { run: LastRun | null; now: number }) {
  if (run === null) return <span className={classes.outcomeWhen}>never</span>
  const { icon: Icon } = OUTCOMES[run.outcome]
  const at = run.outcome === 'running' ? run.at : (run.finishedAt ?? run.at)
  const content = (
    <span className={classes.outcome} data-outcome={run.outcome}>
      <Icon size={15} stroke={2.2} aria-hidden />
      <span className={classes.outcomeWord}>{outcomeWord(run)}</span>
      <span className={classes.outcomeWhen}>{relative(at, now)}</span>
    </span>
  )
  if (run.message === '') return content
  return (
    <Info label="What happened" trigger={content} width={300}>
      <p>
        <strong>{outcomeWord(run)}</strong>, {dateTime(at)}
      </p>
      <p className="mono">{run.message}</p>
    </Info>
  )
}

/** When a planned task runs, short, on the row's line; why it waits, how far a paused one got and its note on quieter
 * lines under it. */
function NextCell({ p, now }: { p: Planned; now: number }) {
  const { when, why, done } = plannedShort(p, now)
  let main = when
  if (p.running) main = plannedWhen(p, now)
  else if (why !== null) main = 'due'
  return (
    <>
      <span className={p.running ? classes.rose : undefined}>{main}</span>
      {why !== null && (
        <div className={classes.cellLine}>
          Waits: {why.charAt(0).toLowerCase()}
          {why.slice(1)}
        </div>
      )}
      {done !== null && <div className={classes.cellLine}>{done}</div>}
      {p.note !== null && <div className={classes.cellLine}>{p.note}</div>}
    </>
  )
}

/** Asks a task to run before it is due: in its next hours, once nothing holds it back. Offered while it isn't due
 * yet; once asked, says so and can be taken back until it starts. */
function RunEarly({ p, now }: { p: Planned; now: number }) {
  const ask = useAction('schedule.runEarly')
  if (p.running || p.paused) return null
  const id = p.deviceId ?? p.filesystemId
  if (id === null) return null
  if (!p.early && p.due * 1000 <= now) return null
  const set = (early: boolean) => {
    ask.mutate({ task: p.task, id, early })
  }
  return p.early ? (
    <span className={classes.early}>
      Asked to run early
      <Button
        size="compact-xs"
        variant="default"
        loading={ask.isPending}
        onClick={() => {
          set(false)
        }}
      >
        Undo
      </Button>
    </span>
  ) : (
    <Button
      size="compact-xs"
      variant="default"
      leftSection={<IconPlayerTrackNext size={13} />}
      title="Makes it due now: it starts in its next hours, once nothing holds it back"
      loading={ask.isPending}
      onClick={() => {
        set(true)
      }}
    >
      Run early
    </Button>
  )
}

function subjectOf(p: Planned, names: Map<number, string>): string {
  return p.deviceId === null ? p.subject : (names.get(p.deviceId) ?? p.subject)
}

function linkOf(p: Planned): string | undefined {
  if (p.deviceId !== null) return diskHref(p.deviceId)
  if (p.filesystemId !== null) return filesystemHref(p.filesystemId)
  return undefined
}

/** A planned task on a phone: what on which disk and when it runs on the top line, then (`full`) how its latest run
 * went, how often and in which hours; the whole row opens the disk or filesystem. */
export function PlannedRow({
  p,
  names,
  now,
  full,
}: {
  p: Planned
  names: Map<number, string>
  now: number
  /** The schedule's page: every line, and Run early. */
  full: boolean
}) {
  const { when, why, done } = plannedShort(p, now)
  const run = p.lastRun
  const failed = run?.outcome === 'failed'
  const Icon = run === null ? null : OUTCOMES[run.outcome].icon
  const at = run === null ? 0 : run.outcome === 'running' ? run.at : (run.finishedAt ?? run.at)
  // How the latest run went; not repeated while it runs (the top line says so).
  let last: ReactNode = 'Never ran · '
  if (run !== null && Icon !== null)
    last =
      p.running && run.outcome === 'running' ? null : (
        <>
          <span className={classes.outcome} data-outcome={run.outcome}>
            Last run
            <Icon size={14} stroke={2.2} aria-hidden />
            <span className={classes.outcomeWord}>{outcomeWord(run)}</span>
            <span className={classes.outcomeWhen}>{relative(at, now)}</span>
          </span>
          {' · '}
        </>
      )
  return (
    <Row
      href={linkOf(p)}
      tone={failed ? 'failing' : undefined}
      marked={failed}
      after={full ? <RunEarly p={p} now={now} /> : undefined}
      title={
        <>
          {taskLabel(p.task)} <span className="mono">{subjectOf(p, names)}</span>
        </>
      }
      value={
        <span className={classes.planWhen} data-running={p.running || undefined}>
          {when}
        </span>
      }
    >
      {why !== null && <RowLine>Waits: {why}</RowLine>}
      {done !== null && <RowLine>{done}</RowLine>}
      {p.note !== null && <RowLine>{p.note}</RowLine>}
      {full && (
        <RowLine>
          {last}
          {p.every === null ? 'off' : `every ${span(p.every)}`} · {hoursWindow(p.hours)}
        </RowLine>
      )}
      {full && failed && run.message !== '' && <RowLine tone="failing">{run.message}</RowLine>}
    </Row>
  )
}

/** The tasks whose latest run failed, said first: they are what needs a look. */
function failures(planned: Planned[], names: Map<number, string>): Finding[] {
  return planned.flatMap((p) => {
    const run = p.lastRun
    if (run?.outcome !== 'failed') return []
    const what = `${taskLabel(p.task)} ${p.task === 'scrub' ? 'of' : 'on'} ${subjectOf(p, names)}`
    return [
      {
        level: 'warning',
        key: null,
        title: run.started ? `${what} failed` : `${what} didn’t start`,
        detail: run.message,
        since: run.at,
      } satisfies Finding,
    ]
  })
}

export function Schedule() {
  const overview = useOverview()
  const now = useNow(30_000)
  if (overview.error) return <Failed error={overview.error} />
  if (overview.data === undefined) return <Loading />
  const { schedule, settings, devices, jobs } = overview.data
  const names = new Map(devices.map((d) => [d.id, d.name]))
  const every = (s: number | null) => (s === null ? 'never' : `every ${span(s)}`)
  const planned = schedule.toSorted(
    (a, b) =>
      Number(b.running) - Number(a.running) ||
      Number(b.paused) - Number(a.paused) ||
      a.next - b.next,
  )
  const failed = failures(planned, names)
  return (
    <>
      <RunningNow jobs={jobs} now={now} />
      {failed.length > 0 && (
        <Section title="Last run failed">
          <div className="panel">
            <Findings findings={failed} />
          </div>
        </Section>
      )}
      <Section
        title={
          <>
            Planned
            <Info label="How the schedule runs">
              <p>
                Every disk is read {every(settings.interval)}; a disk that sleeps is not woken for
                it.
              </p>
              <p>
                Scheduled work runs {hoursWindow(settings.hours)} ({settings.timeZone}), unless a
                disk or filesystem has hours of its own. Short self-tests run{' '}
                {every(settings.shortEvery)}. Each disk&apos;s whole surface is read by an extended
                self-test {every(settings.longEvery)}: in one run when it fits in the hours, else in
                segments (selective self-tests), one a day, until the last sector is read.
              </p>
              <p>
                Btrfs filesystems are scrubbed {every(settings.scrubEvery)}. A scrub still running
                when its hours end is paused, and goes on in the next ones. Only a scrub that read
                everything counts: after one that failed or was canceled, the next is tried again a
                few hours later.
              </p>
              <p>
                The schedule runs one long job at a time: a scrub or an extended self-test, never
                both. What you start here runs at once, whatever the hours, unless a scrub or
                extended self-test already reads one of the same disks.
              </p>
              <p>
                A rise of an error counter stays a warning for {span(settings.recent)}, then becomes
                a notice.
              </p>
            </Info>
          </>
        }
      >
        <Table
          phone={
            <Rows>
              {planned.map((p) => (
                <PlannedRow
                  key={`${p.task}-${String(p.deviceId)}-${String(p.filesystemId)}`}
                  p={p}
                  names={names}
                  now={now}
                  full
                />
              ))}
            </Rows>
          }
        >
          <thead>
            <tr>
              <th>Task</th>
              <th>On</th>
              <th>Last run</th>
              <th>Next</th>
              <th>Every</th>
              <th>Hours</th>
              <th aria-label="Actions" />
            </tr>
          </thead>
          <tbody>
            {planned.map((p) => {
              const subject = subjectOf(p, names)
              let link: string | null = null
              if (p.deviceId !== null) link = diskHref(p.deviceId)
              else if (p.filesystemId !== null) link = filesystemHref(p.filesystemId)
              return (
                <tr
                  key={`${p.task}-${String(p.deviceId)}-${String(p.filesystemId)}`}
                  data-failed={p.lastRun?.outcome === 'failed' || undefined}
                >
                  <td>{taskLabel(p.task)}</td>
                  <td className="mono">
                    {link === null ? (
                      subject
                    ) : (
                      <a className="plain" href={link}>
                        {subject}
                      </a>
                    )}
                  </td>
                  <td>
                    <LastRunCell run={p.lastRun} now={now} />
                  </td>
                  <td data-wrap>
                    <NextCell p={p} now={now} />
                  </td>
                  <td>{p.every === null ? 'off' : span(p.every)}</td>
                  <td>{hoursWindow(p.hours)}</td>
                  <td className={classes.actionCell}>
                    <RunEarly p={p} now={now} />
                  </td>
                </tr>
              )
            })}
          </tbody>
        </Table>
      </Section>
    </>
  )
}
